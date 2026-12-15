//! A deposit the ledger accepted, and where it stands in its dispute lifecycle (README rule 5).

use crate::domain::amount::Amount;
use crate::domain::rejection::Rejection;
use crate::domain::transaction::ClientId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepositState {
    Undisputed,
    Disputed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deposit {
    client: ClientId,
    amount: Amount,
    state: DepositState,
}

impl Deposit {
    pub(crate) fn new(client: ClientId, amount: Amount) -> Self {
        Self {
            client,
            amount,
            state: DepositState::Undisputed,
        }
    }

    pub fn client(&self) -> ClientId {
        self.client
    }

    pub fn amount(&self) -> Amount {
        self.amount
    }

    pub(crate) fn dispute(self) -> Result<Self, Rejection> {
        match self.state {
            DepositState::Undisputed => Ok(Self {
                state: DepositState::Disputed,
                ..self
            }),
            DepositState::Disputed => Err(Rejection::AlreadyDisputed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deposit() -> Deposit {
        Deposit::new(ClientId(1), "2".parse().unwrap())
    }

    #[test]
    fn an_undisputed_deposit_becomes_disputed() {
        let disputed = Deposit {
            state: DepositState::Disputed,
            ..deposit()
        };
        assert_eq!(deposit().dispute(), Ok(disputed));
    }

    #[test]
    fn a_disputed_deposit_cannot_be_disputed_again() {
        let twice = deposit().dispute().and_then(Deposit::dispute);
        assert_eq!(twice, Err(Rejection::AlreadyDisputed));
    }
}
