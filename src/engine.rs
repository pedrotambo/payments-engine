//! Applies transactions to client accounts, enforcing the business rules in the README.

use std::collections::HashMap;

use crate::domain::account::Account;
use crate::domain::rejection::Rejection;
use crate::domain::transaction::{ClientId, Transaction};

#[derive(Debug, Default)]
pub struct Engine {
    accounts: HashMap<ClientId, Account>,
}

impl Engine {
    pub fn apply(&mut self, transaction: Transaction) -> Result<(), Rejection> {
        match transaction {
            Transaction::Deposit { client, amount, .. } => {
                self.update(client, |account| account.deposit(amount))
            }
            Transaction::Withdrawal { client, amount, .. } => {
                self.update(client, |account| account.withdraw(amount))
            }
        }
    }

    pub fn accounts(&self) -> impl Iterator<Item = (ClientId, &Account)> {
        self.accounts
            .iter()
            .map(|(client, account)| (*client, account))
    }

    /// Stores the changed account only if the change was accepted (README rules 8 and 9).
    fn update(
        &mut self,
        client: ClientId,
        change: impl FnOnce(Account) -> Result<Account, Rejection>,
    ) -> Result<(), Rejection> {
        let current = self.accounts.get(&client).copied().unwrap_or_default();
        self.accounts.insert(client, change(current)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;
    use crate::domain::transaction::TxId;

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn deposit(client: u16, tx: u32, value: &str) -> Transaction {
        Transaction::Deposit {
            client: ClientId(client),
            tx: TxId(tx),
            amount: amount(value),
        }
    }

    fn withdrawal(client: u16, tx: u32, value: &str) -> Transaction {
        Transaction::Withdrawal {
            client: ClientId(client),
            tx: TxId(tx),
            amount: amount(value),
        }
    }

    fn state(engine: &Engine, client: u16) -> Option<(String, String, String, bool)> {
        engine
            .accounts()
            .find(|(id, _)| *id == ClientId(client))
            .map(|(_, account)| {
                (
                    account.available().to_string(),
                    account.held().to_string(),
                    account.total().to_string(),
                    account.locked(),
                )
            })
    }

    fn expected(
        available: &str,
        held: &str,
        total: &str,
        locked: bool,
    ) -> Option<(String, String, String, bool)> {
        Some((available.into(), held.into(), total.into(), locked))
    }

    #[test]
    fn a_deposit_creates_the_account_and_credits_available_and_total() {
        let mut engine = Engine::default();
        assert_eq!(engine.apply(deposit(1, 1, "1.5")), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("1.5000", "0.0000", "1.5000", false)
        );
    }

    #[test]
    fn deposits_accumulate_per_client() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "1.5")).unwrap();
        engine.apply(deposit(2, 2, "2")).unwrap();
        engine.apply(deposit(1, 3, "0.0001")).unwrap();
        assert_eq!(
            state(&engine, 1),
            expected("1.5001", "0.0000", "1.5001", false)
        );
        assert_eq!(
            state(&engine, 2),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_withdrawal_debits_available_and_total() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "3")).unwrap();
        assert_eq!(engine.apply(withdrawal(1, 2, "1.25")), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("1.7500", "0.0000", "1.7500", false)
        );
    }

    #[test]
    fn a_withdrawal_may_take_all_available_funds() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "3")).unwrap();
        assert_eq!(engine.apply(withdrawal(1, 2, "3")), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("0.0000", "0.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_withdrawal_beyond_available_funds_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "3")).unwrap();
        assert_eq!(
            engine.apply(withdrawal(1, 2, "3.0001")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(
            state(&engine, 1),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_rejected_withdrawal_does_not_create_the_account() {
        let mut engine = Engine::default();
        assert_eq!(
            engine.apply(withdrawal(1, 1, "1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(state(&engine, 1), None);
    }

    #[test]
    fn a_deposit_that_would_overflow_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "922337203685477.5807")).unwrap();
        assert_eq!(
            engine.apply(deposit(1, 2, "0.0001")),
            Err(Rejection::Overflow)
        );
        assert_eq!(
            state(&engine, 1),
            expected(
                "922337203685477.5807",
                "0.0000",
                "922337203685477.5807",
                false
            )
        );
    }
}
