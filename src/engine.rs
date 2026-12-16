//! Splits clients into fixed partitions, each owned by one worker, so workers share no state.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::mem;
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use crate::domain::command::Command;
use crate::domain::id::ClientId;
use crate::domain::rejection::Rejection;
use crate::domain::transaction_processor::TransactionProcessor;
use crate::io::input::{self, InputError, Row, RowError};

/// How many warnings, or jobs counted across batches, a channel holds before its sender waits.
pub const CHANNEL_CAPACITY: usize = 1024;

/// How many jobs a router gathers for one worker before sending them, so a send wakes the worker once per batch.
pub const BATCH_SIZE: usize = 256;

/// One of the fixed partitions; a partition holds one TransactionProcessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartitionId(u16);

#[derive(Debug, Clone, Copy)]
pub struct Partitioning {
    pub partition_count: NonZeroU16,
    pub worker_count: NonZeroUsize,
}

impl Partitioning {
    pub(crate) fn partition_of(&self, client_id: ClientId) -> PartitionId {
        PartitionId(client_id.0 % self.partition_count)
    }

    /// Returns the index of the worker that owns the partition, below `worker_count`.
    pub(crate) fn worker_of(&self, partition_id: PartitionId) -> usize {
        usize::from(partition_id.0) % self.worker_count
    }
}

/// Where a command came from: its input stream and line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub stream: usize,
    pub line: u64,
}

/// One command for a worker, with the partition whose TransactionProcessor processes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    pub origin: Origin,
    pub partition_id: PartitionId,
    pub command: Command,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "stream {}, line {}", self.stream, self.line)
    }
}

#[derive(Debug)]
pub enum Warning {
    Skipped {
        origin: Origin,
        error: RowError,
    },
    Rejected {
        origin: Origin,
        rejection: Rejection,
    },
    Stopped {
        stream: usize,
        error: InputError,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Skipped { origin, error } => write!(f, "{origin}: skipped: {error}"),
            Self::Rejected { origin, rejection } => write!(f, "{origin}: rejected: {rejection}"),
            Self::Stopped { stream, error } => write!(f, "stream {stream}: stopped: {error}"),
        }
    }
}

/// A worker's job channel is closed: the run failed or the worker panicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerStopped;

/// Sends each command to the worker that owns its client's partition, in batches.
#[derive(Debug)]
pub struct Router {
    partitioning: Partitioning,
    senders: Vec<SyncSender<Vec<Job>>>,
    batches: Vec<Vec<Job>>,
}

impl Router {
    /// Makes one bounded job channel per worker and returns the receivers in worker order.
    pub fn new(partitioning: Partitioning) -> (Self, Vec<Receiver<Vec<Job>>>) {
        let (senders, receivers) = (0..partitioning.worker_count.get())
            .map(|_| sync_channel(CHANNEL_CAPACITY / BATCH_SIZE))
            .unzip();
        (Self::with_senders(partitioning, senders), receivers)
    }

    /// Another router to the same workers, with its own empty batches.
    pub fn for_another_stream(&self) -> Self {
        Self::with_senders(self.partitioning, self.senders.clone())
    }

    fn with_senders(partitioning: Partitioning, senders: Vec<SyncSender<Vec<Job>>>) -> Self {
        Self {
            partitioning,
            batches: vec![Vec::new(); senders.len()],
            senders,
        }
    }

    /// Adds the command to its worker's batch and sends the batch once it holds BATCH_SIZE jobs.
    pub fn route(&mut self, origin: Origin, command: Command) -> Result<(), WorkerStopped> {
        let partition_id = self.partitioning.partition_of(command.client_id);
        let worker = self.partitioning.worker_of(partition_id);
        let (Some(sender), Some(batch)) = (self.senders.get(worker), self.batches.get_mut(worker))
        else {
            return Err(WorkerStopped);
        };
        batch.push(Job {
            origin,
            partition_id,
            command,
        });
        if batch.len() < BATCH_SIZE {
            return Ok(());
        }
        sender.send(mem::take(batch)).map_err(|_| WorkerStopped)
    }

