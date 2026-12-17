//! A small HTTP/1.1 sender for requests whose path must reach the server exactly as
//! written. A normal URL parser resolves `..` and `.` parts, cuts at `#` and turns `\` into
//! `/`, so a word such as `../admin` or `%2e%2e/admin` never leaves the machine as typed.
//! This sender writes the target into the request line itself. It is only used for the
//! requests that need it; everything else goes through the normal client.
//!
//! One connection per request, `Connection: close`, no compression, no proxy and no
//! redirects. Plain HTTP and HTTPS (with the system's trusted certificates, or any
//! certificate with `--insecure`).

use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::request::Request;

/// Where a request goes, and the request target to write on its first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The value for the `Host` header (no scheme, no user info).
    pub authority: String,
    /// Path and query exactly as in the URL, except that bytes a request line cannot hold
    /// (space, controls, non-ASCII) are percent-encoded.
    pub path: String,
}

impl Target {
    /// The host as `reqwest::Url::host_str` writes it: lower case, IPv6 in brackets.
    pub fn authority_host(&self) -> String {
        let h = self.host.to_ascii_lowercase();
        if h.contains(':') { format!("[{h}]") } else { h }
    }
}

/// What came back.
#[derive(Debug)]
pub struct RawReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Splits a URL without letting any parser touch its path.
pub fn split(url: &str) -> Result<Target, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("'{url}' is not an http:// or https:// URL"));
    };
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (auth, tail) = rest.split_at(end);
    // user info is not sent
    let auth = auth.rsplit_once('@').map_or(auth, |(_, a)| a);
    let (host, port) = if let Some(inner) = auth.strip_prefix('[') {
        let (h, after) = inner.split_once(']').ok_or("an IPv6 host needs a closing ]")?;
        let port = after.strip_prefix(':');
        (h.to_string(), port)
    } else {
        match auth.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (auth.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err(format!("'{url}' has no host"));
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| format!("'{p}' is not a port"))?,
        None if tls => 443,
        None => 80,
    };
    let authority = if host.contains(':') { format!("[{host}]") } else { host.clone() };
    let default = if tls { 443 } else { 80 };
    let authority = if port == default { authority } else { format!("{authority}:{port}") };
    let mut path = if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") };
    // the fragment is not part of a request target in practice, but a word that holds a
    // '#' is wanted on the wire: it stays
    path = encode_target(&path);
    Ok(Target { tls, host, port, authority, path })
}

