//! Command-line entry: runs the engine on the file named by the only argument.

use std::env;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next().map(PathBuf::from), args.next()) else {
        return fail("usage: payments-engine <transactions.csv>");
    };
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) => {
            return fail(format_args!(
                "error: cannot open {}: {error}",
                path.display()
            ));
        }
    };
    let output = BufWriter::new(io::stdout().lock());
    let warnings = BufWriter::new(io::stderr().lock());
    match payments_engine::run(file, output, warnings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(format_args!("error: {error}")),
    }
}

/// Unlike eprintln!, ignores a failed write to stderr instead of panicking: there is nowhere left to report it.
fn fail(message: impl Display) -> ExitCode {
    let _ = writeln!(io::stderr(), "{message}");
    ExitCode::FAILURE
}
