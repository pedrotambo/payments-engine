//! One client's balances and the deposit changes that move them; every change keeps total equal to available plus held.

use crate::domain::amount::Amount;
use crate::domain::balance::Balance;
use crate::domain::deposit::{Deposit, Settlement};
use crate::domain::id::ClientId;
use crate::domain::rejection::Rejection;

/// A deposit's new state and the account it leaves, so both are stored or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Transition {
    pub(super) account: Account,
    pub(super) deposit: Deposit,
}

/// What code outside the domain sees of an account: a copy, so changing it changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountState {
    pub client_id: ClientId,
    pub available: Balance,
    pub held: Balance,
    pub total: Balance,
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Account {
    client_id: ClientId,
    available: Balance,
    held: Balance,
    total: Balance,
    locked: bool,
}

impl Account {
    pub(super) fn new(client_id: ClientId) -> Self {
        Self {
            client_id,
            available: Balance::ZERO,
            held: Balance::ZERO,
            total: Balance::ZERO,
            locked: false,
        }
    }

    pub(super) fn state(&self) -> AccountState {
        AccountState {
            client_id: self.client_id,
            available: self.available,
            held: self.held,
            total: self.total,
            locked: self.locked,
        }
    }

    pub(super) fn deposit(self, amount: Amount) -> Result<Transition, Rejection> {
        self.ensure_unlocked()?;
        Ok(Transition {
            account: Self {
                available: credit(self.available, amount)?,
                total: credit(self.total, amount)?,
                ..self
            },
            deposit: Deposit::new(amount),
        })
    }

    pub(super) fn withdraw(self, amount: Amount) -> Result<Self, Rejection> {
        self.ensure_unlocked()?;
        // An overflow here means an even deeper debt, which is also insufficient funds.
        let available = self
            .available
            .checked_sub(amount)
            .filter(|available| *available >= Balance::ZERO)
            .ok_or(Rejection::InsufficientFunds)?;
        Ok(Self {
            available,
            total: debit(self.total, amount)?,
            ..self
        })
    }

    /// Funds are held even if available goes negative or the account is locked (README rules 2 and 6).
    pub(super) fn dispute(self, deposit: Deposit) -> Result<Transition, Rejection> {
        let disputed = deposit.dispute()?;
        Ok(Transition {
            account: Self {
                available: debit(self.available, deposit.amount())?,
                held: credit(self.held, deposit.amount())?,
                ..self
            },
            deposit: disputed,
        })
    }

    /// Closes a dispute even if the account is locked; a chargeback may leave total negative (README rules 2 and 6).
    pub(super) fn settle(
        self,
        deposit: Deposit,
        settlement: Settlement,
    ) -> Result<Transition, Rejection> {
        let settled = deposit.settle(settlement)?;
        let amount = deposit.amount();
        let account = match settlement {
            Settlement::Resolve => Self {
                available: credit(self.available, amount)?,
                held: debit(self.held, amount)?,
                ..self
            },
            Settlement::Chargeback => Self {
                held: debit(self.held, amount)?,
                total: debit(self.total, amount)?,
                locked: true,
                ..self
            },
        };
        Ok(Transition {
            account,
            deposit: settled,
        })
    }

    /// A lock stops the client moving money, not the handling of disputes (README rule 6).
    fn ensure_unlocked(self) -> Result<(), Rejection> {
        if self.locked {
            return Err(Rejection::Locked);
        }
        Ok(())
    }
}

fn credit(balance: Balance, amount: Amount) -> Result<Balance, Rejection> {
    balance.checked_add(amount).ok_or(Rejection::Overflow)
}

