//! Runs on each input's thread: the only code that reads input in a concurrent run.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;

use crate::engine::concurrent::router::Router;
use crate::engine::concurrent::warning::{Origin, Warning};
use crate::io::input::{self, InputError, Row};

/// Routes one input's commands and warns about its bad rows; stops at an input error or once the run has failed.
pub(super) fn route_stream(
    stream: usize,
    input: impl Read,
    mut router: Router,
    warnings: SyncSender<Warning>,
    run_failed: &AtomicBool,
) {
    let routed = route_rows(stream, input, &mut router, &warnings, run_failed);
    let _ = router.flush();
    if let Err(error) = routed {
        let _ = warnings.send(Warning::Stopped { stream, error });
    }
}

fn route_rows(
    stream: usize,
    input: impl Read,
    router: &mut Router,
    warnings: &SyncSender<Warning>,
    run_failed: &AtomicBool,
) -> Result<(), InputError> {
    for row in input::read(input)? {
        if run_failed.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Row { line, command } = row?;
        let origin = Origin { stream, line };
        let delivered = match command {
            Ok(command) => router.route(origin, command).is_ok(),
            Err(error) => warnings.send(Warning::Skipped { origin, error }).is_ok(),
        };
        if !delivered {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU16, NonZeroUsize};
    use std::sync::mpsc::{Receiver, sync_channel};

    use super::*;
    use crate::domain::command::{Command, Kind};
    use crate::domain::id::{ClientId, TxId};
    use crate::engine::concurrent::WARNING_CHANNEL_CAPACITY;
    use crate::engine::concurrent::partitioning::{PartitionId, Partitioning};
    use crate::engine::concurrent::router::{BATCH_SIZE, Batch, Job, job_channels};

    fn partitioning(partition_count: u16, worker_count: usize) -> Partitioning {
        Partitioning {
            partition_count: NonZeroU16::new(partition_count).unwrap(),
            worker_count: NonZeroUsize::new(worker_count).unwrap(),
        }
    }

    fn one_worker_router() -> (Router, Vec<Receiver<Batch>>) {
        let (senders, receivers) = job_channels(NonZeroUsize::MIN);
        (Router::new(partitioning(1, 1), senders), receivers)
    }

    fn deposit(client_id: u16, tx_id: u32, value: &str) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Deposit(value.parse().unwrap()),
        }
    }

    fn withdrawal(client_id: u16, tx_id: u32, value: &str) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Withdrawal(value.parse().unwrap()),
        }
    }

    fn lines(warnings: Vec<Warning>) -> Vec<String> {
        warnings.iter().map(Warning::to_string).collect()
    }

    struct FailsOnRead;

    impl Read for FailsOnRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read failed"))
        }
    }

    fn read_into_one_worker(stream: usize, input: impl Read) -> (Vec<Job>, Vec<String>) {
        let (router, job_receivers) = one_worker_router();
        let (warning_sender, warning_receiver) = sync_channel(WARNING_CHANNEL_CAPACITY);
        route_stream(
            stream,
            input,
            router,
            warning_sender,
            &AtomicBool::new(false),
        );
        let jobs = job_receivers
            .iter()
            .flat_map(Receiver::try_iter)
            .flatten()
            .collect();
        (jobs, lines(warning_receiver.iter().collect()))
    }

    #[test]
    fn a_stream_routes_its_commands_and_warns_about_skipped_rows() {
        let input = "type,client,tx,amount\ndeposit,1,1,1.0\nbogus,1,2,1.0\nwithdrawal,1,3,0.5\n";

        let (jobs, warnings) = read_into_one_worker(2, input.as_bytes());

        assert_eq!(
            jobs,
            vec![
                Job {
                    origin: Origin { stream: 2, line: 2 },
                    partition_id: PartitionId(0),
                    command: deposit(1, 1, "1.0"),
                },
                Job {
                    origin: Origin { stream: 2, line: 4 },
                    partition_id: PartitionId(0),
                    command: withdrawal(1, 3, "0.5"),
                },
            ]
        );
        assert_eq!(
            warnings,
            ["stream 2, line 3: skipped: unknown transaction type \"bogus\""]
        );
    }

    #[test]
    fn a_stream_with_a_bad_header_stops_with_a_warning() {
        let input = "kind,client,tx,amount\ndeposit,1,1,1.0\n";

        let (jobs, warnings) = read_into_one_worker(2, input.as_bytes());

        assert_eq!(jobs, vec![]);
        assert_eq!(
            warnings,
            ["stream 2: stopped: header must be: type, client, tx, amount"]
        );
    }

    #[test]
    fn a_stream_that_fails_mid_file_stops_after_routing_the_rows_before() {
        let input = "type,client,tx,amount\ndeposit,1,1,1.0\n"
            .as_bytes()
            .chain(FailsOnRead);

        let (jobs, warnings) = read_into_one_worker(2, input);

        assert_eq!(jobs.len(), 1);
        assert_eq!(
            warnings,
            ["stream 2: stopped: cannot read input: read failed"]
        );
    }

    #[test]
    fn a_stream_stops_once_a_full_batch_finds_its_worker_stopped() {
        let (router, job_receivers) = one_worker_router();
        drop(job_receivers);
        let (warning_sender, warning_receiver) = sync_channel(WARNING_CHANNEL_CAPACITY);
        let one_batch: String = (0..BATCH_SIZE)
            .map(|tx_id| format!("deposit,1,{tx_id},1.0\n"))
            .collect();
        let input = format!("type,client,tx,amount\n{one_batch}bogus,1,2,1.0\n");

        route_stream(
            0,
            input.as_bytes(),
            router,
            warning_sender,
            &AtomicBool::new(false),
        );

        assert_eq!(
            lines(warning_receiver.iter().collect()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_stream_stops_once_no_one_receives_its_warnings() {
        let (router, job_receivers) = one_worker_router();
        let (warning_sender, warning_receiver) = sync_channel(WARNING_CHANNEL_CAPACITY);
        drop(warning_receiver);
        let input = "type,client,tx,amount\nbogus,1,1,1.0\ndeposit,1,2,1.0\n";

        route_stream(
            0,
            input.as_bytes(),
            router,
            warning_sender,
            &AtomicBool::new(false),
        );

        assert_eq!(job_receivers[0].try_iter().count(), 0);
    }
}
