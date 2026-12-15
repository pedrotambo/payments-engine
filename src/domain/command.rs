//! What a row asks the engine to do, already validated by whichever adapter read it.

use crate::domain::amount::Amount;
use crate::domain::transaction::{ClientId, TxId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Deposit {
        client: ClientId,
        tx: TxId,
        amount: Amount,
    },
    Withdrawal {
        client: ClientId,
        tx: TxId,
        amount: Amount,
    },
}
