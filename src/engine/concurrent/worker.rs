//! Runs on each worker's thread: the only code that touches its partitions' TransactionProcessors.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, SyncSender};

use crate::engine::concurrent::partitioning::PartitionId;
use crate::engine::concurrent::router::Batch;
use crate::engine::concurrent::warning::Warning;
use crate::engine::transaction_processor::TransactionProcessor;

/// Processes jobs into each partition's TransactionProcessor until the job channel closes or the warning receiver is gone.
pub(super) fn process_jobs(
    batches: Receiver<Batch>,
    warnings: SyncSender<Warning>,
) -> Vec<TransactionProcessor> {
    let mut processors: HashMap<PartitionId, TransactionProcessor> = HashMap::new();
    for job in batches.into_iter().flatten() {
        let processed = processors
            .entry(job.partition_id)
            .or_default()
            .process(job.command);
        if let Err(rejection) = processed {
            let warning = Warning::Rejected {
                origin: job.origin,
                rejection,
            };
            if warnings.send(warning).is_err() {
                break;
            }
        }
    }
    processors.into_values().collect()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::sync_channel;

    use super::*;
    use crate::domain::command::{Command, Kind};
    use crate::domain::id::{ClientId, TxId};
    use crate::engine::concurrent::router::Job;
    use crate::engine::concurrent::warning::Origin;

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

    fn process_on(jobs: Vec<Job>, warnings: SyncSender<Warning>) -> Vec<TransactionProcessor> {
        let (batch_sender, batch_receiver) = sync_channel(jobs.len());
        for batch in jobs.chunks(2) {
            batch_sender.send(batch.to_vec()).unwrap();
        }
        drop(batch_sender);
        process_jobs(batch_receiver, warnings)
    }

    fn process_through(jobs: Vec<Job>) -> (Vec<TransactionProcessor>, Vec<Warning>) {
        let (warning_sender, warning_receiver) = sync_channel(jobs.len());
        let processors = process_on(jobs, warning_sender);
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
        let (processors, warnings) = process_through(vec![]);

        assert!(processors.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn clients_in_different_partitions_get_different_processors() {
        let (processors, _) = process_through(vec![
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
        let (processors, _) = process_through(vec![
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

        let (processors, warnings) =
            process_through(vec![job(1, 1, deposit(1, 1, "1.0")), rejected]);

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

        let processors = process_on(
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
}
