//! Runs the ground-truth server on its own, for the benchmark in `benchmarks/`.
//!
//! cargo run --release --example ground_truth -- [--block-after N] [--block-for N]
//!     [--limit-after N] [--limit-for N] [--flaky-drops N]
//!
//! Prints `127.0.0.1:PORT` on the first line, then serves until it is stopped. Ask
//! `/__stats` how many requests arrived.

#[path = "../tests/support/mod.rs"]
mod support;

use std::io::Write;

fn main() {
    let mut cfg = support::Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut num = || -> u64 {
            args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
                eprintln!("{flag} needs a whole number");
                std::process::exit(1)
            })
        };
        match flag.as_str() {
            "--block-after" => cfg.block_after = num(),
            "--block-for" => cfg.block_for = num(),
            "--limit-after" => cfg.limit_after = num(),
            "--limit-for" => cfg.limit_for = num(),
            "--flaky-drops" => cfg.flaky_drops = num() as u32,
            other => {
                eprintln!("unknown flag {other}");
                std::process::exit(1);
            }
        }
    }
    let server = support::Server::start(cfg);
    println!("{}", server.addr);
    std::io::stdout().flush().unwrap();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
