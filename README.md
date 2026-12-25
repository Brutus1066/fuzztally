# fuzztally

[![RepoShine 100/100](https://img.shields.io/badge/RepoShine-100%2F100-0b6e7a)](https://kindware.dev/reposhine/?repo=Brutus1066/fuzztally)

A web content-discovery fuzzer in Rust. You put a marker word anywhere in a request, it tries every word in your wordlists, and it tells you what happened to **every** word: found, not found, or still unfinished. Nothing is dropped without a message.

It also says what it found: technology, login and upload forms, exposed `.env` or `.git` files, secrets (by kind, never by value) and API endpoints. It follows what pages and scripts link to, reads the names out of [leftover files](#leftover-files) such as `.DS_Store` and `.git/index`, checks what a [web archive or your own list](#an-archive-or-a-list-of-urls) remembers, and tells you what changed since your last scan. Wordlists are built in, and AI agents can run it through its [MCP server or skill file](#for-ai-agents).

Use it only on sites you own or are allowed to test. It has no way around firewalls, rate limits or logins, and it slows down when a site pushes back.

![fuzztally finding the one real page on a site that answers 200 to everything, then scanning inside a folder it found](docs/screenshot.png)

Real output from two runs against the local test server used for the benchmarks below, rendered as an image. The first site answers every unknown path with a 200 "not found" page that carries a timestamp and repeats the word; fuzztally learns that page and reports only the real one. The second shows `--recursion`: it found `/rec/docs`, then scanned inside it.

## Install

```
cargo install fuzztally
```

or download a binary from the GitHub releases page: Windows (x64), Linux (x64, a static x64 build that runs on any distribution, arm64) and macOS (Apple silicon, Intel). Each release has a `SHA256SUMS.txt` and build attestations (`gh attestation verify FILE -R Brutus1066/fuzztally`).

## Start here

```
fuzztally -u https://your-site/TALLY -w @common --crawl                     # a first look
fuzztally -u https://your-site/TALLY -w @leaks --leftovers --backups        # what should not be public
fuzztally -u https://your-site/TALLY -w @legacy,@common -e auto --leftovers # an old site
```

No wordlist to download: names that start with `@` are [built in](#wordlists).

## Usage

The marker word is `TALLY`. Put it where the word should go: the URL, the method, a header or the body.

```
fuzztally -u https://site.test/TALLY -w words.txt
fuzztally -u https://site.test/ -H "X-Forwarded-Host: TALLY" -w hosts.txt
# virtual hosts: each name is sent as Host and as the TLS server name (SNI)
fuzztally -u https://203.0.113.10/ --vhost site.test -w names.txt -k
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

Five short lists come with the program. `fuzztally lists` shows them, and `fuzztally lists @leaks` prints one, to read or to save and change.

| | |
|---|---|
| `@common` | pages and folders most sites have |
| `@api` | where APIs live and describe themselves: OpenAPI, GraphQL, WSDL, OData |
| `@modern` | frameworks and their build output, cloud and container files, `.well-known`, files of AI agents (`.mcp.json`, `CLAUDE.md`, `llms.txt`) |
| `@legacy` | old code: classic ASP, CGI, FrontPage, ColdFusion, Java servers, Lotus Domino, early PHP and ASP.NET |
| `@leaks` | settings, keys, shell history, dumps, logs, version control |
| `@all` | all of them, about 1,300 words |

Several at once: `-w @leaks,@legacy`. They are written for fuzztally, not copied from another collection, and leave out names that do something when asked for (`logout`, `cron`, `actuator/heapdump`). They are for a good first scan; for a long one, a large list finds more.

Any text file with one word per line works, such as the lists in [SecLists](https://github.com/danielmiessler/SecLists) or [fuzz.txt](https://github.com/Bo0oM/fuzz.txt). Where SecLists is installed (Kali, Parrot, BlackArch, or a copy in `~/SecLists`), give the path inside it:

```
fuzztally -u https://site.test/TALLY -w Discovery/Web-Content/common.txt
fuzztally -u https://site.test/TALLY -w Discovery/Web-Content/raft-small-words.txt -e php,bak
```

A relative path not found in the current folder is looked for in `SECLISTS` (set it to the folder SecLists is in), `/usr/share/seclists`, `/usr/share/wordlists/seclists`, `/opt/SecLists`, `~/SecLists`, then `/usr/share/wordlists`. A note says which file was read.

Every word is sent as written. A word that starts with `/` right after a `/` in the URL loses the extra `/`. A word the URL parser would change before sending (a `.` or `..` part, also written `%2e`, a `#`, a `\` or a tab) is not sent, and a note names it, because the reply would belong to another path. With `--raw-path` such words are sent after all, exactly as written, by fuzztally's own small HTTP/1.1 sender (see below). Spaces and the like are percent-encoded, which does not change the path.

Several wordlists get a name each, and you choose how they combine:

```
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT          # every pair
fuzztally -u https://site.test/PATH.EXT -w names.txt:PATH -w exts.txt:EXT --mode pitchfork
```

`pitchfork` reads the lists side by side, line by line, so repeated words stay in. Lists can be UTF-8 or, as PowerShell 5 writes them, UTF-16.

With `-d` and no `Content-Type` of your own, the body is sent as a form, or as JSON if it starts with `{` or `[`.

It does not use `FUZZ`. That word is ffuf's, and real URLs can contain it. If you want it anyway: `--marker FUZZ`. If the marker is nowhere in the request, or two lists share a name, fuzztally stops before sending anything. `--dry-run` shows the requests it would send.

Other things you can do:

| | |
|---|---|
| `-e php,bak` | also try every word with each extension: `admin`, `admin.php`, `admin.bak` |
| `-e auto` | the same with the extensions the site gives away by its cookies, headers and links: `jsp`, `do` and `action` for a `JSESSIONID` cookie, `asp` for an `ASPSESSIONID` one. `-e auto,bak` adds your own |
| `--recursion` | scan inside each folder found, each with its own calibration (`--recursion-depth`, default 2) |
| `--target-words` | add the words the site names itself: paths in `robots.txt`, its sitemaps and the links on the page scanned |
| `--crawl` | follow what found pages, scripts, source maps and API descriptions name (see below) |
| `--leftovers` | look for `.DS_Store`, `.git/index`, `.gitignore`, `.svn` and `CVS` files in every folder found, and ask for the names in them (see below) |
| `--archive` | ask for the paths a web archive has seen on this host (see below) |
| `--url-list FILE` | ask for the paths in a file: URLs, a HAR recording or an OpenAPI description (see below) |
| `--params [FILE]` | after the scan, find which parameter names each page found reacts to (a file of names, or the built-in list) |
| `--params-in get\|post` | put those names in the query string (default) or a form body |
| `--params-chunk N`, `--params-max N`, `--params-thorough` | names per request (default 25), the most pages to look at (default 50), and a second pass at 8 names per request on pages where nothing was found |
| `--raw-path` | send words the URL parser would change (`../x`, `%2e%2e/x`, `a#b`, `a\b`) exactly as written; no proxy, no redirects for those requests |
| `--options` | ask each hit which methods it allows, with one `OPTIONS` request |
| `--brief` | print one short, ranked JSON report, made for programs and AI agents |
| `--backups` | look for old copies of what is found: 25 names for a file (`NAME.bak`, `NAME~`, `.NAME.swp`, `NAME.txt`, `STEM_old.EXT`, `Copy of NAME` and so on), `NAME.zip`, `NAME.tar.gz` and the like for a folder, and `HOST.zip`, `HOST.sql` for the site |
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
| `--compare old.json` | show what is new, changed or gone since an earlier scan (see below) |
| `--explain` | list the kinds of not-found page it learned, the hits that were taken back (with the evidence), and one line on how much it had to adapt |
| `--resume FILE` | finish what an earlier scan left over, `--recursion` and `--backups` included |
| `-t`, `--timeout`, `--retries` | threads (20), seconds per reply (10), retry rounds (3) |

Filter fields: `status`, `size`, `words`, `lines`, `time` (milliseconds the reply took), `type`, `title`, `redirect`, `body`, `word`, and `header.NAME` for any reply header. A header that is not there is empty, so `--match 'header.x-frame-options = ""'` finds pages without one. Operators: `= != < <= > >=`, and `~ !~` for a regular expression. Combine with `and`, `or`, `not` and brackets; `not` binds tightest, then `and`, then `or`. Hidden hits are still counted, and the summary says how many.

Exit codes: `0` every word was answered, `1` an error (bad flags, unreadable wordlist, a file that could not be written), `2` some words are unfinished, `3` with `--compare` only: every word was answered and something is new, changed or gone. In the case of `2` the unfinished words are listed and saved to `fuzztally.resume`, with every folder and old-copy check that was not finished, so `--resume` picks up exactly where the scan stopped. If the file named with `-o` exists by then, it holds the hits of the first part, so the rest goes to a second one (`hits-2.json`). If that file already holds what is left of a different scan, it is kept and the new one goes to `fuzztally-2.resume`.

Words added by `--target-words` are scanned and counted like your own, and kept in the resume file, so a resumed scan uses the same words. Old-copy names are counted too, and the summary says how many there were. Proxy settings in the environment (`HTTP_PROXY` and the like) are not used: requests go where the URL says, or through `-x`.

## What it tells you about a hit

Read from the reply that was already received, so it costs no requests:

- **Tags** such as `login-form`, `upload-form`, `directory-listing`, `stack-trace`, `env-file`, `git-repository`, `database-dump`, `terraform-state`, `compose-file`, `agent-config` (MCP servers of an AI agent), `password-hashes`, `phpinfo`, `api-description`, `source-map`, `auth-required`, and secrets by kind (`private-key`, `aws-key`, `github-token`, `anthropic-key`, `password-in-page` and others). The secret itself is never copied into the output.
- **Technology** from the `Server`, `X-Powered-By` and generator fields and from cookie names.
- **Forms** with their method, action and field names, **parameter names** seen in links, and the **endpoints** of an OpenAPI or Swagger description, in JSON or YAML.

The table shows the tags; JSON output has all of it, with a priority of `high`, `medium` or `low`. When the marker is in the body or a header, every hit has the same URL, so each also carries the words that gave it (`input`). A tag is a lead to check, not a proven vulnerability.

## What changed since last time

Save a report with `-o`, and give it to a later run of the same command with `--compare`:

```
fuzztally -u https://your-site/TALLY -w words.txt -o monday.json
fuzztally -u https://your-site/TALLY -w words.txt --compare monday.json -o tuesday.json
```

After the hits it lists what is **new**, what **changed** (status, redirect, title, tags, or a size difference of more than 32 bytes and 5%), and what is **gone**. "Gone" means this scan asked and got the site's not-found answer. A page that could not be asked (a timeout, a block, the time limit), is no longer in your wordlist, or is hidden by your filters is listed as **unknown**, with the reason, so an outage does not read as pages being removed. If the earlier scan was unfinished or had hidden hits, a note says that a "new" page may have been there then. It reports what the site answered, though: if every address now gets one page (a new login wall, or a block page served to the whole scan), fuzztally learns that page as not-found and the old hits show as gone. Look at why before acting on a long list. The same lists are in `-o` JSON and `--brief` as `compare`.

In a scheduled job, exit code `3` means something changed and `2` means the scan is unfinished. `--compare base.json -o base.json` keeps one file up to date; it is left as it was when the scan is unfinished.

## Checking your own site for files that should not be there

`-e` tries every word with any extensions you give it, and `--backups` looks for old copies of every page it finds, so fuzztally can look for any type of file, not only pages. For your own site:

```
fuzztally -u https://your-site/TALLY -w words.txt -e php,js,json,env,bak,old,orig,sql,zip,tar.gz,log,txt,map --backups --explain
```

Each hit is tagged by what it is. Three tags tell you the site is giving away or hiding something that matters:

- `php-source`: a reply contains raw `<?php`, so PHP code came back as text instead of running. This is high priority.
- `node-source`: a reply shows two or more signs of server-side Node code (`require('express')`, `app.listen(`, `process.env.` and the like). Medium priority, since client bundles can show one.
- `possible-webshell`: the page has the name of a well-known web shell and a form. High priority: if it is on your site, someone else is already using it, so check how it got there.

fuzztally only reports what a request returns. It cannot see a shell that has a name nobody guesses, or one that answers only to a secret; for that, compare the site's files with a clean copy.
Only use it on sites you own or may test.

## Following what the site names

```
fuzztally -u https://site.test/TALLY -w words.txt --crawl
```

`--crawl` reads the start page, `robots.txt`, the sitemaps and every page found: links, paths written in JavaScript, source maps, and API descriptions. Each name goes through the same not-found learning and re-checks as a word from your list, so a dead link is not reported.

- Only the site being scanned is asked. `--crawl-depth` (default 3) limits how many steps it follows, and `--crawl-max` (default 2000) how many paths.
- It only reads: it needs `GET` or `HEAD`, endpoints an API description lists under other methods are reported but not sent, and paths that look like they sign out or delete (`logout`, `delete` and the like) are not requested. That list is a safety net, not a guarantee: on a site where a plain link changes things, do not crawl with a logged-in cookie.

## Leftover files

```
fuzztally -u https://your-site/TALLY -w @leaks --leftovers
```

Some files list the names of the files around them, and sites give them away by mistake. A wordlist can find `.git/index`; it cannot guess `app/config/secret-keys.php`, which is written in it. `--leftovers` looks for these files at the start and in every folder found, reads the names, and asks for each one:

| File | Left by |
|---|---|
| `.DS_Store` | the macOS Finder |
| `.git/index` (versions 2, 3 and 4) | a site deployed with `git pull` or copied with its repository |
| `.svn/wc.db`, `.svn/entries` | Subversion, from 1.7 on and before |
| `CVS/Entries` | CVS |
| `.gitignore`, `.dockerignore`, `.npmignore` | names somebody did not want to share (patterns are skipped) |

A name in a file proves nothing about the site today, so each goes through the same not-found learning and re-checks as a word of your list. Names lead to folders, and folders to more leftover files.

Measured on a copy of this project's own Git checkout, served without directory listings, with the same words: 0.10.0 found 1 of the 67 project files on it, in 1,020 requests with `--crawl --backups --recursion`. `-w @leaks --leftovers` found 66, in 1,176 requests. The one left out is a picture.

Only names are read. fuzztally does not download the repository or rebuild its history. Pictures, fonts and other media are not asked for.

## An archive, or a list of URLs

- `--archive` asks [web.archive.org](https://web.archive.org) which addresses it has seen on the host, and checks which of them still answer. Old sites often keep pages that nothing links to any more. **This tells the archive the host name you are scanning**, and nothing else: no headers, no cookies. A name that only exists inside a network (`wiki.corp`, `10.0.0.5`) is never sent. The archive is slow, a minute is not unusual, and at times it is offline; the scan then goes on without it and says so. `--archive-server URL` asks another server with the same CDX interface.
- `--url-list FILE` takes what you already have: a list of URLs or paths from another tool, a HAR recording saved from a browser or proxy, or an OpenAPI or Swagger file. The result is the part of the list that is really there, without the soft 404s. URLs of other hosts are left out and counted.

Both work next to the wordlist, and count towards `--crawl-max` (default 2000 paths) together with `--crawl` and `--leftovers`. In reports, `found_by` says where each hit came from: `wordlist`, `old-copy`, `crawl`, `leftover`, `archive` or `url-list`.

## For AI agents

`--brief` prints one line of JSON: findings ranked by priority, pages that answer the same listed once, endpoints from API descriptions, whether every word got an answer, and what was left if not.

When words are left over it also says **why** and **what to do next**:

- `unfinished_causes` counts the unfinished words by cause: `blocked` (a challenge or block page came back), `rate_limited` (HTTP 429 or 503), `timeout`, `network`, `changed` (the site's not-found page changed during the scan), `stopped`, `unstable`, `not_tried`. The summary line says the same in words: `unfinished: 20 words (80% blocked, 20% rate limited)`.
- `suggested_next` is a short list of `{"action", "why"}`, built only from those counts (for example `lower_rate`, `raise_timeout_or_wait`, `resume`). For blocked words it is `ask_owner_to_allow_scan`: fuzztally never advises getting past a block, only asking the site's owner or being gentler with it. It is left out when nothing needs doing.
- `withdrawn` lists hits that were taken back after a second look, each with a `reason` (`recheck_is_not_found`, `recheck_mismatch`, `later_learned_as_not_found`) and what the first reply and the later one looked like (`status`, `size`, `words`, `lines`, `hash`), so a false positive can be checked afterwards instead of just vanishing.
- `calibration` says how much it had to adapt: not-found kinds learned and retired, and how often the not-found page changed mid-scan (a block page, a rate limit, or something else).

The same fields are in `-o` JSON under `summary` (`unfinished_causes`, `withdrawn`, `calibration`, `suggested_next`). None of this changes what is sent to the site.

`fuzztally skill` prints a skill file (`SKILL.md`) for agents that work in a shell. It teaches which scan fits which question, how to read the report, and to ask before scanning a site the user has not cleared. For Claude Code:

```
mkdir -p ~/.claude/skills/fuzztally && fuzztally skill > ~/.claude/skills/fuzztally/SKILL.md
```

`fuzztally mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server with one tool, `scan`. It can only scan the sites you name when you start it.

In a client that reads a JSON configuration:

```json
{ "mcpServers": { "fuzztally": { "command": "fuzztally", "args": ["mcp", "--allow", "https://staging.example.com"] } } }
```

A client with an "add server" command takes the same command line: `fuzztally mcp --allow https://staging.example.com`.

`--allow` can be repeated; scheme, host and port must match. The agent can send its own words or name a built-in list. `--wordlists DIR` lets it name lists in one folder too, `--max-time` (default 10m) and `--rate` put a ceiling on every scan. The agent cannot set the `Host` header, follow redirects off the site, use a proxy or read other files. Text in the results comes from the scanned site, so an agent should treat it as data, not as instructions.

## Finding parameters

`--params` takes the pages the scan found (GET, status 200 to 399) and asks which parameter names each one reacts to. One name per request would be 560 requests per page with the built-in list; instead many names go in one request, each with its own marker value, and the reply is compared with how the page answers names it does not know.

- A group is different if a marker value comes back in the page, or the page no longer looks like the baseline.
- A different group is cut in half and each half asked again, down to single names. If neither half differs alone, every name is asked alone.
- A name is reported only after it is asked again with a new value next to a random control name. It must differ again and the control must not.
- Names the page itself shows (links, form fields) go first, and names already in the address are left out.
- A group that differs must differ again when asked again; one odd reply (a rare banner, a changing block) is not a finding. A name is reported only if it differs three times running, each with a new value, while three random names asked alone do not change the page the same way.
- The page's own variation is measured first, with random names kept apart from the ones that teach the baseline. A page that echoes everything it is given, or whose replies differ by more than a tenth in size, is noticed and said so; then only names shown back and changes of status, redirect or type are reported, because the shape of the page cannot be trusted.
- Some pages read only the first few names of a request. A name that reacts is put last in a full group; if it then does nothing, the number the page reads is found by halving and the rest of the list is asked again that many at a time. A page that echoes its names is checked the same way with the last name's value. Where no name reacted there is nothing to check this with, and a note says so. `--params-thorough` is the answer to that: a page where nothing was found is asked again 8 names at a time (about three times the requests for those pages only), and the output says it was tried, and what it found if anything. `--params-chunk N` sets the first pass.
- Every name ends as found, not found, unstable, unanswered with the reason, or not tried. A request that fails is cut into smaller ones, not dropped. If any are left over the exit code is 2.

Found names are listed under the hits, and are in `-o` JSON as `found_params` and in the CSV and `--brief` output. `--params-in post` sends them in a form-encoded body instead. A name that only matters together with another one cannot be told apart and is not reported (a note says so). Only use it on pages you may test.

## How it decides

1. **Learn what "not found" looks like.** Before the scan, it sends random words shaped like yours (same extension and trailing slash, numbers for numbers, encoded if yours are, in several lengths) and keeps what comes back.
2. **Compare the whole page, not one number.** A reply counts as not-found only if status, content type, title and redirect all match a learned page, and its size, word count, line count and a similarity hash are close. Close is not enough where the site answers something other than 404 or 410 and its not-found page has been exactly the same text every time: then a reply with any other text goes on to step 3, so a page that differs by one sentence under a large menu is still seen. Before comparing, the word that was sent, numbers, dates, ids and tokens are removed, also in capitals, percent-encoded (`next=%2Fadmin`), with spaces for its dashes or cut short (`performance-da...`), so a page that says "no such file 'xyz' at 14:03:22" still matches.
3. **Ask again, and once more later.** Every hit is requested again, next to a random word of the same shape in the same folder (`api/users` next to `api/x7k2...`, because parts of a site often have their own "not found"), and a third time, next to another random word, after its batch has passed the check in step 4. A reply that changes between the requests is never reported as found.
4. **Watch for the target changing.** After each batch, a random word must still get the normal not-found page. If it does not (a block page, a rate limit), fuzztally slows down, waits for the site to settle, and redoes the batch. If the scan is stopped before that check, hits of the batch are marked as not fully confirmed, and words that got a page nobody has checked yet stay unfinished.
   The not-found pages learned earlier must still come back too. If one is gone, either it or the page now in its place was a block page, so fuzztally waits up to a minute to see whether the old one returns. The words that met the page that passed are asked again.
5. **Account for every word.** Failed requests are retried with backoff. Words that stay unanswered or unstable are listed, counted, and kept for `--resume`. A hit whose comparison got no reply is asked again as well.

429 and 503 replies slow the scan down and honour `Retry-After` (or `RateLimit-Reset`), up to a minute at a time. If a site refuses 50 requests in a row, fuzztally stops and says so.

**Cloudflare.** A challenge page ("Just a moment...", `cf-mitigated: challenge`) or a Cloudflare block page comes from the protection layer, not from the site, so fuzztally never takes one as an answer: those words are retried, listed as unanswered, counted in the summary (`challenged` in the JSON) and kept for `--resume`, and 8 in a row stop the scan with a message that says what to do. It does not solve challenges, rotate IPs or fake a browser fingerprint. Ask the owner to allow the scan, or lower `--rate`, then finish it with `--resume`. A plain 403 or 503 from the site behind Cloudflare is still an ordinary answer.

## How it compares

I wrote a test server with ten situations where content-discovery tools go wrong, with the real pages known in advance. Each tool got the same wordlist (37 words, or 5,002 for the speed run) and 20 threads, everything else at its defaults, and a freshly started server. Five runs each, counting only hits inside the folder under test. The fuzztally column was run again with 1.1.0; the other tools' columns were measured with fuzztally 0.6.0. The cell is "runs where the tool reported exactly the real pages".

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

Speed run, 5,002 words against a plain site (median of 5, all four tools in one session, with fuzztally 0.1.0): fuzztally 2.0 s, ffuf (default) 2.8 s, ffuf -ac 2.9 s, feroxbuster 2.0 s. Timings only compare within one session, so new releases are timed against the one before: 1.0.0 and 0.10.0, alternating on Debian, twelve runs each, had a median of 0.40 s each.

What this does and does not show:

- The server is mine, built around the situations fuzztally was designed for. It shows that the design works and where other tools differ on those situations. It does not show how often they happen on real sites.
- ffuf with `-ac` does as well as fuzztally on the first four situations and on the wildcard folder. The ffuf issue about line counts (#387) did not reproduce on 2.3.0 with `-ac`. Without `-ac` ffuf reported every word on the soft-404 and wildcard sites.
- The differences are in the situations that change *during* a scan. When connections were dropped, ffuf printed an error count and feroxbuster put one in its JSON statistics, but neither retried, so the real page was missing. On the 429 window (feroxbuster) and the block page (all three) the answers were wrong and the tools gave no sign of it.
- fuzztally sends more requests, because it learns the not-found pages and checks each hit more than once. On the 37-word runs it sent 49 requests, against 37 for ffuf, 43 for ffuf -ac and 47 for feroxbuster. When connections drop and it retries, the gap is larger: 155 against 74 for ffuf -ac.
- A tool run against a real, remote server will be limited by the network, not by any of them.

Run it yourself: `cargo build --release --example ground_truth && cargo build --release`, then `python benchmarks/run.py --ffuf PATH --ferox PATH`. Results are in `benchmarks/RESULTS.md`.

## Limits

- `--target-words` adds words from the start page, `robots.txt` and the sitemaps once, before the scan. To follow pages and scripts found during the scan, use `--crawl`.
- `--crawl` reads paths written as text. A path a script builds from pieces at run time is missed, and it does not run JavaScript.
- `--recursion`, `--crawl`, `--leftovers`, `--archive` and `--url-list` need the marker at the very end of the URL, and `--backups` needs it in the path; all work with one wordlist.
- There is no login handling. Pass cookies with `-b`, tokens with `-H`, or a whole logged-in request with `--request`.
- On a terminal a hit is also printed as soon as its batch has been asked again and passed the drift check (a `hit` line on standard error), so a long scan shows what it has found while it runs. The table at the end of each folder is the answer: a hit that a page learned later explains, or that differs when asked again, is withdrawn with a `withdrawn` line, and the table leaves it out. Hits the filters hide are not announced. Nothing is printed this way when the output is redirected, with `-q`, or with `--no-live`. When the word is not part of the URL (it is in the body or a header), the line ends with the word in square brackets, so hits on the same URL can be told apart.
- A not-found page that shows only the start of a long word, with no dots behind it, is recognised when it shows at least 16 characters. A shorter piece without dots can still make a long word look found.
- A block page that is there from the first request to the last, or that is active when a scan is started or resumed and still there at the end, looks like the site's own not-found page. Pages behind it are then counted as not found. If the scan saw another not-found page before it, it says so. `--explain` shows what was learned.
- On a site whose not-found page varies, or says 404, a page that differs from it by less than 3% in size and has the same title and status is taken for it.
- On a site that picks one of several not-found texts at random, a word that is part of one of them can now and then be listed as a hit (1 of 60 scans of such a test site).
- A page that differs from the not-found page only in a number (`{"items": 0}` and `{"items": 12}`) is taken for it, because numbers are removed before comparing.
- On a site that answers 200 for everything with one fixed text, a remark that only one word gets ("did you mean ...?") makes that word a hit.
- A site that redirects every address to the same path elsewhere, such as from `http` to `https`, or that adds a `/` to every address, cannot be scanned as it is. fuzztally says so and names what to do.
- `--backups` asks up to 25 names for each file found, so on a site with many hits it is most of the requests. The summary says how many.
- The Subversion reader was tested with a database made by SQLite to Subversion's own table layout, and the `.DS_Store` reader with files written by a Python library, not with files from a live site. The Git reader was tested with indexes written by Git.
- IIS short names (`PROGRA~1`) are not used: there was no real IIS server to test against.
- On Debian 13 the packaged Rust (1.85) is older than the 1.89 this needs: install it with rustup.
- Several targets must have the same path after the host. `--rate` and `--delay` apply to the whole run, one target after another, not to each target separately.
- Paths are sent through a standard URL parser, so path-traversal words such as `../` or `%2e%2e/` cannot be sent as written. Without `--raw-path` they are named and left out, never sent changed. With `--raw-path` they go through a small sender of our own that writes the path into the request line as given: HTTP/1.1, one connection per request, no compression, no proxy (`--raw-path` with `--proxy` is refused) and no redirect following; HTTPS uses the system's trusted certificates, or any with `-k`. Only the requests that need it use that sender. Use it only on sites you may test.

## Licence

MIT or Apache-2.0, at your option.
