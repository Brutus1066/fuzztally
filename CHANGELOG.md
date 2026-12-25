# Changelog

## 1.1.0

A review of the whole program, by reading, by broken and hostile input, and by scanning test sites with known pages. Each fix has a test that failed before it.

Pages missed, or found that are not there:

- Page titles are shown as the page has them. Before, the word that was tried came out garbled and every number as 0 (`phpMyAdmin 0.0.0`), and title filters did not match. `--compare` still leaves numbers and the word out, also against reports of 1.0.0. JSON has the form used for comparing as `title_pattern` when it differs.
- Sites that show the word percent-encoded (`/login?next=%2Fadmin`), in capitals, in lower case, with spaces for dashes, without its extension or without the last slash stopped the scan with "not-found page changed", or gave false hits.
- On sites that answer 200 for everything with one title and a large menu, real pages could all be missed without a word. Where the not-found page is always the same text, any other text is now looked into.
- A block page that was up while the scan learned the not-found pages could hide real pages without a word, whether it ended before the scan or during it. If it never ends, the scan says that the not-found page changed.
- Extensions of 6 to 10 letters (`web.config`, `db.sqlite`), extensions in capitals and words with a query (`index.php?id=1`) that a server refuses for every name were reported as found.
- Lists of numbers were compared with random letters, and `--encode` words with random words that were not encoded, so a site that refuses those reported every word as found.
- Replies that came compressed without being asked for, or with `-H "Accept-Encoding: gzip"`, were compared as raw bytes, which hid every page. gzip and deflate are now unpacked; another compression leaves the words unfinished and says why.
- `--params` found nothing on pages that refuse many names at once, long addresses or unknown names, and dropped the query of a page such as `/item?id=5`. It now asks in smaller groups, or one by one, and says so.
- A hit whose comparison got no reply in a bad moment of the site stayed in the list. It is now asked again. Every hit is now compared with a second random word, which removes most wrong hits on sites whose not-found page varies at random.
- A site that only sends every address on to `https`, or adds a `/`, gave an empty result without a hint. The scan now names what to do.
- One very long word, or one kind of name the server never answers, could leave a whole batch unfinished or stop the scan, and every resume with it.
- `--recursion`, `--backups` and `--leftovers` skipped folders behind a relative or percent-encoded redirect.
- `--mode pitchfork` removed repeated words from each list on its own, which paired all later words wrongly.
- `-d` without a `Content-Type` sent none, so many servers did not read the form. It is now sent as a form, or as JSON.
- Wordlists and URL lists in UTF-16, as PowerShell 5 writes them, were read as nonsense. Words that are not UTF-8 are named.
- `--raw-path` sent a word that ends in a space without it, and left out the login of `https://user:pass@host`.

Results lost:

- `| head -1`, or any reader that left early, ended the scan without its result and resume files.
- `--resume` with the same `-o` replaced the hits of the first part. The rest now goes to `hits-2.json`.
- `--target-words` with two lists, or with a word that cannot be sent, could not be resumed.
- `--brief` listed pages of the same size as one, and lost the parameters found on the others. Unfinished `--params` names are now in `--brief` and JSON, and such a scan is not called complete.
- Unfinished words in a body or a header were listed without the word.
- `-o` on the wordlist itself replaced it, and a missing output folder was noticed only after the scan. Both are now said before it starts.
- A hit seen once before a stop, without any check, is now unfinished instead of found.

Hostile or unusual sites:

- A page of deeply nested lists that looked like an API description crashed the program, and one with YAML aliases could fill the memory. So could a made-up `.DS_Store` or `wc.db`.
- Control, bidirectional and invisible characters from a site no longer reach the terminal, CSV or Markdown. More CSV cells are protected from being read as formulas, and Markdown shows links and HTML from a title as text.
- API descriptions with an emoji written as `\ud83d\ude00` were not read. `--url-list` cut long API paths and left out endpoints after the 500th.
- `.git/index` files with SHA-256 ids or more than 5,000 files, and Subversion databases with small pages, are read in full.
- Sitemaps with CDATA, links with the default port, `.gitignore` files with a byte order mark and cookies without a value are read. A dead sitemap index costs at most 10 requests.
- `--archive` could send a private host name written with a final dot, or with `--archive-server https://web.archive.org/`.

