# fuzztally 0.8.0 "why": plan

Branch `why-0.8`. Lives on Gitea (K3rm1t/fuzztally) only until the owner has tested it on his own site. Not on GitHub, not on crates.io; the version in Cargo.toml stays 0.7.0 until release, so it can be reverted or dropped before anything is published.

Source ideas: `ImprovementsToFUZZTALLY-Deepseek.Ideas.md`, picked and reworded in `FUZZTALLY-and-defense-plan-evaluation.md`.

## Rule for this release

Everything here is **output only**. The requests fuzztally sends, their order, the calibration, the drift probes and the retry rules do not change. The only new engine work is counting and remembering what it already sees. Nothing in it is meant to get around firewalls or rate limits (see PLAN.md); the advice it prints must not say otherwise.

## What gets built (in this order)

1. **Cause of unfinished words** (`src/cause.rs`)
   - Every word that ends unanswered / unstable / not tried gets one cause: `blocked` (challenge or block page), `rate_limited` (HTTP 429/503), `timeout`, `network` (connect failed, reply cut off), `changed` (the target's not-found page changed), `unstable`, `not_tried`.
   - The summary line is followed by `unfinished: 12 words (80% blocked, 15% rate limited, 5% timed out)`.
   - JSON `summary.unfinished_causes` and `--brief` `unfinished_causes` carry the counts.
   - The reason strings the engine already produces are shared constants, so the classifier and the engine cannot drift apart; a test pins each producer.

2. **`suggested_next` in `--brief`** (and JSON)
   - A short list of `{action, why}` built only from the causes and counts. Wording rule: the advice is for the owner of the scan: ask the site owner to allow the address, lower `--rate`, wait and `--resume`, raise `--timeout`, check the target is reachable. **Never** "change IP", "use another cookie", "rotate user agent" or anything that dodges a block.
   - Omitted when the scan is complete and clean.

3. **Evidence for withdrawn hits**
   - A hit that stops being a hit (the recheck matched a known not-found page, the recheck differed, or a not-found page learned later explained it) is kept as `withdrawn` with: reason (`recheck_is_not_found`, `recheck_mismatch`, `later_learned_as_not_found`), the first reply's evidence (status, size, words, lines, hash) and the later one's when there is one.
   - Shown in JSON `summary.withdrawn`, `--brief` `withdrawn`, and as extra text with `--explain`. The live `withdrawn ...` line stays as it is.

4. **Calibration summary**
   - One line with `--explain`, and in JSON/`--brief`: how many not-found profiles were learned (by source), how many were retired, and the drift events with their cause (block page, rate limit, page changed). Cause comes from counters that already move (challenges, 429/503) between batch start and the drift check.

## Not in this release (decided, with reasons)

- Probing only after a "stability period": weakens the drift guarantee. Rejected.
- Predictive back-off from latency: later, measure first (record P50/P95 and first-429 timing, act on nothing).
- Suggesting API calls from the crawl's API list: not certain whether those routes were already requested; needs checking before any claim is printed.
- Any WAF/bypass, login automation, JS rendering or plugin system.

## Tests and checks

- Unit tests: classifier (one case per producer string), percent text, suggestion rules (including "never mentions IP/cookie/user agent"), withdrawal evidence, calibration line.
- Integration tests on the local test servers only (`tests/support`): a server that refuses with 429, one that serves a Cloudflare-style block page, one that times out, one whose reply changes after a recheck.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` on Windows; the same on Debian 13 (server) after pushing the branch. (`cargo fmt --check` is not a project check: the existing files already differ from default rustfmt.)
- Existing 248 tests must still pass unchanged.

## Release steps (only when the owner says so)

Bump version to 0.8.0, CHANGELOG, README, tag, GitHub release workflow, `cargo publish` run by the owner. Until then: Gitea branch only.