    /// Sends every worker's unfinished batch; a stream calls it once it has no more rows.
    pub fn flush(&mut self) -> Result<(), WorkerStopped> {
        for (sender, batch) in self.senders.iter().zip(&mut self.batches) {
            if !batch.is_empty() {
                sender.send(mem::take(batch)).map_err(|_| WorkerStopped)?;
            }
        }
        Ok(())
    }
}

/// Routes one input's commands and warns about its bad rows; stops at an input error or once the run has failed.
pub fn read_stream(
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

/// Processes jobs into each partition's TransactionProcessor until the job channel closes or the warning receiver is gone.
pub fn work(
    batches: Receiver<Vec<Job>>,
    warnings: SyncSender<Warning>,
) -> Vec<TransactionProcessor> {
    let mut processors: HashMap<PartitionId, TransactionProcessor> = HashMap::new();
    for job in batches.into_iter().flatten() {
        let Err(rejection) = processors
            .entry(job.partition_id)
            .or_default()
            .process(job.command)
        else {
            continue;
        };
        let warning = Warning::Rejected {
            origin: job.origin,
            rejection,
        };
        if warnings.send(warning).is_err() {
            break;
        }
    }
    processors.into_values().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::mpsc::sync_channel;

    use super::*;
    use crate::domain::command::Kind;
    use crate::domain::id::TxId;

    fn partitioning(partition_count: u16, worker_count: usize) -> Partitioning {
        Partitioning {
            partition_count: NonZeroU16::new(partition_count).unwrap(),
            worker_count: NonZeroUsize::new(worker_count).unwrap(),
        }
    }

    fn every_client_id() -> impl Iterator<Item = ClientId> {
        (0..=u16::MAX).map(ClientId)
    }

    fn partitions_owned_per_worker(partitioning: Partitioning) -> Vec<usize> {
        (0..partitioning.worker_count.get())
            .map(|worker| {
                (0..partitioning.partition_count.get())
                    .map(PartitionId)
                    .filter(|&partition_id| partitioning.worker_of(partition_id) == worker)
                    .count()
            })
            .collect()
    }

    #[test]
    fn clients_spread_over_every_partition_and_wrap_around() {
        let partitioning = partitioning(7, 3);

        let first_seven: HashSet<_> = (0..7)
            .map(ClientId)
            .map(|client_id| partitioning.partition_of(client_id))
            .collect();
        assert_eq!(first_seven, (0..7).map(PartitionId).collect());
        assert_eq!(partitioning.partition_of(ClientId(9)), PartitionId(2));
        assert!(every_client_id().all(|client_id| partitioning.partition_of(client_id).0 < 7));
    }

    #[test]
    fn every_partition_has_a_worker_below_the_worker_count() {
        let partitioning = partitioning(256, 5);

        assert!(
            (0..256)
                .map(PartitionId)
                .all(|partition_id| partitioning.worker_of(partition_id) < 5)
        );
    }

    #[test]
    fn workers_own_an_even_share_of_the_partitions() {
        assert_eq!(
            partitions_owned_per_worker(partitioning(256, 8)),
            vec![32; 8]
        );
        assert_eq!(
            partitions_owned_per_worker(partitioning(256, 5)),
            vec![52, 51, 51, 51, 51]
        );
    }

    #[test]
    fn with_fewer_partitions_than_workers_the_extra_workers_own_nothing() {
        let partitioning = partitioning(3, 5);

        assert_eq!(
            partitions_owned_per_worker(partitioning),
            vec![1, 1, 1, 0, 0]
        );
        assert!(
            every_client_id()
                .all(|client_id| partitioning.worker_of(partitioning.partition_of(client_id)) < 3)
        );
    }

    #[test]
    fn one_partition_sends_every_client_to_worker_zero() {
        let partitioning = partitioning(1, 4);

        assert!(
            every_client_id()
                .all(|client_id| partitioning.partition_of(client_id) == PartitionId(0))
        );
        assert_eq!(partitioning.worker_of(PartitionId(0)), 0);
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

    fn job(line: u64, partition_id: u16, command: Command) -> Job {
        Job {
            origin: Origin { stream: 0, line },
            partition_id: PartitionId(partition_id),
            command,
        }
    }

    fn work_on(jobs: Vec<Job>, warnings: SyncSender<Warning>) -> Vec<TransactionProcessor> {
        let (batch_sender, batch_receiver) = sync_channel(jobs.len());
        for batch in jobs.chunks(2) {
            batch_sender.send(batch.to_vec()).unwrap();
        }
        drop(batch_sender);
        work(batch_receiver, warnings)
    }

    fn work_through(jobs: Vec<Job>) -> (Vec<TransactionProcessor>, Vec<Warning>) {
        let (warning_sender, warning_receiver) = sync_channel(jobs.len());
        let processors = work_on(jobs, warning_sender);
        (processors, warning_receiver.iter().collect())
    }

    fn lines(warnings: Vec<Warning>) -> Vec<String> {
        warnings.iter().map(Warning::to_string).collect()
    }

    fn accounts_per_processor(processors: &[TransactionProcessor]) -> Vec<Vec<(u16, String)>> {
        let mut per_processor: Vec<Vec<_>> = processors
            .iter()
            .map(|processor| {
                let mut accounts: Vec<_> = processor
                    .accounts()
                    .map(|account| (account.client_id.0, account.available.to_string()))
                    .collect();
                accounts.sort();
                accounts
            })
            .collect();
        per_processor.sort();
        per_processor
    }

    #[test]
    fn no_jobs_make_no_processors() {
        let (processors, warnings) = work_through(vec![]);

        assert!(processors.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn clients_in_different_partitions_get_different_processors() {
        let (processors, _) = work_through(vec![
            job(1, 1, deposit(1, 1, "1.0")),
            job(2, 2, deposit(2, 2, "2.0")),
            job(3, 1, deposit(1, 3, "0.5")),
        ]);

        assert_eq!(
            accounts_per_processor(&processors),
            vec![vec![(1, "1.5000".into())], vec![(2, "2.0000".into())]]
        );
    }

    #[test]
    fn clients_in_the_same_partition_share_one_processor() {
        let (processors, _) = work_through(vec![
            job(1, 5, deposit(1, 1, "1.0")),
            job(2, 5, deposit(2, 2, "2.0")),
        ]);

        assert_eq!(
            accounts_per_processor(&processors),
            vec![vec![(1, "1.0000".into()), (2, "2.0000".into())]]
        );
    }

    #[test]
    fn a_rejected_command_warns_with_its_origin_and_changes_nothing() {
        let rejected = Job {
            origin: Origin { stream: 3, line: 7 },
            ..job(0, 1, withdrawal(1, 2, "5.0"))
        };

        let (processors, warnings) = work_through(vec![job(1, 1, deposit(1, 1, "1.0")), rejected]);

        assert_eq!(
            accounts_per_processor(&processors),
            vec![vec![(1, "1.0000".into())]]
        );
        assert_eq!(
            lines(warnings),
            ["stream 3, line 7: rejected: insufficient available funds"]
        );
    }

    #[test]
    fn a_worker_stops_when_no_one_receives_its_warnings() {
        let (warning_sender, warning_receiver) = sync_channel(1);
        drop(warning_receiver);

        let processors = work_on(
            vec![
                job(1, 1, deposit(1, 1, "1.0")),
                job(2, 1, withdrawal(1, 2, "5.0")),
                job(3, 2, deposit(2, 3, "2.0")),
            ],
            warning_sender,
        );

        assert_eq!(
            accounts_per_processor(&processors),
            vec![vec![(1, "1.0000".into())]]
        );
    }

    struct FailsOnRead;

    impl Read for FailsOnRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read failed"))
        }
    }

    fn read_into_one_worker(stream: usize, input: impl Read) -> (Vec<Job>, Vec<String>) {
        let (router, job_receivers) = Router::new(partitioning(1, 1));
        let (warning_sender, warning_receiver) = sync_channel(CHANNEL_CAPACITY);
        read_stream(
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

    fn route_lines(router: &mut Router, lines: std::ops::Range<u64>, client_id: u16) {
        for line in lines {
            let origin = Origin { stream: 0, line };
            router.route(origin, deposit(client_id, 1, "1.0")).unwrap();
        }
    }

    fn batch_lines(receiver: &Receiver<Vec<Job>>) -> Vec<Vec<u64>> {
        receiver
            .try_iter()
            .map(|batch| batch.iter().map(|job| job.origin.line).collect())
            .collect()
    }

    #[test]
    fn the_router_sends_a_command_to_the_worker_that_owns_its_partition() {
        let (mut router, job_receivers) = Router::new(partitioning(4, 2));
        let origin = Origin { stream: 1, line: 2 };

        router.route(origin, deposit(5, 1, "1.0")).unwrap();
        router.flush().unwrap();

        assert_eq!(job_receivers[0].try_iter().count(), 0);
        assert_eq!(
            job_receivers[1].try_iter().collect::<Vec<_>>(),
            vec![vec![Job {
                origin,
                partition_id: PartitionId(1),
                command: deposit(5, 1, "1.0"),
            }]]
        );
    }

    #[test]
    fn the_router_holds_a_workers_jobs_until_its_batch_is_full() {
        let (mut router, job_receivers) = Router::new(partitioning(1, 1));
        let batch_size = BATCH_SIZE as u64;

        route_lines(&mut router, 0..batch_size - 1, 1);
        assert_eq!(batch_lines(&job_receivers[0]), Vec::<Vec<u64>>::new());

        route_lines(&mut router, batch_size - 1..batch_size + 1, 1);
        assert_eq!(
            batch_lines(&job_receivers[0]),
            vec![(0..batch_size).collect::<Vec<_>>()]
        );
    }

    #[test]
    fn flushing_sends_each_workers_unfinished_batch_and_nothing_to_idle_workers() {
        let (mut router, job_receivers) = Router::new(partitioning(3, 3));

        route_lines(&mut router, 0..2, 1);
        route_lines(&mut router, 2..3, 2);
        router.flush().unwrap();

        assert_eq!(batch_lines(&job_receivers[0]), Vec::<Vec<u64>>::new());
        assert_eq!(batch_lines(&job_receivers[1]), vec![vec![0, 1]]);
        assert_eq!(batch_lines(&job_receivers[2]), vec![vec![2]]);
    }

    #[test]
    fn a_router_for_another_stream_starts_with_empty_batches() {
        let (mut router, job_receivers) = Router::new(partitioning(1, 1));
        route_lines(&mut router, 0..1, 1);

        let mut other = router.for_another_stream();
        route_lines(&mut other, 1..2, 1);
        other.flush().unwrap();

        assert_eq!(batch_lines(&job_receivers[0]), vec![vec![1]]);
    }

    #[test]
    fn the_router_reports_a_stopped_worker_when_it_sends() {
        let (mut router, job_receivers) = Router::new(partitioning(1, 1));
        drop(job_receivers);
        let mut routed = Vec::new();

        for line in 0..BATCH_SIZE as u64 {
            routed.push(router.route(Origin { stream: 0, line }, deposit(1, 1, "1.0")));
        }

        assert!(routed[..BATCH_SIZE - 1].iter().all(Result::is_ok));
        assert_eq!(routed[BATCH_SIZE - 1], Err(WorkerStopped));
        router
            .route(Origin { stream: 0, line: 0 }, deposit(1, 1, "1.0"))
            .unwrap();
        assert_eq!(router.flush(), Err(WorkerStopped));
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
        let (router, job_receivers) = Router::new(partitioning(1, 1));
        drop(job_receivers);
        let (warning_sender, warning_receiver) = sync_channel(CHANNEL_CAPACITY);
        let one_batch: String = (0..BATCH_SIZE)
            .map(|tx_id| format!("deposit,1,{tx_id},1.0\n"))
            .collect();
        let input = format!("type,client,tx,amount\n{one_batch}bogus,1,2,1.0\n");

        read_stream(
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
        let (router, job_receivers) = Router::new(partitioning(1, 1));
        let (warning_sender, warning_receiver) = sync_channel(CHANNEL_CAPACITY);
        drop(warning_receiver);
        let input = "type,client,tx,amount\nbogus,1,1,1.0\ndeposit,1,2,1.0\n";

        read_stream(
            0,
            input.as_bytes(),
            router,
            warning_sender,
            &AtomicBool::new(false),
        );

        assert_eq!(job_receivers[0].try_iter().count(), 0);
    }
}
