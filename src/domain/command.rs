//! What a row asks the bank to do, already validated by whichever adapter read it.

use crate::domain::amount::Amount;
use crate::domain::id::{ClientId, TxId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub client_id: ClientId,
    pub tx_id: TxId,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Deposit(Amount),
    Withdrawal(Amount),
    Dispute,
    Resolve,
    Chargeback,
}