MCP server:

- A word could become the `Host` header through a marker in a header name.
- A line that is not UTF-8 ended the server, a cancellation right after the call was missed, and the limit of 20,000 words did not hold together with a list.

And:

- `--max-time` now covers `--params`, and a stop no longer waits out `--delay`.
- Very small `--rate` and very large `--max-time` or `--threads` values crashed. `--rate` starts at 0.001.
- `--format` without `-o`, `--recursion-status` without `--recursion` and `--params-thorough` without `--params` are errors instead of being ignored.
- `password-in-page` no longer fires on labels (`"password": "Password"`), `possible-webshell` needs a form, `login-form` no longer takes `data-type="password"` for a field, and `phpinfo` knows the title of current PHP.
- `--dry-run --raw-path` shows the paths as they are sent.
- Resume files of 1.0.0 still work, except for scans with `-d` and no `Content-Type`.

## 1.0.0

Finds names no wordlist has, and needs no wordlist to start.

- `--leftovers` looks for `.DS_Store`, `.git/index`, `.gitignore`, `.svn/entries`, `.svn/wc.db` and `CVS/Entries` in every folder found, reads the file names in them, and asks for each one with the usual checks. On a Git checkout served without directory listings it found 66 of 67 project files; 0.10.0 found 1 with the same words.
- Built-in wordlists: `-w @common`, `@api`, `@modern`, `@legacy`, `@leaks` or `@all`, several with a comma. `fuzztally lists` shows and prints them.
- `--archive` asks for the paths a web archive has seen on the host. It sends the host name to web.archive.org, never a private name, header or cookie. `--archive-server` names another one.
- `--url-list FILE` checks a list you have: URLs, a HAR recording or an OpenAPI description.
- `-e auto` adds the extensions the site gives away by its cookies, headers and links.
- `--backups` tries 25 names for a file instead of 10 (`NAME.txt`, `STEM_old.EXT`, `Copy of NAME` and others), packed copies of folders, and copies named after the host.
- `fuzztally skill` prints a skill file for AI agents. The MCP `scan` tool takes built-in lists, `leftovers` and `auto` extensions.
- `--crawl` reads the addresses in a Java `WEB-INF/web.xml`.
- New tags: `ds-store`, `svn-repository`, `cvs-repository`, `ignore-file`, `terraform-state`, `compose-file`, `agent-config`, `actuator`, `password-hashes`, `frontpage`, `anthropic-key`, `openai-key`, `gitlab-token`, `npm-token`; Access databases count as `database-file`, ASP.NET trace and ELMAH pages as `debug-page`.
- Fixed: with `--crawl --backups`, a folder got one old-copy check, so files found there later, by a link, had none.
- Fixed: a resumed `--crawl` scan did only the first of several saved jobs for the same folder and dropped the others without a word.
- Fixed: a not-found page that shows long words cut short (`performance-da...`) made long words look found. This was a known limit of 0.10.0.
- `found_by` in reports can now also be `leftover`, `archive` or `url-list`. A resume file written by 0.10.0 for a scan with `--backups` or `--crawl` still works.

## 0.10.0

A review of the scan engine. Each fix has a test that failed before it.

