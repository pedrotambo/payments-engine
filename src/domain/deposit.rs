//! A deposit the ledger accepted, and where it stands in its dispute lifecycle (README rule 5).

use crate::domain::amount::Amount;
use crate::domain::id::ClientId;
use crate::domain::rejection::Rejection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepositState {
    Undisputed,
    Disputed,
    Resolved,
    ChargedBack,
}

/// How a dispute closes (README rule 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settlement {
    Resolve,
    Chargeback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deposit {
    client_id: ClientId,
    amount: Amount,
    state: DepositState,
}

impl Deposit {
    pub(super) fn new(client_id: ClientId, amount: Amount) -> Self {
        Self {
            client_id,
            amount,
            state: DepositState::Undisputed,
        }
    }

    pub fn client_id(&self) -> ClientId {
        self.client_id
    }

    pub fn amount(&self) -> Amount {
        self.amount
    }

    pub(super) fn dispute(self) -> Result<Self, Rejection> {
        match self.state {
            DepositState::Undisputed => Ok(Self {
                state: DepositState::Disputed,
                ..self
            }),
            DepositState::Disputed | DepositState::Resolved | DepositState::ChargedBack => {
                Err(Rejection::AlreadyDisputed)
            }
        }
    }

    pub(super) fn settle(self, settlement: Settlement) -> Result<Self, Rejection> {
        let state = match self.state {
            DepositState::Disputed => match settlement {
                Settlement::Resolve => DepositState::Resolved,
                Settlement::Chargeback => DepositState::ChargedBack,
            },
            DepositState::Undisputed | DepositState::Resolved | DepositState::ChargedBack => {
                return Err(Rejection::NotDisputed);
            }
        };
        Ok(Self { state, ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Settlement::{Chargeback, Resolve};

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

    #[test]
    fn a_disputed_deposit_becomes_resolved() {
        let resolved = Deposit {
            state: DepositState::Resolved,
            ..deposit()
        };
        assert_eq!(
            deposit().dispute().and_then(|d| d.settle(Resolve)),
            Ok(resolved)
        );
    }

    #[test]
    fn an_undisputed_deposit_cannot_be_resolved() {
        assert_eq!(deposit().settle(Resolve), Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_resolved_again() {
        let twice = deposit()
            .dispute()
            .and_then(|d| d.settle(Resolve))
            .and_then(|d| d.settle(Resolve));
        assert_eq!(twice, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_disputed_again() {
        let again = deposit()
            .dispute()
            .and_then(|d| d.settle(Resolve))
            .and_then(Deposit::dispute);
        assert_eq!(again, Err(Rejection::AlreadyDisputed));
    }

    #[test]
    fn a_disputed_deposit_becomes_charged_back() {
        let charged_back = Deposit {
            state: DepositState::ChargedBack,
            ..deposit()
        };
        let after = deposit().dispute().and_then(|d| d.settle(Chargeback));
        assert_eq!(after, Ok(charged_back));
    }

    #[test]
    fn an_undisputed_deposit_cannot_be_charged_back() {
        assert_eq!(deposit().settle(Chargeback), Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_charged_back() {
        let after = deposit()
            .dispute()
            .and_then(|d| d.settle(Resolve))
            .and_then(|d| d.settle(Chargeback));
        assert_eq!(after, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_charged_back_again() {
        let twice = deposit()
            .dispute()
            .and_then(|d| d.settle(Chargeback))
            .and_then(|d| d.settle(Chargeback));
        assert_eq!(twice, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_disputed_again() {
        let again = deposit()
            .dispute()
            .and_then(|d| d.settle(Chargeback))
            .and_then(Deposit::dispute);
        assert_eq!(again, Err(Rejection::AlreadyDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_resolved() {
        let after = deposit()
            .dispute()
            .and_then(|d| d.settle(Chargeback))
            .and_then(|d| d.settle(Resolve));
        assert_eq!(after, Err(Rejection::NotDisputed));
    }
}
