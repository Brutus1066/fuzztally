// The standard macros panic when the reader has gone (`| head -1`), which would lose the
// result files and the resume file. A line nobody reads is dropped instead.
macro_rules! print {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!($($t)*)); }};
}
macro_rules! println {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!("{}\n", format_args!($($t)*))); }};
}
macro_rules! eprint {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!($($t)*)); }};
}
macro_rules! eprintln {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", format_args!($($t)*))); }};
}

mod app;

use app::{finish, report, scan, text::fail};
use clap::Parser;
use fuzztally::{cli::Args, lists, mcp, prepare::prepare, skill};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut raw = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    match raw.next().as_deref() {
        Some("mcp") => return mcp::main(raw),
        Some("skill") => {
            print!("{}", skill::TEXT);
            return ExitCode::SUCCESS;
        }
        Some("lists") => {
            return match lists::command(raw.next().as_deref()) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            };
        }
        _ => {}
    }
    // clap exits with 2 on a usage error, which here means "words left unfinished".
    // Usage errors exit with 1 instead; --help and --version still exit with 0.
    let args = match Args::try_parse() {
        Ok(a) => a,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { 1 } else { 0 });
        }
    };
    command(&args).unwrap_or_else(fail)
}

fn command(args: &Args) -> Result<ExitCode, String> {
    let plan = prepare(args).map_err(|e| e.to_string())?;
    // a bad expression is reported before the warnings and the dry run
    args.build_filter()?;
    if args.recursion {
        args.recursion_ranges()?;
    }
    for w in &plan.warnings {
        eprintln!("note: {w}");
    }
    if args.dry_run {
        scan::dry_run(args, &plan);
        return Ok(ExitCode::SUCCESS);
    }
    let (scan, run, params) = scan::run(args, plan)?;
    let mut totals = report::totals(&scan, &run);
    report::print_summary(&scan, &run, &totals);
    Ok(finish::finish(&scan, &run, &mut totals, params.as_deref()))
}
