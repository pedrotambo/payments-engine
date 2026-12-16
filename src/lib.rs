//! Toy payments engine: applies transactions to client accounts.

mod domain;
mod engine;
mod io;

use std::io::{Read, Write};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread;

pub use crate::engine::partitioning::Partitioning;

use crate::domain::transaction_processor::TransactionProcessor;
use crate::engine::router::Router;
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
    let mut processor = TransactionProcessor::default();
    for row in io::input::read(input)? {
        let Row { line, command } = row?;
        match command {
            Err(error) => writeln!(warnings, "line {line}: skipped: {error}")?,
            Ok(command) => {
                if let Err(rejection) = processor.process(command) {
                    writeln!(warnings, "line {line}: rejected: {rejection}")?;
                }
            }
        }
    }
    io::output::write(processor.accounts(), output)?;
    warnings.flush()?;
    Ok(())
}

/// Like run, but reads each input on its own thread and processes each partition on its worker; a failing input only warns.
pub fn run_concurrent<R: Read + Send>(
    inputs: Vec<R>,
    partitioning: Partitioning,
    output: impl Write,
    mut warnings: impl Write,
) -> Result<(), RunError> {
    let run_failed = AtomicBool::new(false);
    thread::scope(|scope| {
        let (warning_sender, warning_receiver) = sync_channel(engine::CHANNEL_CAPACITY);
        let (router, job_receivers) = Router::new(partitioning);
        let workers: Vec<_> = job_receivers
            .into_iter()
            .map(|jobs| {
                let warnings = warning_sender.clone();
                scope.spawn(move || engine::worker::work(jobs, warnings))
            })
            .collect();
        let readers: Vec<_> = inputs
            .into_iter()
            .enumerate()
            .map(|(stream, input)| {
                let (router, warnings) = (router.for_another_stream(), warning_sender.clone());
                let run_failed = &run_failed;
                scope.spawn(move || {
                    engine::reader::read_stream(stream, input, router, warnings, run_failed)
                })
            })
            .collect();
        drop((router, warning_sender));
        let written = warning_receiver
            .iter()
            .try_for_each(|warning| writeln!(warnings, "{warning}"));
        if written.is_err() {
            run_failed.store(true, Ordering::Relaxed);
        }
        drop(warning_receiver);
        for reader in readers {
            reader.join().unwrap_or_else(|panic| resume_unwind(panic));
        }
        let mut processors = Vec::new();
        for worker in workers {
            processors.extend(worker.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        written?;
        io::output::write(
            processors.iter().flat_map(TransactionProcessor::accounts),
            output,
        )?;
        warnings.flush()?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::num::{NonZeroU16, NonZeroUsize};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::select;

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

    const HEADER: &str = "type,client,tx,amount\n";

    type Input = Box<dyn Read + Send>;

    fn text(text: &str) -> Input {
        Box::new(Cursor::new(text.to_owned()))
    }

    fn partitioning(partition_count: u16, worker_count: usize) -> Partitioning {
        Partitioning {
            partition_count: NonZeroU16::new(partition_count).unwrap(),
            worker_count: NonZeroUsize::new(worker_count).unwrap(),
        }
    }

    struct FailsOnWrite;

    impl Write for FailsOnWrite {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("write failed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn within_ten_seconds<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, receiver) = channel();
        thread::spawn(move || sender.send(run()));
        receiver.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn run_concurrent_on(inputs: Vec<Input>, partitioning: Partitioning) -> Outcome {
        within_ten_seconds(move || {
            let (mut output, mut warnings) = (Vec::new(), Vec::new());
            let result = run_concurrent(inputs, partitioning, &mut output, &mut warnings);
            Outcome {
                result,
                output: String::from_utf8(output).unwrap(),
                warnings: String::from_utf8(warnings).unwrap(),
            }
        })
    }

    fn sorted_lines(text: &str) -> Vec<&str> {
        let mut lines: Vec<_> = text.lines().collect();
        lines.sort_unstable();
        lines
    }

    #[test]
    fn run_concurrent_warns_with_the_stream_and_line() {
        let outcome = run_concurrent_on(
            vec![
                text("type,client,tx,amount\nbogus,1,1,1.0\n"),
                text("type,client,tx,amount\ndeposit,2,2,1.0\nwithdrawal,2,3,5.0\n"),
            ],
            partitioning(7, 2),
        );

        assert!(outcome.result.is_ok());
        assert_eq!(
            sorted_lines(&outcome.warnings),
            [
                "stream 0, line 2: skipped: unknown transaction type \"bogus\"",
                "stream 1, line 3: rejected: insufficient available funds",
            ]
        );
    }

    #[test]
    fn a_failing_stream_stops_only_itself() {
        let failing_mid_file =
            Cursor::new("type,client,tx,amount\ndeposit,3,3,3.0\n").chain(FailsOnRead);
        let outcome = run_concurrent_on(
            vec![
                text("type,client,tx,amount\ndeposit,1,1,1.0\n"),
                text("kind,client,tx,amount\ndeposit,2,2,2.0\n"),
                Box::new(failing_mid_file),
            ],
            partitioning(7, 2),
        );

        assert!(outcome.result.is_ok());
        assert_eq!(
            sorted_lines(&outcome.output),
            [
                "1,1.0000,0.0000,1.0000,false",
                "3,3.0000,0.0000,3.0000,false",
                "client,available,held,total,locked",
            ]
        );
        assert_eq!(
            sorted_lines(&outcome.warnings),
            [
                "stream 1: stopped: header must be: type, client, tx, amount",
                "stream 2: stopped: cannot read input: read failed",
            ]
        );
    }

    #[test]
    fn run_concurrent_stops_when_the_output_cannot_be_written() {
        let result = within_ten_seconds(|| {
            let input = text("type,client,tx,amount\ndeposit,1,1,5.0\n");
            run_concurrent(vec![input], partitioning(7, 2), FailsOnWrite, Vec::new())
        });

        assert!(matches!(result, Err(RunError::Output(_))));
    }

    #[test]
    fn run_concurrent_stops_when_buffered_warnings_cannot_be_flushed() {
        let result = within_ten_seconds(|| {
            let skipped = text("type,client,tx,amount\nbogus,1,1,5.0\n");
            let warnings = std::io::BufWriter::new(FailsOnWrite);
            run_concurrent(vec![skipped], partitioning(7, 2), Vec::new(), warnings)
        });

        assert!(matches!(result, Err(RunError::Output(_))));
    }

    struct EndlessDeposits {
        next_tx_id: u32,
        pending: Cursor<Vec<u8>>,
    }

    impl Read for EndlessDeposits {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pending.position() == self.pending.get_ref().len() as u64 {
                thread::sleep(Duration::from_millis(1));
                let row = format!("deposit,2,{},1.0\n", self.next_tx_id);
                self.pending = Cursor::new(row.into_bytes());
                self.next_tx_id = self.next_tx_id.wrapping_add(1);
            }
            self.pending.read(buf)
        }
    }

    #[test]
    fn run_concurrent_stops_every_stream_when_a_warning_cannot_be_written() {
        let result = within_ten_seconds(|| {
            let rejected = text("type,client,tx,amount\nwithdrawal,1,1,5.0\n");
            let endless: Input = Box::new(EndlessDeposits {
                next_tx_id: 0,
                pending: Cursor::new(HEADER.into()),
            });
            run_concurrent(
                vec![rejected, endless],
                partitioning(2, 2),
                Vec::new(),
                FailsOnWrite,
            )
        });

        assert!(matches!(result, Err(RunError::Output(_))));
    }

    struct PanicsOnRead;

    impl Read for PanicsOnRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("reader panicked")
        }
    }

    #[test]
    fn a_reader_panic_reaches_the_caller_before_any_output() {
        let (panic, output) = within_ten_seconds(|| {
            let mut output = Vec::new();
            let inputs: Vec<Input> = vec![Box::new(PanicsOnRead)];
            let run = || run_concurrent(inputs, partitioning(7, 2), &mut output, Vec::new());
            let panic = catch_unwind(AssertUnwindSafe(run))
                .err()
                .and_then(|payload| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|message| message.to_string())
                });
            (panic, output)
        });

        assert_eq!(panic.as_deref(), Some("reader panicked"));
        assert_eq!(output, b"");
    }

    #[test]
    fn a_reader_panic_wins_over_a_failed_warning_write() {
        let panic = within_ten_seconds(|| {
            let rejected = text("type,client,tx,amount\nwithdrawal,1,1,5.0\n");
            let inputs: Vec<Input> = vec![rejected, Box::new(PanicsOnRead)];
            let run = || run_concurrent(inputs, partitioning(7, 2), Vec::new(), FailsOnWrite);
            catch_unwind(AssertUnwindSafe(run))
                .err()
                .and_then(|payload| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|message| message.to_string())
                })
        });

        assert_eq!(panic.as_deref(), Some("reader panicked"));
    }

    struct FailsOnWriteAfterChannelsFill;

    impl Write for FailsOnWriteAfterChannelsFill {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            thread::sleep(Duration::from_millis(200));
            Err(std::io::Error::other("write failed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn run_concurrent_stops_without_deadlock_and_writes_no_accounts_when_a_warning_cannot_be_written()
     {
        let rejected_rows: String = (0..3 * engine::CHANNEL_CAPACITY as u32)
            .map(|tx_id| format!("withdrawal,1,{tx_id},1.0\n"))
            .collect();
        let input = text(&format!("{HEADER}{rejected_rows}"));

        let (result, output) = within_ten_seconds(move || {
            let mut output = Vec::new();
            let warnings = FailsOnWriteAfterChannelsFill;
            let result = run_concurrent(vec![input], partitioning(1, 1), &mut output, warnings);
            (result, output)
        });

        assert!(matches!(result, Err(RunError::Output(_))));
        assert_eq!(output, b"");
    }

    fn row() -> impl Strategy<Value = (u16, String)> {
        let kinds = select(vec![
            "deposit",
            "withdrawal",
            "dispute",
            "resolve",
            "chargeback",
        ]);
        (0..6_u16, 0..12_u32, kinds, 0..50_u32, 0..10_000_u32).prop_map(
            |(client_id, tx_id, kind, whole, fraction)| {
                let amount = match kind {
                    "deposit" | "withdrawal" => format!("{whole}.{fraction:04}"),
                    _ => String::new(),
                };
                (client_id, format!("{kind},{client_id},{tx_id},{amount}\n"))
            },
        )
    }

    proptest! {
        #[test]
        fn run_concurrent_writes_the_same_accounts_as_run(
            rows in vec(row(), 0..60),
            stream_of_client in vec(0..4_usize, 6),
            partition_count in select(vec![1_u16, 7, 256]),
            worker_count in select(vec![1_usize, 2, 3, 5]),
        ) {
            let mut one_file = HEADER.to_owned();
            let mut streams = vec![HEADER.to_owned(); 4];
            for (client_id, row) in &rows {
                one_file.push_str(row);
                streams[stream_of_client[usize::from(*client_id)]].push_str(row);
            }

            let sequential = run_on(one_file.as_bytes());
            let concurrent = run_concurrent_on(
                streams.iter().map(|stream| text(stream)).collect(),
                partitioning(partition_count, worker_count),
            );

            prop_assert!(concurrent.result.is_ok());
            prop_assert_eq!(sorted_lines(&concurrent.output), sorted_lines(&sequential.output));
            prop_assert_eq!(concurrent.warnings.lines().count(), sequential.warnings.lines().count());
        }
    }
}
