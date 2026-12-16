| Scenario | Tool | Exact answer | Real pages missed | False hits (worst run) | Wrong without a warning | Requests (median) | Seconds (median) |
|---|---|---|---|---|---|---|---|
| 403 everywhere, plus a real page with the same line count | fuzztally | 5 of 5 | 0 | 0 | 0 | 47 | 0.2 |
| 403 everywhere, plus a real page with the same line count | ffuf (default) | 0 of 5 | 0 | 36 | 5 | 37 | 0.2 |
| 403 everywhere, plus a real page with the same line count | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| 403 everywhere, plus a real page with the same line count | feroxbuster | 5 of 5 | 0 | 0 | 0 | 51 | 1.0 |
| soft 404: 200 page with timestamp and reflected word | fuzztally | 5 of 5 | 0 | 0 | 0 | 47 | 0.2 |
| soft 404: 200 page with timestamp and reflected word | ffuf (default) | 0 of 5 | 0 | 36 | 5 | 37 | 0.2 |
| soft 404: 200 page with timestamp and reflected word | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| soft 404: 200 page with timestamp and reflected word | feroxbuster | 5 of 5 | 0 | 0 | 0 | 51 | 1.0 |
| JSON API, error bodies change every request | fuzztally | 5 of 5 | 0 | 0 | 0 | 47 | 0.2 |
| JSON API, error bodies change every request | ffuf (default) | 5 of 5 | 0 | 0 | 0 | 37 | 0.2 |
| JSON API, error bodies change every request | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| JSON API, error bodies change every request | feroxbuster | 5 of 5 | 0 | 0 | 0 | 51 | 1.0 |
| case-insensitive folder | fuzztally | 5 of 5 | 0 | 0 | 0 | 47 | 0.2 |
| case-insensitive folder | ffuf (default) | 5 of 5 | 0 | 0 | 0 | 37 | 0.2 |
| case-insensitive folder | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| case-insensitive folder | feroxbuster | 5 of 5 | 0 | 0 | 0 | 51 | 1.0 |
| wildcard folder (nothing real) | fuzztally | 5 of 5 | 0 | 0 | 0 | 43 | 0.1 |
| wildcard folder (nothing real) | ffuf (default) | 0 of 5 | 0 | 36 | 5 | 36 | 0.2 |
| wildcard folder (nothing real) | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 42 | 0.2 |
| wildcard folder (nothing real) | feroxbuster | 5 of 5 | 0 | 0 | 0 | 50 | 1.0 |
| first 2 requests per path dropped | fuzztally | 5 of 5 | 0 | 0 | 0 | 143 | 4.5 |
| first 2 requests per path dropped | ffuf (default) | 0 of 5 | 5 | 0 | 0 | 74 | 0.2 |
| first 2 requests per path dropped | ffuf -ac | 0 of 5 | 5 | 0 | 0 | 74 | 0.2 |
| first 2 requests per path dropped | feroxbuster | 0 of 5 | 5 | 0 | 0 | 51 | 1.0 |
| 429 rate-limit window mid-scan | fuzztally | 5 of 5 | 0 | 0 | 0 | 63 | 0.7 |
| 429 rate-limit window mid-scan | ffuf (default) | 5 of 5 | 0 | 0 | 0 | 37 | 0.2 |
| 429 rate-limit window mid-scan | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| 429 rate-limit window mid-scan | feroxbuster | 0 of 5 | 0 | 15 | 5 | 51 | 1.0 |
| block page (200) mid-scan | fuzztally | 5 of 5 | 0 | 0 | 0 | 78 | 0.5 |
| block page (200) mid-scan | ffuf (default) | 0 of 5 | 0 | 6 | 5 | 37 | 0.2 |
| block page (200) mid-scan | ffuf -ac | 0 of 5 | 0 | 10 | 5 | 43 | 0.2 |
| block page (200) mid-scan | feroxbuster | 0 of 5 | 0 | 10 | 5 | 51 | 1.0 |
| folder redirect, no recursion | fuzztally | 5 of 5 | 0 | 0 | 0 | 46 | 0.2 |
| folder redirect, no recursion | ffuf (default) | 5 of 5 | 0 | 0 | 0 | 37 | 0.2 |
| folder redirect, no recursion | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 43 | 0.2 |
| folder redirect, no recursion | feroxbuster | 5 of 5 | 0 | 0 | 0 | 50 | 1.0 |
| speed: 5,000 words, plain 404 site | fuzztally | 5 of 5 | 0 | 0 | 0 | 5,017 | 1.4 |
| speed: 5,000 words, plain 404 site | ffuf (default) | 5 of 5 | 0 | 0 | 0 | 5,002 | 2.9 |
| speed: 5,000 words, plain 404 site | ffuf -ac | 5 of 5 | 0 | 0 | 0 | 5,008 | 2.9 |
| speed: 5,000 words, plain 404 site | feroxbuster | 5 of 5 | 0 | 0 | 0 | 5,016 | 2.1 |
