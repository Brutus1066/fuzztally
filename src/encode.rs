//! Encoders for `--encode`: each word of a list is changed before it is sent, by one or
//! more encoders in the order given (`urlencode,base64` URL-encodes first).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    /// Percent-encodes everything except letters, digits and `-._~`.
    UrlEncode,
    /// URL-encodes twice, so `/` becomes `%252F`.
    DoubleUrlEncode,
    /// Standard base64 with padding.
    Base64,
    /// URL-safe base64 (`-` and `_`), without padding, as in JWTs.
    Base64Url,
    /// Lower-case hexadecimal of the bytes.
    Hex,
    Lower,
    Upper,
}

pub const NAMES: &str = "urlencode, doubleurlencode, base64, base64url, hex, lower, upper";

impl Encoder {
    pub fn parse(name: &str) -> Option<Encoder> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "urlencode" | "url" => Encoder::UrlEncode,
            "doubleurlencode" => Encoder::DoubleUrlEncode,
            "base64" | "b64" => Encoder::Base64,
            "base64url" => Encoder::Base64Url,
            "hex" => Encoder::Hex,
            "lower" => Encoder::Lower,
            "upper" => Encoder::Upper,
            _ => return None,
        })
    }

    pub fn apply(self, w: &str) -> String {
        match self {
            Encoder::UrlEncode => url_encode(w),
            Encoder::DoubleUrlEncode => url_encode(&url_encode(w)),
            Encoder::Base64 => base64(w.as_bytes(), b'+', b'/', true),
            Encoder::Base64Url => base64(w.as_bytes(), b'-', b'_', false),
            Encoder::Hex => w.bytes().map(|b| format!("{b:02x}")).collect(),
            Encoder::Lower => w.to_lowercase(),
            Encoder::Upper => w.to_uppercase(),
        }
    }
}

/// `--encode` values: `NAME:enc,enc` for the list of marker NAME, or `enc,enc` for the
/// list of the default marker.
pub fn parse_spec(raw: &str, default_marker: &str) -> Result<(String, Vec<Encoder>), String> {
    let (name, list) = match raw.split_once(':') {
        Some((n, l)) if crate::marker::is_valid_name(n) => (n.to_string(), l),
        _ => (default_marker.to_string(), raw),
    };
    let mut encs = Vec::new();
    for part in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        encs.push(Encoder::parse(part).ok_or_else(|| format!("--encode: unknown encoder '{part}'; use {NAMES}"))?);
    }
    if encs.is_empty() {
        return Err(format!("--encode needs at least one encoder, like urlencode; use {NAMES}"));
    }
    Ok((name, encs))
}

pub fn apply_all(encs: &[Encoder], w: &str) -> String {
    encs.iter().fold(w.to_string(), |acc, e| e.apply(&acc))
}

fn url_encode(w: &str) -> String {
    let mut out = String::with_capacity(w.len() * 3);
    for b in w.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn base64(input: &[u8], c62: u8, c63: u8, pad: bool) -> String {
    let mut table = *b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789++";
    table[62] = c62;
    table[63] = c63;
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(table[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else if pad {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders() {
        assert_eq!(Encoder::UrlEncode.apply("a b/../ü?x=1"), "a%20b%2F..%2F%C3%BC%3Fx%3D1");
        assert_eq!(Encoder::DoubleUrlEncode.apply("a/b"), "a%252Fb");
        // RFC 4648 test vectors
        for (plain, b64) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
        {
            assert_eq!(Encoder::Base64.apply(plain), b64, "{plain}");
        }
        assert_eq!(Encoder::Base64.apply("\u{fb}\u{ff}"), "w7vDvw==");
        assert_eq!(Encoder::Base64Url.apply("\u{fb}\u{ff}"), "w7vDvw");
        assert_eq!(Encoder::Base64.apply("??>"), "Pz8+");
        assert_eq!(Encoder::Base64Url.apply("??>"), "Pz8-");
        assert_eq!(Encoder::Hex.apply("Az"), "417a");
        assert_eq!((Encoder::Lower.apply("AdMiN"), Encoder::Upper.apply("AdMiN")), ("admin".into(), "ADMIN".into()));
    }

    #[test]
    fn specs_and_order() {
        let (n, e) = parse_spec("urlencode, base64", "TALLY").unwrap();
        assert_eq!((n.as_str(), e.clone()), ("TALLY", vec![Encoder::UrlEncode, Encoder::Base64]));
        // in the order given
        assert_eq!(apply_all(&e, "a b"), Encoder::Base64.apply("a%20b"));
        let (n, e) = parse_spec("USER:hex", "TALLY").unwrap();
        assert_eq!((n.as_str(), e), ("USER", vec![Encoder::Hex]));
        assert!(parse_spec("rot13", "TALLY").unwrap_err().contains("unknown encoder 'rot13'"));
        assert!(parse_spec("USER:", "TALLY").is_err());
    }
}
