//! A deposit the bank accepted, and where it stands in its dispute lifecycle (README rule 5).

use crate::domain::amount::Amount;
use crate::domain::rejection::Rejection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepositState {
    Undisputed,
    Disputed,
    Resolved,
    ChargedBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deposit {
    amount: Amount,
    state: DepositState,
}

impl Deposit {
    pub(super) fn new(amount: Amount) -> Self {
        Self {
            amount,
            state: DepositState::Undisputed,
        }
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

    pub(super) fn resolve(self) -> Result<Self, Rejection> {
        self.close(DepositState::Resolved)
    }

    pub(super) fn chargeback(self) -> Result<Self, Rejection> {
        self.close(DepositState::ChargedBack)
    }

    /// Resolved and ChargedBack are reached only from Disputed (README rule 5).
    fn close(self, state: DepositState) -> Result<Self, Rejection> {
        match self.state {
            DepositState::Disputed => Ok(Self { state, ..self }),
            DepositState::Undisputed | DepositState::Resolved | DepositState::ChargedBack => {
                Err(Rejection::NotDisputed)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deposit() -> Deposit {
        Deposit::new("2".parse().unwrap())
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
        assert_eq!(deposit().dispute().and_then(Deposit::resolve), Ok(resolved));
    }

    #[test]
    fn an_undisputed_deposit_cannot_be_resolved() {
        assert_eq!(deposit().resolve(), Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_resolved_again() {
        let twice = deposit()
            .dispute()
            .and_then(Deposit::resolve)
            .and_then(Deposit::resolve);
        assert_eq!(twice, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_disputed_again() {
        let again = deposit()
            .dispute()
            .and_then(Deposit::resolve)
            .and_then(Deposit::dispute);
        assert_eq!(again, Err(Rejection::AlreadyDisputed));
    }

    #[test]
    fn a_disputed_deposit_becomes_charged_back() {
        let charged_back = Deposit {
            state: DepositState::ChargedBack,
            ..deposit()
        };
        let after = deposit().dispute().and_then(Deposit::chargeback);
        assert_eq!(after, Ok(charged_back));
    }

    #[test]
    fn an_undisputed_deposit_cannot_be_charged_back() {
        assert_eq!(deposit().chargeback(), Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_resolved_deposit_cannot_be_charged_back() {
        let after = deposit()
            .dispute()
            .and_then(Deposit::resolve)
            .and_then(Deposit::chargeback);
        assert_eq!(after, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_charged_back_again() {
        let twice = deposit()
            .dispute()
            .and_then(Deposit::chargeback)
            .and_then(Deposit::chargeback);
        assert_eq!(twice, Err(Rejection::NotDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_disputed_again() {
        let again = deposit()
            .dispute()
            .and_then(Deposit::chargeback)
            .and_then(Deposit::dispute);
        assert_eq!(again, Err(Rejection::AlreadyDisputed));
    }

    #[test]
    fn a_charged_back_deposit_cannot_be_resolved() {
        let after = deposit()
            .dispute()
            .and_then(Deposit::chargeback)
            .and_then(Deposit::resolve);
        assert_eq!(after, Err(Rejection::NotDisputed));
    }
}
