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
        Ok(Self {
            available: credit(self.available, amount)?,
            total: credit(self.total, amount)?,
            ..self
        })
    }

    pub(crate) fn withdraw(self, amount: Amount) -> Result<Self, Rejection> {
        let available = debit(self.available, amount)?;
        if available < Balance::ZERO {
            return Err(Rejection::InsufficientFunds);
        }
        Ok(Self {
            available,
            total: debit(self.total, amount)?,
            ..self
        })
    }
}

fn credit(balance: Balance, amount: Amount) -> Result<Balance, Rejection> {
    balance.checked_add(amount).ok_or(Rejection::Overflow)
}

fn debit(balance: Balance, amount: Amount) -> Result<Balance, Rejection> {
    balance.checked_sub(amount).ok_or(Rejection::Overflow)
}
