//! IDs and the record kept for each accepted transaction; every ID value is valid, so ID fields are public.

use crate::domain::deposit::Deposit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxId(pub u32);

/// A withdrawal keeps nothing: it cannot be disputed (README rule 1), so only its ID matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transaction {
    Deposit(Deposit),
    Withdrawal,
}