fn debit(balance: Balance, amount: Amount) -> Result<Balance, Rejection> {
    balance.checked_sub(amount).ok_or(Rejection::Overflow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Settlement::{Chargeback, Resolve};

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn balance(text: &str) -> Balance {
        match text.strip_prefix('-') {
            Some(magnitude) => Balance::ZERO.checked_sub(amount(magnitude)).unwrap(),
            None if text == "0" => Balance::ZERO,
            None => Balance::ZERO.checked_add(amount(text)).unwrap(),
        }
    }

    fn account(available: &str, held: &str, total: &str) -> Account {
        Account {
            client_id: ClientId(1),
            available: balance(available),
            held: balance(held),
            total: balance(total),
            locked: false,
        }
    }

    #[test]
    fn a_deposit_credits_available_and_total() {
        let after = account("1", "2", "3").deposit(amount("2.5"));
        assert_eq!(after.map(|t| t.account), Ok(account("3.5", "2", "5.5")));
    }

    #[test]
    fn a_deposit_that_would_overflow_is_rejected() {
        let full = account("922337203685477.5807", "0", "922337203685477.5807");
        assert_eq!(full.deposit(amount("0.0001")), Err(Rejection::Overflow));
    }

    #[test]
    fn a_withdrawal_debits_available_and_total() {
        let after = account("3", "1", "4").withdraw(amount("1.25"));
        assert_eq!(after, Ok(account("1.75", "1", "2.75")));
    }

    #[test]
    fn a_withdrawal_may_take_all_available_funds() {
        let after = account("3", "0", "3").withdraw(amount("3"));
        assert_eq!(after, Ok(account("0", "0", "0")));
    }

    #[test]
    fn a_withdrawal_beyond_available_funds_is_rejected() {
        let after = account("3", "0", "3").withdraw(amount("3.0001"));
        assert_eq!(after, Err(Rejection::InsufficientFunds));
    }

    #[test]
    fn held_funds_cannot_be_withdrawn() {
        let after = account("1", "2", "3").withdraw(amount("1.5"));
        assert_eq!(after, Err(Rejection::InsufficientFunds));
    }

    #[test]
    fn a_withdrawal_from_a_deep_debt_is_insufficient_funds_not_overflow() {
        let debt = account("-922337203685477.5807", "0", "-922337203685477.5807");
        assert_eq!(
            debt.withdraw(amount("0.0002")),
            Err(Rejection::InsufficientFunds)
        );
    }

    fn locked(available: &str) -> Account {
        Account {
            locked: true,
            ..account(available, "0", available)
        }
    }

    #[test]
    fn a_locked_account_rejects_deposits() {
        assert_eq!(locked("3").deposit(amount("1")), Err(Rejection::Locked));
    }

    #[test]
    fn a_locked_account_rejects_withdrawals() {
        assert_eq!(locked("3").withdraw(amount("1")), Err(Rejection::Locked));
    }

    fn deposit_of(value: &str) -> Deposit {
        Deposit::new(amount(value))
    }

    #[test]
    fn a_deposit_is_recorded_with_its_amount() {
        let after = account("0", "0", "0").deposit(amount("2"));
        assert_eq!(after.map(|t| t.deposit), Ok(deposit_of("2")));
    }

    #[test]
    fn a_dispute_holds_the_amount_and_marks_the_deposit_disputed() {
        let deposit = deposit_of("2");
        let expected = Transition {
            account: account("1", "2", "3"),
            deposit: deposit.dispute().unwrap(),
        };
        assert_eq!(account("3", "0", "3").dispute(deposit), Ok(expected));
    }

    #[test]
    fn a_resolve_releases_the_amount_and_marks_the_deposit_resolved() {
        let disputed = deposit_of("2").dispute().unwrap();
        let expected = Transition {
            account: account("3", "0", "3"),
            deposit: disputed.settle(Resolve).unwrap(),
        };
        assert_eq!(
            account("1", "2", "3").settle(disputed, Resolve),
            Ok(expected)
        );
    }

    #[test]
    fn a_deposit_that_cannot_be_disputed_is_rejected() {
        let disputed = deposit_of("2").dispute().unwrap();
        let after = account("1", "2", "3").dispute(disputed);
        assert_eq!(after, Err(Rejection::AlreadyDisputed));
    }

    #[test]
    fn a_deposit_that_cannot_be_resolved_is_rejected() {
        let after = account("3", "0", "3").settle(deposit_of("2"), Resolve);
        assert_eq!(after, Err(Rejection::NotDisputed));
    }

    fn locked_account(available: &str, held: &str, total: &str) -> Account {
        Account {
            locked: true,
            ..account(available, held, total)
        }
    }

    #[test]
    fn a_dispute_may_leave_available_negative() {
        let after = account("1", "0", "1").dispute(deposit_of("3"));
        assert_eq!(after.map(|t| t.account), Ok(account("-2", "3", "1")));
    }

    #[test]
    fn a_locked_account_still_disputes_its_deposits() {
        let after = locked("3").dispute(deposit_of("1"));
        assert_eq!(after.map(|t| t.account), Ok(locked_account("2", "1", "3")));
    }

    #[test]
    fn a_dispute_that_would_overflow_is_rejected() {
        let max = "922337203685477.5807";
        let debt = account(&format!("-{max}"), "0", &format!("-{max}"));
        assert_eq!(debt.dispute(deposit_of("0.0002")), Err(Rejection::Overflow));
        let full = account("0", max, max);
        assert_eq!(full.dispute(deposit_of("0.0001")), Err(Rejection::Overflow));
    }

    #[test]
    fn a_locked_account_still_resolves_its_disputes() {
        let disputed = deposit_of("1").dispute().unwrap();
        let after = locked_account("2", "1", "3").settle(disputed, Resolve);
        assert_eq!(after.map(|t| t.account), Ok(locked_account("3", "0", "3")));
    }

    #[test]
    fn a_resolve_that_would_overflow_is_rejected() {
        let max = "922337203685477.5807";
        let full = account(max, "0.0001", max);
        let disputed = deposit_of("0.0001").dispute().unwrap();
        assert_eq!(full.settle(disputed, Resolve), Err(Rejection::Overflow));
        let negative_held = account("0", &format!("-{max}"), &format!("-{max}"));
        let disputed = deposit_of("0.0002").dispute().unwrap();
        assert_eq!(
            negative_held.settle(disputed, Resolve),
            Err(Rejection::Overflow)
        );
    }

    #[test]
    fn a_chargeback_reverses_the_amount_and_marks_the_deposit_charged_back() {
        let disputed = deposit_of("2").dispute().unwrap();
        let expected = Transition {
            account: locked_account("1", "0", "1"),
            deposit: disputed.settle(Chargeback).unwrap(),
        };
        assert_eq!(
            account("1", "2", "3").settle(disputed, Chargeback),
            Ok(expected)
        );
    }

    #[test]
    fn a_chargeback_may_leave_total_negative() {
        let disputed = deposit_of("10").dispute().unwrap();
        let after = account("-10", "10", "0").settle(disputed, Chargeback);
        assert_eq!(
            after.map(|t| t.account),
            Ok(locked_account("-10", "0", "-10"))
        );
    }

    #[test]
    fn a_locked_account_still_charges_back_its_disputes() {
        let disputed = deposit_of("2").dispute().unwrap();
        let after = locked_account("1", "5", "6").settle(disputed, Chargeback);
        assert_eq!(after.map(|t| t.account), Ok(locked_account("1", "3", "4")));
    }

    #[test]
    fn a_chargeback_that_would_overflow_is_rejected() {
        let max = "922337203685477.5807";
        let disputed = deposit_of("0.0002").dispute().unwrap();
        let debt = account("0", "0.0002", &format!("-{max}"));
        assert_eq!(debt.settle(disputed, Chargeback), Err(Rejection::Overflow));
        let negative_held = account("0", &format!("-{max}"), "0");
        assert_eq!(
            negative_held.settle(disputed, Chargeback),
            Err(Rejection::Overflow)
        );
    }

    #[test]
    fn a_deposit_that_cannot_be_charged_back_is_rejected() {
        let after = account("3", "0", "3").settle(deposit_of("2"), Chargeback);
        assert_eq!(after, Err(Rejection::NotDisputed));
    }
}