- Fixed: words with folders in them (`api/users`, `admin/login.php`) were checked against a random word at the top of the site. Where a part of the site has its own "not found" (JSON errors under `/api/`, a sign-in redirect under `/admin/`), every such word was reported as found. The random word now goes in the same folder. The same goes for hidden files (`.env`, `x/.git`) on servers that answer names with a leading dot in their own way.
- Fixed: a scan stopped in the middle of a batch (Ctrl-C, `--max-time`, a site that keeps refusing) could count words that got a passing block page as "not found", so `--resume` never asked them again. They are now unfinished.
- Fixed: a hit was called confirmed although the random word next to it never got an answer, or the scan stopped before the last check.
- Fixed: `Retry-After` given as a date, or as more than an hour, was read as one second. Both are now waited for, up to a minute at a time, and a stopped scan no longer sits out the pause.
- Fixed: the message about Cloudflare challenges described how to continue with a browser's cookie. It now says to ask the site's owner to allow the scan, or to lower `--rate`.
- Fixed: the status line counted the words of a batch twice when the batch was done again.
- Word shapes (each extension, with and without a trailing slash) are learned at the same time instead of one after another, so scans with many extensions start sooner.
- The engine is split into modules, without the parts that had become unused.

## 0.9.0

- `--compare old.json` shows what is new, changed or gone since an earlier scan. A page is gone only when this scan asked for it and got the not-found answer; one that timed out, was not asked or is hidden by a filter is listed as unknown. Exit code 3 when something changed. A report that was compared against is not replaced by an unfinished scan.
- Fixed: with the marker in the body or a header, every hit has the same URL, and all but the first were left out of `-o` files and `--brief` (the screen showed them all). Present since 0.6.0. Each such hit now also has `input`, the words that gave it, in JSON, CSV (a new last column), Markdown, `--jsonl`, `--brief` and the table.
- Fixed: a scan that stopped unfinished wrote `fuzztally.resume` over whatever was there, including what was left of a different scan. It now keeps that file and writes `fuzztally-2.resume`.
- The code is formatted with rustfmt (checked in CI), and the program's `main` and argument preparation are split into named steps. The same 40 scans, run with 0.8.0 and with the split code, gave identical output, files and exit codes.

## 0.8.0

- Unfinished words now say why: `unfinished_causes` (blocked, rate limited, timed out, connection trouble, target changed, scan stopped, unstable, not tried), in the summary line (`unfinished: 20 words (80% blocked, ...)`), in `-o` JSON and in `--brief`.
- `--brief` and JSON carry `suggested_next`: what the person running the scan could do, from the causes. Advice never helps get past a block: for blocked words it is to ask the site's owner to allow the scan.
- A hit that is taken back (the second look matched a known not-found page, or differed, or a not-found page learned later explained it) is kept as `withdrawn` with its reason and the evidence of the first and the later reply, in JSON, `--brief` and `--explain`.
- `--explain` ends with a calibration line: not-found kinds learned (and retired) and the drift events with their cause. Also in JSON and `--brief` as `calibration`.
- Three new tags for what a reply gives away: `php-source` (raw `<?php` came back as text, high), `node-source` (two or more signs of server-side Node code, medium) and `possible-webshell` (the page names itself like a well-known web shell, high). README has a section on checking your own site for any type of file with `-e` and `--backups`.
- Nothing that is sent to the site changes in this release; the new fields only report what was already seen.

## 0.7.0

