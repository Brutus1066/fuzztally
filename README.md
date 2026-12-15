# fuzztally

[![RepoShine 100/100](https://img.shields.io/badge/RepoShine-100%2F100-0b6e7a)](https://kindware.dev/reposhine/?repo=Brutus1066/fuzztally)

A web content-discovery fuzzer in Rust. You put a marker word anywhere in a request, it tries every word in your wordlists, and it tells you what happened to **every** word: found, not found, or still unfinished. Nothing is dropped without a message.

Use it only on sites you own or are allowed to test. It has no way around firewalls, rate limits or logins, and it slows down when a site pushes back.

![fuzztally finding the one real page on a site that answers 200 to everything, then scanning inside a folder it found](docs/screenshot.png)

Real output from two runs against the local test server used for the benchmarks below, rendered as an image. The first site answers every unknown path with a 200 "not found" page that carries a timestamp and repeats the word; fuzztally learns that page and reports only the real one. The second shows `--recursion`: it found `/rec/docs`, then scanned inside it.

## Install

```
cargo install fuzztally
```

or download a binary from the GitHub releases page: Windows (x64), Linux (x64, a static x64 build that runs on any distribution, arm64) and macOS (Apple silicon, Intel). Each release has a `SHA256SUMS.txt` and build attestations (`gh attestation verify FILE -R Brutus1066/fuzztally`).

## Usage

The marker word is `TALLY`. Put it where the word should go: the URL, the method, a header or the body.

```
fuzztally -u https://site.test/TALLY -w words.txt
fuzztally -u https://site.test/ -H "X-Forwarded-Host: TALLY" -w hosts.txt
fuzztally -u https://site.test/login -X POST -d "user=TALLY&pass=x" -w users.txt
fuzztally -u https://site.test/admin -X TALLY -w methods.txt          # which methods a page takes
fuzztally -u "https://site.test/search?TALLY=1" -w params.txt         # which parameters change the page
```

A request saved from Burp, ZAP or a browser works too: put the marker in it and pass the file. Several sites with the same path are scanned one after the other, each with its own learning of what "not found" looks like:

```
fuzztally --request login.txt -w users.txt                            # marker anywhere in the saved request
fuzztally -u https://a.test/TALLY -u https://b.test/TALLY -w words.txt
fuzztally --urls-file sites.txt -w words.txt -b "session=abc" --rate 50
cat words.txt | fuzztally -u https://site.test/TALLY -w - --jsonl | jq -r .url
```

The same checks apply wherever the marker is. With the marker in the method, random method names show what the site does with a method it does not know (often 405), and only the methods that answer differently are reported. With the marker as a parameter name, random names show the page as it is without one, and only the parameters that change it are reported.

### Wordlists

Any text file with one word per line works, such as the lists in [SecLists](https://github.com/danielmiessler/SecLists) or [fuzz.txt](https://github.com/Bo0oM/fuzz.txt). fuzztally ships no lists of its own. Where SecLists is installed (Kali, Parrot, BlackArch, or a copy in `~/SecLists`), give the path inside it:

```
fuzztally -u https://site.test/TALLY -w Discovery/Web-Content/common.txt
fuzztally -u https://site.test/TALLY -w Discovery/Web-Content/raft-small-words.txt -e php,bak
```

A relative path not found in the current folder is looked for in `SECLISTS` (set it to the folder SecLists is in), `/usr/share/seclists`, `/usr/share/wordlists/seclists`, `/opt/SecLists`, `~/SecLists`, then `/usr/share/wordlists`. A note says which file was read.

Every word is sent as written. A word that starts with `/` right after a `/` in the URL loses the extra `/`. A word the URL parser would change before sending (a `.` or `..` part, also written `%2e`, a `#`, a `\` or a tab) is not sent, and a note names it, because the reply would belong to another path. Spaces and the like are percent-encoded, which does not change the path.

Several wordlists get a name each, and you choose how they combine:

```
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT          # every pair
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT --mode pitchfork
```

It does not use `FUZZ`. That word is ffuf's, and real URLs can contain it. If you want it anyway: `--marker FUZZ`. If the marker is nowhere in the request, or two lists share a name, fuzztally stops before sending anything. `--dry-run` shows the requests it would send.

Other things you can do:

| | |
|---|---|
| `-e php,bak` | also try every word with each extension: `admin`, `admin.php`, `admin.bak` |
| `--recursion` | scan inside each folder found, each with its own calibration (`--recursion-depth`, default 2) |
| `--target-words` | add the words the site names itself: paths in `robots.txt`, its sitemaps and the links on the page scanned |
| `--backups` | after each folder, look for old copies of every file found: `NAME.bak`, `.old`, `.orig`, `.save`, `.tmp`, `.swp`, `NAME~`, `.NAME.swp`, and `STEM.bak`, `STEM.old` |
| `--request FILE` | send a saved raw request, with the marker anywhere in it (`--scheme http` if the site is not HTTPS) |
| `-u` (repeated), `--urls-file FILE` | several sites with the same path after the host; each one is scanned with its own calibration |
| `-w -` | read the wordlist from standard input (`-w -:NAME` for a named list) |
| `--encode LIST` | change each word before sending: `urlencode`, `doubleurlencode`, `base64`, `base64url`, `hex`, `lower`, `upper`, in the order given (`--encode NAME:hex` for another list) |
| `-b`, `-A` | cookies and the User-Agent, without writing out the headers |
| `--keep-cookies` | keep the cookies the site sets and send them back to that host (the `-b` ones are the starting values) |
| `-r` | follow redirects and report the page they end on (off by default, so a redirect to a folder is seen as one) |
| `--rate N` | at most N requests a second over the whole scan, re-checks and probes included |
| `--delay 0.1-0.5` | each request waits this long (or a random time in the range) before it is sent |
| `--max-time 30m` | stop after this long; what is left is saved for `--resume` |
| `--jsonl`, `--silent` | standard output gets only the hits, one JSON object or one URL per line; the summary goes to standard error |
| `-q` | no status line (it is only drawn when standard error is a terminal) |
| `-x URL` | send every request through a proxy: `http://`, `https://`, `socks5://` or `socks5h://` |
| `--replay-proxy URL` | after the scan, send each hit once through a proxy, so Burp or ZAP gets only the hits |
| `-k` | accept any TLS certificate, as an intercepting proxy needs |
| `--match`, `--filter` | show or hide hits with an expression: `--filter 'status = 403 and size = 243'` |
| `--mc --fc --fs --fw --fl --fr` | the usual short forms: status, size, word and line counts, body regex |
| `-o hits.json` | write results as JSON, CSV or Markdown (by extension, or `--format`) |
| `--explain` | list the kinds of not-found page it learned |
| `--resume FILE` | finish what an earlier scan left over, `--recursion` and `--backups` included |
| `-t`, `--timeout`, `--retries` | threads (20), seconds per reply (10), retry rounds (3) |

Filter fields: `status`, `size`, `words`, `lines`, `time` (milliseconds the reply took), `type`, `title`, `redirect`, `body`, `word`. Operators: `= != < <= > >=`, and `~ !~` for a regular expression. Combine with `and`, `or`, `not` and brackets. Hidden hits are still counted, and the summary says how many.

Exit codes: `0` every word was answered, `1` an error (bad flags, unreadable wordlist, a file that could not be written), `2` some words are unfinished. In the case of `2` the unfinished words are listed and saved to `fuzztally.resume`, with every folder and old-copy check that was not finished, so `--resume` picks up exactly where the scan stopped.

Words added by `--target-words` are scanned and counted like your own, and kept in the resume file, so a resumed scan uses the same words. Old-copy names are counted too, and the summary says how many there were. Proxy settings in the environment (`HTTP_PROXY` and the like) are not used: requests go where the URL says, or through `-x`.

## How it decides

1. **Learn what "not found" looks like.** Before the scan, it sends random words shaped like yours (same extension, trailing slash and length) and keeps what comes back.
2. **Compare the whole page, not one number.** A reply counts as not-found only if status, content type, title and redirect all match a learned page, and its size, word count, line count and a similarity hash are close. Before comparing, the word that was sent, numbers, dates, ids and tokens are removed, so a page that says "no such file 'xyz' at 14:03:22" still matches.
3. **Ask again, and once more later.** Every hit is requested again, next to a random word of the same shape, and a third time after its batch has passed the check in step 4. A reply that changes between the requests is never reported as found.
4. **Watch for the target changing.** After each batch, a random word must still get the normal not-found page. If it does not (a block page, a rate limit), fuzztally slows down, waits for the site to settle, and redoes the batch.
5. **Account for every word.** Failed requests are retried with backoff. Words that stay unanswered or unstable are listed, counted, and kept for `--resume`.

429 and 503 replies slow the scan down and honour `Retry-After`. If a site refuses 50 requests in a row, fuzztally stops and says so.

**Cloudflare.** A challenge page ("Just a moment...", `cf-mitigated: challenge`) or a Cloudflare block page comes from the protection layer, not from the site, so fuzztally never takes one as an answer: those words are retried, listed as unanswered, counted in the summary (`challenged` in the JSON) and kept for `--resume`, and 8 in a row stop the scan with a message that says what to do. It does not solve challenges, rotate IPs or fake a browser fingerprint. If you are allowed to test the site, open it in a browser and pass that browser's `cf_clearance` cookie and User-Agent (`-b 'cf_clearance=...' -A '...'`; the clearance only works with the same User-Agent and IP address), ask the owner to allow your address, or lower `--rate`. A plain 403 or 503 from the site behind Cloudflare is still an ordinary answer.

## How it compares

I wrote a test server with ten situations where content-discovery tools go wrong, with the real pages known in advance. Each tool got the same wordlist (37 words, or 5,002 for the speed run) and 20 threads, everything else at its defaults, and a freshly started server. Five runs each; the fuzztally column is from 0.4.0 (the same in every cell as 0.2.0). The cell is "runs where the tool reported exactly the real pages".

| Scenario | fuzztally | ffuf 2.3.0 | ffuf -ac | feroxbuster 2.14.0 |
|---|---|---|---|---|
| 403 everywhere, plus a real page with the same line count | 5/5 | 0/5 (up to 36 false hits) | 5/5 | 5/5 |
| soft 404: 200 page with timestamp and reflected word | 5/5 | 0/5 (up to 36 false hits) | 5/5 | 5/5 |
| JSON API, error bodies change every request | 5/5 | 5/5 | 5/5 | 5/5 |
| case-insensitive folder | 5/5 | 5/5 | 5/5 | 5/5 |
| wildcard folder (nothing real) | 5/5 | 0/5 (up to 36 false hits) | 5/5 | 5/5 |
| first 2 requests per path dropped | 5/5 | 0/5 (page missed) | 0/5 (page missed) | 0/5 (page missed) |
| 429 rate-limit window mid-scan | 5/5 | 5/5 | 5/5 | 0/5 (up to 15 false hits) |
| block page (200) mid-scan | 5/5 | 0/5 (up to 6 false hits) | 0/5 (up to 10 false hits) | 0/5 (up to 10 false hits) |
| folder redirect, no recursion | 5/5 | 5/5 | 5/5 | 5/5 |

Speed run, 5,002 words against a plain site (median of 5, all four tools in the same session, fuzztally 0.1.0): fuzztally 2.0 s, ffuf (default) 2.8 s, ffuf -ac 2.9 s, feroxbuster 2.0 s. Timings only compare within one session, so 0.2.0 was timed against 0.1.0 instead, alternating, seven runs each on a fresh server: 1.34 s against 1.30 s (median), the same within the spread of the runs. 0.4.0 against 0.3.0 the same way, twelve runs each: 2.00 s against 2.03 s. In that session one run of each version took 88 s, because the test server opens a new connection for every request and Windows ran out of connection ports; the medians leave them out.

What this does and does not show:

- The server is mine, built around the situations fuzztally was designed for. It shows that the design works and where other tools differ on those situations. It does not show how often they happen on real sites.
- ffuf with `-ac` does as well as fuzztally on the first four situations and on the wildcard folder. The ffuf issue about line counts (#387) did not reproduce on 2.3.0 with `-ac`. Without `-ac` ffuf reported every word on the soft-404 and wildcard sites.
- The differences are in the situations that change *during* a scan. When connections were dropped, ffuf printed an error count and feroxbuster put one in its JSON statistics, but neither retried, so the real page was missing. On the 429 window (feroxbuster) and the block page (all three) the answers were wrong and the tools gave no sign of it.
- fuzztally sends more requests, because it learns the not-found pages and checks each hit more than once. On the 37-word runs it sent 47 requests, against 37 for ffuf, 43 for ffuf -ac and 47 for feroxbuster. When connections drop and it retries, the gap is larger: 143 against 74 for ffuf -ac.
- A tool run against a real, remote server will be limited by the network, not by any of them.

Run it yourself: `cargo build --release --example ground_truth && cargo build --release`, then `python benchmarks/run.py --ffuf PATH --ferox PATH`. Results are in `benchmarks/RESULTS.md`.

## Limits

- `--target-words` reads the page being scanned, `robots.txt` and the sitemaps once, before the scan. It does not read pages found during the scan, or JavaScript files.
- `--recursion` needs the marker at the very end of the URL, and `--backups` needs it in the path; both work with one wordlist.
- There is no login handling. Pass cookies with `-b`, tokens with `-H`, or a whole logged-in request with `--request`.
- Hits are printed when each folder is finished, not one by one: every hit is asked for again after its batch passes the drift check, and only then is it known to be real. The status line counts them as they pass.
- Several targets must have the same path after the host. `--rate` and `--delay` apply to the whole run, one target after another, not to each target separately.
- Paths are sent through a standard URL parser, so path-traversal words such as `../` or `%2e%2e/` cannot be sent as written. They are named and left out, never sent changed.

## Licence

MIT or Apache-2.0, at your option.
