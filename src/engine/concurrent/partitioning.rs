//! Maps each client to a fixed partition and each partition to the worker that owns it.

use std::num::{NonZeroU16, NonZeroUsize};

use crate::domain::id::ClientId;

/// One of the fixed partitions; a partition holds one TransactionProcessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct PartitionId(pub(super) u16);

#[derive(Debug, Clone, Copy)]
pub struct Partitioning {
    pub partition_count: NonZeroU16,
    pub worker_count: NonZeroUsize,
}

impl Partitioning {
    pub(super) fn partition_of(&self, client_id: ClientId) -> PartitionId {
        PartitionId(client_id.0 % self.partition_count)
    }

    /// Returns the index of the worker that owns the partition, below `worker_count`.
    pub(super) fn worker_of(&self, partition_id: PartitionId) -> usize {
        usize::from(partition_id.0) % self.worker_count
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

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
}
