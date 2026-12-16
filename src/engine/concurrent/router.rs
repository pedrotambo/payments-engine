//! The only path from readers to workers: one bounded channel per worker, carrying batches of jobs.

use std::mem;
use std::num::NonZeroUsize;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use crate::domain::command::Command;
use crate::engine::concurrent::partitioning::{PartitionId, Partitioning};
use crate::engine::concurrent::warning::Origin;

/// How many jobs a router gathers for one worker before sending them, so a send wakes the worker once per batch.
pub(super) const BATCH_SIZE: usize = 256;

/// How many batches a worker's job channel holds before a router waits: 1024 jobs.
pub(super) const JOB_CHANNEL_CAPACITY: usize = 1024 / BATCH_SIZE;

/// One command for a worker, with the partition whose TransactionProcessor processes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Job {
    pub(super) origin: Origin,
    pub(super) partition_id: PartitionId,
    pub(super) command: Command,
}

/// The jobs a router sends to one worker in one channel message.
pub(super) type Batch = Vec<Job>;

/// A worker's job channel is closed: the run failed or the worker panicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkerStopped;

/// Makes one bounded job channel per worker and returns the senders and receivers in worker order.
pub(super) fn job_channels(
    worker_count: NonZeroUsize,
) -> (Vec<SyncSender<Batch>>, Vec<Receiver<Batch>>) {
    (0..worker_count.get())
        .map(|_| sync_channel(JOB_CHANNEL_CAPACITY))
        .unzip()
}

/// Sends each command to the worker that owns its client's partition, in batches.
#[derive(Debug)]
pub(super) struct Router {
    partitioning: Partitioning,
    lanes: Vec<Lane>,
}

/// One worker's channel and the batch this router is filling for it.
#[derive(Debug)]
struct Lane {
    sender: SyncSender<Batch>,
    batch: Batch,
}

impl Lane {
    fn send_batch(&mut self) -> Result<(), WorkerStopped> {
        self.sender
            .send(mem::take(&mut self.batch))
            .map_err(|_| WorkerStopped)
    }
}

impl Router {
    /// Routes to the workers behind `senders`, given in worker order, starting with empty batches.
    pub(super) fn new(partitioning: Partitioning, senders: Vec<SyncSender<Batch>>) -> Self {
        let lanes = senders
            .into_iter()
            .map(|sender| Lane {
                sender,
                batch: Batch::new(),
            })
            .collect();
        Self {
            partitioning,
            lanes,
        }
    }

    /// Adds the command to its worker's batch and sends the batch once it holds BATCH_SIZE jobs.
    pub(super) fn route(&mut self, origin: Origin, command: Command) -> Result<(), WorkerStopped> {
        let partition_id = self.partitioning.partition_of(command.client_id);
        let worker = self.partitioning.worker_of(partition_id);
        let lane = self.lanes.get_mut(worker).ok_or(WorkerStopped)?;
        lane.batch.push(Job {
            origin,
            partition_id,
            command,
        });
        if lane.batch.len() < BATCH_SIZE {
            return Ok(());
        }
        lane.send_batch()
    }

    /// Sends every worker's unfinished batch; a stream calls it once it has no more rows.
    pub(super) fn flush(&mut self) -> Result<(), WorkerStopped> {
        for lane in &mut self.lanes {
            if !lane.batch.is_empty() {
                lane.send_batch()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU16, NonZeroUsize};

    use super::*;
    use crate::domain::command::Kind;
    use crate::domain::id::{ClientId, TxId};

    fn partitioning(partition_count: u16, worker_count: usize) -> Partitioning {
        Partitioning {
            partition_count: NonZeroU16::new(partition_count).unwrap(),
            worker_count: NonZeroUsize::new(worker_count).unwrap(),
        }
    }

    fn deposit(client_id: u16, tx_id: u32, value: &str) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Deposit(value.parse().unwrap()),
        }
    }

    fn new_router(partitioning: Partitioning) -> (Router, Vec<Receiver<Batch>>) {
        let (senders, receivers) = job_channels(partitioning.worker_count);
        (Router::new(partitioning, senders), receivers)
    }

    fn route_lines(router: &mut Router, lines: std::ops::Range<u64>, client_id: u16) {
        for line in lines {
            let origin = Origin { stream: 0, line };
            router.route(origin, deposit(client_id, 1, "1.0")).unwrap();
        }
    }

    fn batch_lines(receiver: &Receiver<Batch>) -> Vec<Vec<u64>> {
        receiver
            .try_iter()
            .map(|batch| batch.iter().map(|job| job.origin.line).collect())
            .collect()
    }

    #[test]
    fn the_router_sends_a_command_to_the_worker_that_owns_its_partition() {
        let (mut router, job_receivers) = new_router(partitioning(4, 2));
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
        let (mut router, job_receivers) = new_router(partitioning(1, 1));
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
        let (mut router, job_receivers) = new_router(partitioning(3, 3));

        route_lines(&mut router, 0..2, 1);
        route_lines(&mut router, 2..3, 2);
        router.flush().unwrap();

        assert_eq!(batch_lines(&job_receivers[0]), Vec::<Vec<u64>>::new());
        assert_eq!(batch_lines(&job_receivers[1]), vec![vec![0, 1]]);
        assert_eq!(batch_lines(&job_receivers[2]), vec![vec![2]]);
    }

    #[test]
    fn routers_to_the_same_workers_fill_their_own_batches() {
        let (senders, job_receivers) = job_channels(NonZeroUsize::MIN);
        let mut first = Router::new(partitioning(1, 1), senders.clone());
        let mut second = Router::new(partitioning(1, 1), senders);
        route_lines(&mut first, 0..1, 1);

        route_lines(&mut second, 1..2, 1);
        second.flush().unwrap();

        assert_eq!(batch_lines(&job_receivers[0]), vec![vec![1]]);
    }

    #[test]
    fn the_router_reports_a_stopped_worker_when_it_sends() {
        let (mut router, job_receivers) = new_router(partitioning(1, 1));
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
}