- `--params-thorough` asks a page where nothing was found again with 8 names per request, for pages that read only the first few names of a request.
- `--params [FILE]` finds the parameter names each found page reacts to: many names per request, each with its own marker value, compared with how the page answers names it does not know; different groups are cut in halves down to single names, and a name is reported only if it differs again next to a random control. `--params-in post`, `--params-chunk`, `--params-max`. Results are listed under the hits and carried in the JSON (`found_params`), CSV and `--brief` output. Every name is accounted for; failed requests are cut up, never dropped.
- `--raw-path` sends the words the URL parser would change (`../x`, `%2e%2e/x`, `a/./b`, `a#b`, `a\b`) exactly as written. A small HTTP/1.1 sender writes the path into the request line; only requests that need it use it, the rest still go through the normal client. It has no proxy and does not follow redirects, and `--raw-path` with `--proxy` is refused; `--replay-proxy` lists such hits as not replayed. Without the flag nothing changes: those words are still named and left out.
- `--vhost DOMAIN`: find virtual hosts. Each word is tried as WORD.DOMAIN on the server given by `-u`, as both the Host header and the TLS server name, so sites chosen by SNI are found too.
- Live hits: on a terminal, each hit is printed as soon as it has been confirmed, not only when its folder is done; a hit that is later explained by a learned page is withdrawn. `--no-live` turns it off.
- Fixed: a word that is also ordinary text of the not-found page ("There is no page called X on this server": `page`, `server`, `called`) was reported as found, because cutting the word out of the reply also cut it out of that text. The reply to the random probe is now compared with the word put in the random word's place, also in capitals. Reproduces in every kind of scan of 0.6.0.
- Fixed (`--vhost`): a resumed scan checks the server and domain, and a word that is part of the domain is not a site.
- Fixed: with no `--rate`, every request still went through the timer, even when it was due at once; on Windows that waits for the next timer tick (about 15 ms). 20,000 words against a local server at 20 threads: 12.4 s before, 1.9 s after.

## 0.6.0

Says more about what it finds, follows what the site names, and works with AI agents.

- Every hit has facts read from the reply, with no extra requests: tags (login and upload forms, directory listings, stack traces, `.env` and `.git` files, database dumps, secrets by kind and never by value, and more), a priority, technology, forms and their field names, parameter names, and the endpoints of an OpenAPI or Swagger description. Tags show in the table; JSON has everything; CSV and Markdown have new columns.
- `--crawl` follows links, paths in JavaScript, source maps and API descriptions, from the start page, `robots.txt`, the sitemaps and every page found. Each name is calibrated and re-checked like any word. It only reads, stays on the site, skips sign-out and delete paths, and works with `--recursion`, `--backups` and `--resume`.
- `--brief` prints one short ranked JSON report.
- `fuzztally mcp` is a Model Context Protocol server (protocol 2026-07-28, and the older `initialize` handshake) with a `scan` tool that only reaches sites named with `--allow`.
- `--options` asks each hit which methods it allows.
- `header.NAME` in `--match` and `--filter`.
- A `429` with `RateLimit-Reset` and no `Retry-After` is waited out.
- Fixed: `--replay-proxy` ignored `--rate`.
- Fixed: titles and redirects from the target were printed with any control characters they held, so a page could send escape codes to your terminal.

## 0.5.0

Cloudflare in front of the target, and cookies a site hands out while you scan.

- Cloudflare challenge and block pages are recognised (`cf-mitigated: challenge`, or a 403/503 from Cloudflare whose page carries the challenge or block markers). They are never taken as an answer, so they cannot turn every word into "not found": the words are retried, reported as unanswered, counted (`challenged` in the JSON summary, a note on the summary line) and kept for `--resume`. They slow the scan down like a refusal, and 8 in a row stop it with advice. Nothing is solved or bypassed; a plain 403 from the site behind Cloudflare is still an answer.
- `--keep-cookies` keeps the cookies a site sets and sends them back to that host only; cookies from `-b` are the starting values, and a cookie the site sets replaces a starting one of the same name.

## 0.4.0

More control over what is sent and how fast, for the same accounting of every word.

