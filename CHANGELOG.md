# Changelog

## 0.1.0

First release.

- The marker word (`TALLY` by default, `--marker` to change it) can go anywhere in the URL, method, headers or body. Several named wordlists combine with `--mode clusterbomb` or `pitchfork`.
- Not-found pages are learned before the scan with random probes of the same shape as each word (extension, trailing slash, length), then compared on the whole response: status, type, title, redirect, size, word count, line count and a SimHash of the page with the sent word, numbers, dates and tokens removed.
- Every hit is requested a second time next to a random word of the same shape, and a third time after its batch has passed the drift check. A reply that changes between the requests is reported as unstable, never as found. Unstable words are asked again, and any that stay unstable count as unfinished.
- Every word ends as found, not found, unstable, unanswered or not tried. Failed requests are retried; what stays unanswered is listed, the exit code is 2, and a resume file lets `--resume` finish it.
- After each batch a random probe must still get the normal not-found page. If it does not (a block or rate-limit page), the scan slows down, waits, and does the batch again. Not-found kinds learned during a batch are dropped if random words stop producing them.
- 429 and 503 slow the scan down and honour `Retry-After`; 50 in a row stop it.
- `--recursion` scans inside folders found, each with its own calibration (`--recursion-depth`, `--recursion-status`).
- `--match`, `--filter` and the short forms `--mc --fc --fs --fw --fl --fr`.
- `-o` writes JSON, CSV or Markdown. CSV cells that start with `=`, `+`, `-` or `@` are quoted so spreadsheets do not run them.
- `--explain` lists the not-found kinds that were learned.
- `--dry-run` prints the requests without sending them.

Not in this release: `--resume` together with `--recursion`, proxy support (`-x`, `--replay-proxy`), wordlists built from the target, old-copy variants of found files, HTTP method discovery.
