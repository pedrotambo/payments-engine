//! Runs commands through TransactionProcessors on one thread, or over partitions owned by workers that share no state.

pub mod concurrent;
pub mod partitioning;
pub mod reader;
pub mod router;
pub mod run_error;
pub mod sequential;
pub mod warning;
pub mod worker;

/// How many warnings, or jobs counted across batches, a channel holds before its sender waits.
pub const CHANNEL_CAPACITY: usize = 1024;
