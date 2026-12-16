//! Wires readers, router and workers together, and joins every thread before writing anything.

use std::io::{Read, Write};
use std::panic::resume_unwind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::{self, ScopedJoinHandle};

use crate::engine::partitioning::Partitioning;
use crate::engine::router::{self, Router};
use crate::engine::run_error::RunError;
use crate::engine::transaction_processor::TransactionProcessor;
use crate::engine::warning::Warning;
use crate::engine::{reader, worker};
use crate::io;

/// How many warnings the warning channel holds before a sender waits.
pub const WARNING_CHANNEL_CAPACITY: usize = 1024;

/// Like run, but reads each input on its own thread and processes each partition on its worker; a failing input only warns.
pub fn run_concurrent<R: Read + Send>(
    inputs: Vec<R>,
    partitioning: Partitioning,
    output: impl Write,
    mut warnings: impl Write,
) -> Result<(), RunError> {
    let run_failed = AtomicBool::new(false);
    thread::scope(|scope| {
        let (warning_sender, warning_receiver) = sync_channel(WARNING_CHANNEL_CAPACITY);
        let (job_senders, job_receivers) = router::job_channels(partitioning.worker_count);
        let workers: Vec<_> = job_receivers
            .into_iter()
            .map(|jobs| {
                let warnings = warning_sender.clone();
                scope.spawn(move || worker::process_jobs(jobs, warnings))
            })
            .collect();
        let readers: Vec<_> = inputs
            .into_iter()
            .enumerate()
            .map(|(stream, input)| {
                let router = Router::new(partitioning, job_senders.clone());
                let warnings = warning_sender.clone();
                let run_failed = &run_failed;
                scope.spawn(move || {
                    reader::route_stream(stream, input, router, warnings, run_failed)
                })
            })
            .collect();
        drop((job_senders, warning_sender));
        let written = write_warnings(warning_receiver, &mut warnings);
        if written.is_err() {
            run_failed.store(true, Ordering::Relaxed);
        }
        readers.into_iter().for_each(join);
        let processors: Vec<_> = workers.into_iter().flat_map(join).collect();
        written?;
        io::output::write(
            processors.iter().flat_map(TransactionProcessor::accounts),
            output,
        )?;
        warnings.flush()?;
        Ok(())
    })
}

/// Writes warnings until every sender is gone or a write fails; returning drops the receiver, so later sends fail.
fn write_warnings(receiver: Receiver<Warning>, warnings: &mut impl Write) -> std::io::Result<()> {
    receiver
        .iter()
        .try_for_each(|warning| writeln!(warnings, "{warning}"))
}

/// Waits for the thread and re-raises its panic, so a panic beats any error the run returns.
fn join<T>(handle: ScopedJoinHandle<'_, T>) -> T {
    handle.join().unwrap_or_else(|panic| resume_unwind(panic))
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
    use crate::engine::sequential::run;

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
        let rejected_rows: String = (0..3 * WARNING_CHANNEL_CAPACITY as u32)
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
