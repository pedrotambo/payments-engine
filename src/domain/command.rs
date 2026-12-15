//! What a row asks the ledger to do, already validated by whichever adapter read it.

use crate::domain::amount::Amount;
use crate::domain::deposit::Settlement;
use crate::domain::id::{ClientId, TxId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub client: ClientId,
    pub tx: TxId,
    pub action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Deposit(Amount),
    Withdrawal(Amount),
    Dispute,
    Settle(Settlement),
}
