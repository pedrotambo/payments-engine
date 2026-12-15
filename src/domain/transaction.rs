//! The record kept for each accepted transaction.

use crate::domain::deposit::Deposit;

/// A withdrawal keeps nothing: it cannot be disputed (README rule 1), so only its ID matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transaction {
    Deposit(Deposit),
    Withdrawal,
}
