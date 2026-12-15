//! One client's balances; every change keeps total equal to available plus held.

use crate::domain::amount::Amount;
use crate::domain::balance::Balance;
use crate::domain::rejection::Rejection;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Account {
    available: Balance,
    held: Balance,
    total: Balance,
    locked: bool,
}

impl Account {
    pub fn available(&self) -> Balance {
        self.available
    }

    pub fn held(&self) -> Balance {
        self.held
    }

    pub fn total(&self) -> Balance {
        self.total
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub(crate) fn deposit(self, amount: Amount) -> Result<Self, Rejection> {
        self.ensure_unlocked()?;
        Ok(Self {
            available: credit(self.available, amount)?,
            total: credit(self.total, amount)?,
            ..self
        })
    }

    pub(crate) fn withdraw(self, amount: Amount) -> Result<Self, Rejection> {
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

    /// A lock stops the client moving money, not the settling of disputes (README rule 6).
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
            available: balance(available),
            held: balance(held),
            total: balance(total),
            locked: false,
        }
    }

    #[test]
    fn a_deposit_credits_available_and_total() {
        let after = account("1", "2", "3").deposit(amount("2.5"));
        assert_eq!(after, Ok(account("3.5", "2", "5.5")));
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
}
