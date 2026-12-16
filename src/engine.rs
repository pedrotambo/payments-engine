//! Splits clients into fixed partitions, each owned by one worker, so workers share no state.

pub mod partitioning;
pub mod reader;
pub mod router;
pub mod warning;
pub mod worker;

/// How many warnings, or jobs counted across batches, a channel holds before its sender waits.
pub const CHANNEL_CAPACITY: usize = 1024;
