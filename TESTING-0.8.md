# Testing fuzztally 0.8.0 "why" (branch `why-0.8`)

Private, Gitea only. Not published anywhere. Only run it against a site you own or may test.

## Get it and build it (Linux)

```
git clone -b why-0.8 ssh://git@ssh-git.lazyfrog.io/k3rm1t/fuzztally.git
cd fuzztally
cargo build --release        # needs Rust 1.89 or newer (rustup)
./target/release/fuzztally --version   # still says 0.7.0 until release
cargo test                   # 265 tests, all local
```

## What is new

Nothing that is sent to the site changes. Only the reporting does.

1. **Why words are unfinished.** The summary prints a line such as
   `unfinished: 20 words (80% blocked, 20% rate limited)`.
   Causes: blocked, rate limited, timed out, connection trouble, target changed, scan stopped, unstable, not tried.
2. **`suggested_next`** (in `--brief` and `-o` JSON). What the scan's owner can do: ask the site owner to allow the scan, lower `--rate`, raise `--timeout`, check the site is reachable, wait and `--resume`. It never suggests ways around a block.
3. **Withdrawn hits.** A hit taken back after a second look keeps its reason (`recheck_is_not_found`, `recheck_mismatch`, `later_learned_as_not_found`) and the status, size, words, lines and hash of both replies.
4. **Calibration line.** How many not-found page kinds were learned or retired, and how often the target changed mid-scan, by cause.

## The `--explain` flag

`--explain` prints after the scan: the not-found kinds learned, then any withdrawn hits with their evidence, then one `calibration:` line. Example of the last line:

`calibration: 3 not-found kinds learned (1 from calibration, 2 from confirmation); drift events: 1 (1 page changed)`

## Try it

```
fuzztally -u https://YOUR-SITE/TALLY -w words.txt --explain
fuzztally -u https://YOUR-SITE/TALLY -w words.txt --brief
fuzztally -u https://YOUR-SITE/TALLY -w words.txt -o r.json    # see summary.*
```

Please send back: the `unfinished:` line, the `calibration:` line, any `withdrawn` entries, and whether the advice in `suggested_next` matched what really happened.

If a Cloudflare challenge page comes back, fuzztally stops and says so. It does not solve challenges. If the site is yours, ask to have the scan allowed, or lower `--rate`.