- A status line while the scan runs, on standard error when it is a terminal: words done in the current folder, requests a second, hits so far, words waiting for a retry and time left. `-q` turns it off.
- `--rate N` sends at most N requests a second over the whole scan. Probes, re-checks and retries count too, so the cap holds; slowing down after 429 and 503 still works on top of it. `--delay` waits a fixed or random time before each request.
- `--max-time` stops the scan after a time like `30m`; what is left is saved, and `--resume` finishes it.
- `--request FILE` reads a raw request saved from Burp, ZAP or a browser, with the marker anywhere in it. Content-Length, Accept-Encoding and the connection headers are set by fuzztally itself, and a note says so.
- Several targets: `-u` more than once, or `--urls-file`. Each gets its own calibration; a site that answers everything with 200 cannot hide the real pages of another. The resume file covers all of them.
- `-w -` reads a wordlist from standard input. `--encode` changes every word before it is sent (URL encoding, base64, hex, lower and upper case, in any order).
- `-b` for cookies and `-A` for the User-Agent. `-r` follows redirects and reports the page reached.
- `--jsonl` and `--silent` leave standard output to the hits, one JSON object or one URL per line, for piping into other tools.
- Response time: shown in JSON and CSV results as `time_ms`, and a `time` field in `--match` and `--filter` (`--match 'time > 2000'`).

## 0.3.0

- Words now reach the server exactly as written, or are not sent and are named. 0.2 let the URL parser change some words before sending: `../x` went as `/x`, `%2e%2e//site` as `//site`, `admin#top` as `/admin`, so the reply was reported under a word that was never asked for. Now every word is checked before the scan; those the parser would change (a `.` or `..` part, also written `%2e`, a `#`, a `\`, a tab) are listed in a note and left out. Spaces and other characters are still percent-encoded, which does not change the path.
- A word that starts with `/`, placed right after a `/` in the URL, is sent without the extra `/` (`/api-docs` as `/api-docs`, not `//api-docs`). If that makes it the same as another word, it is sent once. A note says how many.
- Lists from SecLists without typing the folder: a relative `-w` path that is not in the current folder is looked for in `SECLISTS`, `/usr/share/seclists` and the other places Kali, Parrot and BlackArch use, `~/SecLists`, and then `/usr/share/wordlists`. So `-w Discovery/Web-Content/common.txt` works where SecLists is installed. A note says where the list was read from.
- `-e php,bak` also tries every word with each extension: `admin`, `admin.php`, `admin.bak`. Words ending with `/` get none.
- `--dry-run` shows each URL as it is sent, percent-encoded.
- Tested with SecLists' `common.txt` (4,751 words, nothing changed) and `fuzz.txt` (5,384 words: 75 with a leading `/`, 35 of which were then the same as another word, and 2 that cannot be sent as written), against a server that records every request line.

## 0.2.0

- `--resume` now works with `--recursion`. The resume file records every folder: done, partly done (with the words still to do), or not started. A resumed scan does only what is left, and scans the folders it finds on the way. Resume files written by 0.1 still work.
- `--target-words` adds the words the site names itself: every part of every same-site path in `robots.txt`, the sitemaps (including those it lists) and the links on the page being scanned. They are scanned and counted like your own words, and kept in the resume file.
- `--backups` looks for old copies of every file found, in the same folder: `NAME.bak`, `NAME.old`, `NAME.orig`, `NAME.save`, `NAME.tmp`, `NAME.swp`, `NAME~`, `.NAME.swp`, and `STEM.bak` and `STEM.old` for names with an extension. The check is a scan of its own, with its own calibration, so a site that answers `.bak` names differently does not cause false hits.
- `-x` sends every request through a proxy (`http://`, `https://`, `socks5://`, `socks5h://`). `--replay-proxy` sends each hit shown, once, through a proxy after the scan. `-k` accepts any TLS certificate.
- Proxy settings in the environment (`HTTP_PROXY` and the like) are no longer used. 0.1 used them without saying so; now requests go where the URL says, or through `-x`.
- The README shows method and parameter discovery (the marker in `-X` or as a parameter name), tested against the test server.
- New binaries: Linux x64 static (musl), Linux arm64 and macOS Intel, next to Windows x64, Linux x64 and macOS Apple silicon. Every binary is checked to run and to report its version before it is packaged.
- The test server has new folders for these features, and a tiny HTTP proxy, SOCKS5 proxy and HTTPS server for the tests.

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
