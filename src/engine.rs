//! Runs commands through TransactionProcessors on one thread, or over partitions owned by workers that share no state.

pub mod concurrent;
pub mod run_error;
pub mod sequential;
pub mod transaction_processor;
