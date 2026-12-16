//! Splits clients into fixed partitions, each owned by one worker, so workers share no state.

use std::collections::HashMap;
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::mpsc::{Receiver, SyncSender};

use crate::domain::bank::Bank;
use crate::domain::command::Command;
use crate::domain::id::ClientId;
use crate::domain::rejection::Rejection;

/// One of the fixed partitions; a partition holds one Bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartitionId(u16);

#[derive(Debug, Clone, Copy)]
pub struct Partitioning {
    pub partition_count: NonZeroU16,
    pub worker_count: NonZeroUsize,
}

impl Partitioning {
    pub fn partition_of(&self, client_id: ClientId) -> PartitionId {
        PartitionId(client_id.0 % self.partition_count)
    }

    /// Returns the index of the worker that owns the partition, below `worker_count`.
    pub fn worker_of(&self, partition_id: PartitionId) -> usize {
        usize::from(partition_id.0) % self.worker_count
    }
}

/// Where a command came from: its input stream and line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub stream: usize,
    pub line: u64,
}

/// One command for a worker, with the partition whose Bank processes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    pub origin: Origin,
    pub partition_id: PartitionId,
    pub command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    Rejected {
        origin: Origin,
        rejection: Rejection,
    },
}

/// Processes jobs into each partition's Bank until the job channel closes or the warning receiver is gone.
pub fn work(jobs: Receiver<Job>, warnings: SyncSender<Warning>) -> Vec<Bank> {
    let mut banks: HashMap<PartitionId, Bank> = HashMap::new();
    for job in jobs {
        let Err(rejection) = banks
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
    banks.into_values().collect()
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

    fn work_on(jobs: Vec<Job>, warnings: SyncSender<Warning>) -> Vec<Bank> {
        let (job_sender, job_receiver) = sync_channel(jobs.len());
        for job in jobs {
            job_sender.send(job).unwrap();
        }
        drop(job_sender);
        work(job_receiver, warnings)
    }

    fn work_through(jobs: Vec<Job>) -> (Vec<Bank>, Vec<Warning>) {
        let (warning_sender, warning_receiver) = sync_channel(jobs.len());
        let banks = work_on(jobs, warning_sender);
        (banks, warning_receiver.iter().collect())
    }

    fn accounts_per_bank(banks: &[Bank]) -> Vec<Vec<(u16, String)>> {
        let mut per_bank: Vec<Vec<_>> = banks
            .iter()
            .map(|bank| {
                let mut accounts: Vec<_> = bank
                    .accounts()
                    .map(|account| (account.client_id.0, account.available.to_string()))
                    .collect();
                accounts.sort();
                accounts
            })
            .collect();
        per_bank.sort();
        per_bank
    }

    #[test]
    fn no_jobs_make_no_banks() {
        let (banks, warnings) = work_through(vec![]);

        assert!(banks.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn clients_in_different_partitions_get_different_banks() {
        let (banks, _) = work_through(vec![
            job(1, 1, deposit(1, 1, "1.0")),
            job(2, 2, deposit(2, 2, "2.0")),
            job(3, 1, deposit(1, 3, "0.5")),
        ]);

        assert_eq!(
            accounts_per_bank(&banks),
            vec![vec![(1, "1.5000".into())], vec![(2, "2.0000".into())]]
        );
    }

    #[test]
    fn clients_in_the_same_partition_share_one_bank() {
        let (banks, _) = work_through(vec![
            job(1, 5, deposit(1, 1, "1.0")),
            job(2, 5, deposit(2, 2, "2.0")),
        ]);

        assert_eq!(
            accounts_per_bank(&banks),
            vec![vec![(1, "1.0000".into()), (2, "2.0000".into())]]
        );
    }

    #[test]
    fn a_rejected_command_warns_with_its_origin_and_changes_nothing() {
        let rejected = Job {
            origin: Origin { stream: 3, line: 7 },
            ..job(0, 1, withdrawal(1, 2, "5.0"))
        };

        let (banks, warnings) = work_through(vec![job(1, 1, deposit(1, 1, "1.0")), rejected]);

        assert_eq!(accounts_per_bank(&banks), vec![vec![(1, "1.0000".into())]]);
        assert_eq!(
            warnings,
            vec![Warning::Rejected {
                origin: Origin { stream: 3, line: 7 },
                rejection: Rejection::InsufficientFunds,
            }]
        );
    }

    #[test]
    fn a_worker_stops_when_no_one_receives_its_warnings() {
        let (warning_sender, warning_receiver) = sync_channel(1);
        drop(warning_receiver);

        let banks = work_on(
            vec![
                job(1, 1, deposit(1, 1, "1.0")),
                job(2, 1, withdrawal(1, 2, "5.0")),
                job(3, 2, deposit(2, 3, "2.0")),
            ],
            warning_sender,
        );

        assert_eq!(accounts_per_bank(&banks), vec![vec![(1, "1.0000".into())]]);
    }
}
