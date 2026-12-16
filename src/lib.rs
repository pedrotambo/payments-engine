//! Toy payments engine: applies transactions to client accounts.

mod domain;
#[cfg_attr(not(test), expect(dead_code, reason = "run_concurrent calls it"))]
mod engine;
mod io;

use std::io::{Read, Write};

use crate::domain::bank::Bank;
use crate::io::input::{InputError, Row};

/// Why the run stopped: the input could not be read, or the output or a warning could not be written (README rule 11).
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Input(#[from] InputError),
    #[error("cannot write output: {0}")]
    Output(#[from] std::io::Error),
}

/// Applies every row and writes the accounts at the end; each skipped or rejected row is one warning line.
pub fn run(input: impl Read, output: impl Write, mut warnings: impl Write) -> Result<(), RunError> {
    let mut bank = Bank::default();
    for row in io::input::read(input)? {
        let Row { line, command } = row?;
        match command {
            Err(error) => writeln!(warnings, "line {line}: skipped: {error}")?,
            Ok(command) => {
                if let Err(rejection) = bank.process(command) {
                    writeln!(warnings, "line {line}: rejected: {rejection}")?;
                }
            }
        }
    }
    io::output::write(bank.accounts(), output)?;
    warnings.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Outcome {
        result: Result<(), RunError>,
        output: String,
        warnings: String,
    }

    fn run_on(input: impl Read) -> Outcome {
        let (mut output, mut warnings) = (Vec::new(), Vec::new());
        let result = run(input, &mut output, &mut warnings);
        Outcome {
            result,
            output: String::from_utf8(output).unwrap(),
            warnings: String::from_utf8(warnings).unwrap(),
        }
    }

    struct FailsOnRead;

    impl Read for FailsOnRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read failed"))
        }
    }

    #[test]
    fn applies_rows_and_warns_once_per_skipped_or_rejected_row() {
        let input = "type,client,tx,amount\n\
                     deposit,1,1,5.0\n\
                     bogus,1,2,1.0\n\
                     withdrawal,1,3,9.0\n\
                     deposit,1,4,1.0\n";
        let outcome = run_on(input.as_bytes());
        assert!(outcome.result.is_ok());
        assert_eq!(
            outcome.output,
            "client,available,held,total,locked\n1,6.0000,0.0000,6.0000,false\n"
        );
        assert_eq!(
            outcome.warnings,
            "line 3: skipped: unknown transaction type \"bogus\"\n\
             line 4: rejected: insufficient available funds\n"
        );
    }

    #[test]
    fn writes_nothing_when_the_header_is_invalid() {
        let outcome = run_on("kind,client,tx,amount\ndeposit,1,1,5.0\n".as_bytes());
        assert!(matches!(
            outcome.result,
            Err(RunError::Input(InputError::InvalidHeader))
        ));
        assert_eq!(
            (outcome.output, outcome.warnings),
            (String::new(), String::new())
        );
    }

    #[test]
    fn writes_nothing_when_the_input_fails_after_some_rows() {
        let input = "type,client,tx,amount\ndeposit,1,1,5.0\n"
            .as_bytes()
            .chain(FailsOnRead);
        let outcome = run_on(input);
        assert!(matches!(
            outcome.result,
            Err(RunError::Input(InputError::Read(_)))
        ));
        assert_eq!(outcome.output, "");
    }

    #[test]
    fn stops_when_the_output_cannot_be_written() {
        let input = "type,client,tx,amount\ndeposit,1,1,5.0\n".as_bytes();
        let result = run(input, &mut [0_u8; 8][..], Vec::new());
        assert!(matches!(result, Err(RunError::Output(_))));
    }

    #[test]
    fn stops_when_a_warning_cannot_be_written() {
        let skipped = "type,client,tx,amount\nbogus,1,1,5.0\n".as_bytes();
        let result = run(skipped, Vec::new(), &mut [0_u8; 4][..]);
        assert!(matches!(result, Err(RunError::Output(_))));

        let rejected = "type,client,tx,amount\nwithdrawal,1,1,5.0\n".as_bytes();
        let result = run(rejected, Vec::new(), &mut [0_u8; 4][..]);
        assert!(matches!(result, Err(RunError::Output(_))));
    }

    #[test]
    fn stops_when_buffered_warnings_cannot_be_flushed() {
        let skipped = "type,client,tx,amount\nbogus,1,1,5.0\n".as_bytes();
        let mut too_small = [0_u8; 4];
        let result = run(
            skipped,
            Vec::new(),
            std::io::BufWriter::new(&mut too_small[..]),
        );
        assert!(matches!(result, Err(RunError::Output(_))));
    }
}
