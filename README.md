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

or download a binary for Windows, Linux or macOS from the GitHub releases page.

## Usage

The marker word is `TALLY`. Put it where the word should go: the URL, the method, a header or the body.

```
fuzztally -u https://site.test/TALLY -w words.txt
fuzztally -u https://site.test/ -H "X-Forwarded-Host: TALLY" -w hosts.txt
fuzztally -u https://site.test/login -X POST -d "user=TALLY&pass=x" -w users.txt
```

Several wordlists get a name each, and you choose how they combine:

```
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT          # every pair
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT --mode pitchfork
```

It does not use `FUZZ`. That word is ffuf's, and real URLs can contain it. If you want it anyway: `--marker FUZZ`. If the marker is nowhere in the request, or two lists share a name, fuzztally stops before sending anything. `--dry-run` shows the requests it would send.

Other things you can do:

| | |
|---|---|
| `--recursion` | scan inside each folder found, each with its own calibration (`--recursion-depth`, default 2) |
| `--match`, `--filter` | show or hide hits with an expression: `--filter 'status = 403 and size = 243'` |
| `--mc --fc --fs --fw --fl --fr` | the usual short forms: status, size, word and line counts, body regex |
| `-o hits.json` | write results as JSON, CSV or Markdown (by extension, or `--format`) |
| `--explain` | list the kinds of not-found page it learned |
| `--resume FILE` | finish the words an earlier scan left over |
| `-t`, `--timeout`, `--retries` | threads (20), seconds per reply (10), retry rounds (3) |

Filter fields: `status`, `size`, `words`, `lines`, `type`, `title`, `redirect`, `body`, `word`. Operators: `= != < <= > >=`, and `~ !~` for a regular expression. Combine with `and`, `or`, `not` and brackets. Hidden hits are still counted, and the summary says how many.

Exit codes: `0` every word was answered, `1` an error (bad flags, unreadable wordlist, a file that could not be written), `2` some words are unfinished. In the case of `2` the unfinished words are listed and saved to `fuzztally.resume`.

## How it decides

1. **Learn what "not found" looks like.** Before the scan, it sends random words shaped like yours (same extension, trailing slash and length) and keeps what comes back.
2. **Compare the whole page, not one number.** A reply counts as not-found only if status, content type, title and redirect all match a learned page, and its size, word count, line count and a similarity hash are close. Before comparing, the word that was sent, numbers, dates, ids and tokens are removed, so a page that says "no such file 'xyz' at 14:03:22" still matches.
3. **Ask again, and once more later.** Every hit is requested again, next to a random word of the same shape, and a third time after its batch has passed the check in step 4. A reply that changes between the requests is never reported as found.
4. **Watch for the target changing.** After each batch, a random word must still get the normal not-found page. If it does not (a block page, a rate limit), fuzztally slows down, waits for the site to settle, and redoes the batch.
5. **Account for every word.** Failed requests are retried with backoff. Words that stay unanswered or unstable are listed, counted, and kept for `--resume`.

429 and 503 replies slow the scan down and honour `Retry-After`. If a site refuses 50 requests in a row, fuzztally stops and says so.

## How it compares

I wrote a test server with ten situations where content-discovery tools go wrong, with the real pages known in advance. Each tool got the same wordlist (37 words, or 5,002 for the speed run) and 20 threads, everything else at its defaults, and a freshly started server. Five runs each. The cell is "runs where the tool reported exactly the real pages".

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

Speed run, 5,002 words against a plain site (median of 5): fuzztally 2.0 s, ffuf (default) 2.8 s, ffuf -ac 2.9 s, feroxbuster 2.0 s.

What this does and does not show:

- The server is mine, built around the situations fuzztally was designed for. It shows that the design works and where other tools differ on those situations. It does not show how often they happen on real sites.
- ffuf with `-ac` does as well as fuzztally on the first four situations and on the wildcard folder. The ffuf issue about line counts (#387) did not reproduce on 2.3.0 with `-ac`. Without `-ac` ffuf reported every word on the soft-404 and wildcard sites.
- The differences are in the situations that change *during* a scan. When connections were dropped, ffuf printed an error count and feroxbuster put one in its JSON statistics, but neither retried, so the real page was missing. On the 429 window (feroxbuster) and the block page (all three) the answers were wrong and the tools gave no sign of it.
- fuzztally sends more requests, because it learns the not-found pages and checks each hit more than once. On the 37-word runs it sent 47 requests, against 37 for ffuf, 43 for ffuf -ac and 47 for feroxbuster. When connections drop and it retries, the gap is larger: 143 against 74 for ffuf -ac.
- A tool run against a real, remote server will be limited by the network, not by any of them.

Run it yourself: `cargo build --release --example ground_truth && cargo build --release`, then `python benchmarks/run.py --ffuf PATH --ferox PATH`. Results are in `benchmarks/RESULTS.md`.

## Not in 0.1

`--resume` together with `--recursion`, proxy support (`-x`, `--replay-proxy`), wordlists built from the target, old-copy variants of found files (`.bak`, `~`), HTTP method discovery, parameter discovery.

## Licence

MIT or Apache-2.0, at your option.