/// Percent-encodes only what cannot appear in a request line.
fn encode_target(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b <= 0x20 || b == 0x7f || b >= 0x80 {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// True if the normal client would not send this URL's path as it is written: a `.` or
/// `..` part (also as `%2e`), a `#`, a `\`, or a tab or line break.
pub fn needs_raw(url: &str) -> bool {
    let Ok(t) = split(url) else { return false };
    let path_and_query = t.path.as_str();
    let path = path_and_query.split('?').next().unwrap_or("");
    let decoded_dot = |seg: &str| {
        let s = seg.replace("%2e", ".").replace("%2E", ".");
        s == "." || s == ".."
    };
    path.split('/').any(decoded_dot) || path_and_query.contains(['#', '\\']) || url.contains(['\t', '\r', '\n'])
}

/// A certificate check that accepts anything (`--insecure`).
#[derive(Debug)]
struct AcceptAll(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAll {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_config(insecure: bool) -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup: {e}"))?;
    let cfg = if insecure {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(AcceptAll(provider))).with_no_client_auth()
    } else {
        use rustls_platform_verifier::BuilderVerifierExt;
        builder.with_platform_verifier().map_err(|e| format!("TLS setup: {e}"))?.with_no_client_auth()
    };
    Ok(cfg)
}

/// The request as bytes: the request line with `path` as it is, then the headers.
pub fn encode_request(req: &Request, t: &Target, user_agent: &str) -> Result<Vec<u8>, String> {
    let method = req.method.as_str();
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!("'{method}' is not a valid HTTP method"));
    }
    let mut head = format!("{method} {} HTTP/1.1\r\n", t.path);
    let has = |name: &str| req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    if !has("host") {
        head.push_str(&format!("Host: {}\r\n", t.authority));
    }
    for (k, v) in &req.headers {
        if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
            return Err(format!("header '{k}' holds a line break"));
        }
        let lower = k.to_ascii_lowercase();
        if matches!(lower.as_str(), "content-length" | "connection" | "accept-encoding" | "transfer-encoding") {
            continue;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has("user-agent") {
        head.push_str(&format!("User-Agent: {user_agent}\r\n"));
    }
    if !has("accept") {
        head.push_str("Accept: */*\r\n");
    }
    head.push_str("Accept-Encoding: identity\r\nConnection: close\r\n");
    let body = req.body.as_deref().unwrap_or("");
    if req.body.is_some() || matches!(method, "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    Ok(bytes)
}

/// Sends one request and reads the reply, up to `max_body` bytes of body.
pub async fn send(
    req: &Request,
    t: &Target,
    insecure: bool,
    timeout: Duration,
    max_body: usize,
    user_agent: &str,
) -> Result<RawReply, String> {
    let bytes = encode_request(req, t, user_agent)?;
    let work = async {
        let tcp = TcpStream::connect((t.host.as_str(), t.port)).await.map_err(|e| format!("could not connect: {e}"))?;
        tcp.set_nodelay(true).ok();
        if t.tls {
            let cfg = tls_config(insecure)?;
            let name = ServerName::try_from(t.host.clone()).map_err(|_| format!("'{}' is not a valid TLS name", t.host))?;
            let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
                .connect(name, tcp)
                .await
                .map_err(|e| format!("connection failed: {e}"))?;
            exchange(tls, &bytes, &req.method, max_body).await
        } else {
            exchange(tcp, &bytes, &req.method, max_body).await
        }
    };
    tokio::time::timeout(timeout, work).await.map_err(|_| "timed out".to_string())?
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    bytes: &[u8],
    method: &str,
    max_body: usize,
) -> Result<RawReply, String> {
    s.write_all(bytes).await.map_err(|e| format!("connection failed: {e}"))?;
    s.flush().await.map_err(|e| format!("connection failed: {e}"))?;
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    // the head
    let (status, headers, head_len) = loop {
        let mut raw = [httparse::EMPTY_HEADER; 128];
        let mut resp = httparse::Response::new(&mut raw);
        match resp.parse(&buf) {
            Ok(httparse::Status::Complete(n)) => {
                let headers = resp
                    .headers
                    .iter()
                    .map(|h| (h.name.to_string(), String::from_utf8_lossy(h.value).into_owned()))
                    .collect::<Vec<_>>();
                break (resp.code.unwrap_or(0), headers, n);
            }
            Ok(httparse::Status::Partial) => {}
            Err(e) => return Err(format!("reply is not HTTP: {e}")),
        }
        if buf.len() > 256 * 1024 {
            return Err("reply headers too large".into());
        }
        let n = s.read(&mut chunk).await.map_err(|e| format!("reply cut off: {e}"))?;
        if n == 0 {
            return Err("reply cut off".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let mut body: Vec<u8> = buf[head_len..].to_vec();
    let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string());
    let no_body = method.eq_ignore_ascii_case("HEAD") || status == 204 || status == 304 || (100..200).contains(&status);
    if no_body {
        return Ok(RawReply { status, headers, body: Vec::new() });
    }
    let chunked = header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        let decoded = read_chunked(&mut s, std::mem::take(&mut body), max_body).await?;
        return Ok(RawReply { status, headers, body: decoded });
    }
    let want = header("content-length").and_then(|v| v.parse::<usize>().ok());
    loop {
        if body.len() >= max_body || want.is_some_and(|w| body.len() >= w) {
            break;
        }
        let n = s.read(&mut chunk).await.map_err(|e| format!("reply cut off: {e}"))?;
        if n == 0 {
            // a length that was promised but not delivered is a cut-off reply
            if want.is_some_and(|w| body.len() < w) {
                return Err("reply cut off".into());
            }
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(want.map_or(max_body, |w| w.min(max_body)));
    Ok(RawReply { status, headers, body })
}

/// Decodes a chunked body that may already have begun in `have`.
async fn read_chunked<S: AsyncRead + Unpin>(s: &mut S, have: Vec<u8>, max_body: usize) -> Result<Vec<u8>, String> {
    let mut raw = have;
    let mut out = Vec::new();
    let mut pos = 0;
    let mut chunk = [0u8; 8192];
    loop {
        // find the size line
        let line_end = loop {
            if let Some(i) = raw[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + i;
            }
            let n = s.read(&mut chunk).await.map_err(|e| format!("reply cut off: {e}"))?;
            if n == 0 {
                return Err("reply cut off".into());
            }
            raw.extend_from_slice(&chunk[..n]);
        };
        let size_txt = String::from_utf8_lossy(&raw[pos..line_end]).to_string();
        let size_txt = size_txt.split(';').next().unwrap_or("").trim().to_string();
        let size = usize::from_str_radix(&size_txt, 16).map_err(|_| "reply has a bad chunk size".to_string())?;
        pos = line_end + 2;
        if size == 0 {
            return Ok(out);
        }
        while raw.len() < pos + size + 2 {
            let n = s.read(&mut chunk).await.map_err(|e| format!("reply cut off: {e}"))?;
            if n == 0 {
                return Err("reply cut off".into());
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        let room = max_body.saturating_sub(out.len());
        out.extend_from_slice(&raw[pos..pos + size.min(room)]);
        if out.len() >= max_body {
            return Ok(out);
        }
        pos += size + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_without_touching_the_path() {
        let t = split("http://h.test:8080/a/../b%2e%2e/c?x=../y").unwrap();
        assert_eq!((t.tls, t.host.as_str(), t.port), (false, "h.test", 8080));
        assert_eq!(t.authority, "h.test:8080");
        assert_eq!(t.path, "/a/../b%2e%2e/c?x=../y");
        let t = split("https://u:p@H.test/x").unwrap();
        assert_eq!((t.tls, t.port, t.authority.as_str()), (true, 443, "H.test"));
        assert_eq!(split("http://[::1]:9/").unwrap().authority, "[::1]:9");
        assert_eq!(split("http://[::1]:9/").unwrap().authority_host(), "[::1]");
        assert_eq!(split("http://H.Test/").unwrap().authority_host(), "h.test");
        assert_eq!(split("http://h.test?q=1").unwrap().path, "/?q=1");
        assert!(split("ftp://h.test/").is_err());
        assert!(split("http:///x").is_err());
    }

    #[test]
    fn only_unsendable_bytes_are_encoded() {
        assert_eq!(split("http://h/a b\t\u{e9}#f\\x").unwrap().path, "/a%20b%09%C3%A9#f\\x");
    }

    #[test]
    fn knows_which_urls_need_the_raw_sender() {
        for u in ["http://h/../x", "http://h/a/./b", "http://h/%2e%2e/x", "http://h/%2E/x", "http://h/a#b", "http://h/a\\b", "http://h/a/..", "http://h/a?q=1#x"] {
            assert!(needs_raw(u), "{u}");
        }
        for u in ["http://h/a/b", "http://h/a..b", "http://h/.hidden", "http://h/..x", "http://h/a?q=../x", "http://h/a%20b", "http://h/a/.../b"] {
            assert!(!needs_raw(u), "{u}");
        }
    }

    #[test]
    fn writes_the_request_line_as_given() {
        let req = Request {
            method: "GET".into(),
            url: "http://h.test/../admin".into(),
            headers: vec![("X-A".into(), "1".into()), ("Content-Length".into(), "9".into())],
            body: None,
        };
        let t = split(&req.url).unwrap();
        let text = String::from_utf8(encode_request(&req, &t, "ua/1").unwrap()).unwrap();
        assert!(text.starts_with("GET /../admin HTTP/1.1\r\nHost: h.test\r\nX-A: 1\r\n"), "{text}");
        assert!(text.contains("Accept-Encoding: identity\r\nConnection: close\r\n\r\n"));
        assert!(!text.contains("Content-Length"));
        let post = Request { method: "POST".into(), body: Some("ab".into()), ..req };
        let text = String::from_utf8(encode_request(&post, &t, "ua/1").unwrap()).unwrap();
        assert!(text.ends_with("Content-Length: 2\r\n\r\nab"));
    }

    #[test]
    fn a_header_cannot_smuggle_a_second_request() {
        let req = Request { method: "GET".into(), url: "http://h/".into(), headers: vec![("X".into(), "a\r\nGET /evil".into())], body: None };
        assert!(encode_request(&req, &split("http://h/").unwrap(), "ua").is_err());
        let bad = Request { method: "GE T".into(), url: "http://h/".into(), headers: vec![], body: None };
        assert!(encode_request(&bad, &split("http://h/").unwrap(), "ua").is_err());
    }

    async fn serve_once(reply: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut got = vec![0u8; 4096];
            let n = c.read(&mut got).await.unwrap();
            got.truncate(n);
            c.write_all(reply).await.unwrap();
            got
        });
        (port, h)
    }

    #[tokio::test]
    async fn path_reaches_the_server_unchanged() {
        let (port, h) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi").await;
        let url = format!("http://127.0.0.1:{port}/a/../%2e%2e/x");
        let req = Request { method: "GET".into(), url: url.clone(), headers: vec![], body: None };
        let r = send(&req, &split(&url).unwrap(), false, Duration::from_secs(5), 1 << 20, "t").await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"hi"[..]));
        let seen = String::from_utf8(h.await.unwrap()).unwrap();
        assert!(seen.starts_with("GET /a/../%2e%2e/x HTTP/1.1\r\n"), "{seen}");
    }

    #[tokio::test]
    async fn reads_chunked_and_close_delimited_and_capped_bodies() {
        let (port, _) = serve_once(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n").await;
        let url = format!("http://127.0.0.1:{port}/");
        let req = Request { method: "GET".into(), url: url.clone(), headers: vec![], body: None };
        let r = send(&req, &split(&url).unwrap(), false, Duration::from_secs(5), 1 << 20, "t").await.unwrap();
        assert_eq!(r.body, b"abcde");
        let (port, _) = serve_once(b"HTTP/1.1 404 Not Found\r\nServer: x\r\n\r\nno such page").await;
        let url = format!("http://127.0.0.1:{port}/");
        let req = Request { url: url.clone(), ..req };
        let r = send(&req, &split(&url).unwrap(), false, Duration::from_secs(5), 1 << 20, "t").await.unwrap();
        assert_eq!((r.status, r.body.as_slice()), (404, &b"no such page"[..]));
        let (port, _) = serve_once(b"HTTP/1.1 200 OK\r\n\r\n0123456789").await;
        let url = format!("http://127.0.0.1:{port}/");
        let req = Request { url: url.clone(), ..req };
        let r = send(&req, &split(&url).unwrap(), false, Duration::from_secs(5), 4, "t").await.unwrap();
        assert_eq!(r.body, b"0123");
    }

    #[tokio::test]
    async fn a_cut_off_reply_is_an_error_not_a_short_page() {
        let (port, _) = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").await;
        let url = format!("http://127.0.0.1:{port}/");
        let req = Request { method: "GET".into(), url: url.clone(), headers: vec![], body: None };
        let e = send(&req, &split(&url).unwrap(), false, Duration::from_secs(5), 1 << 20, "t").await.unwrap_err();
        assert!(e.contains("cut off"), "{e}");
    }
}
