//! Applies commands to client accounts, enforcing the business rules in the README.

use std::collections::HashMap;

use crate::domain::account::Account;
use crate::domain::command::{Action, Command};
use crate::domain::deposit::Deposit;
use crate::domain::rejection::Rejection;
use crate::domain::transaction::{ClientId, Transaction, TxId};

#[derive(Debug, Default)]
pub struct Engine {
    accounts: HashMap<ClientId, Account>,
    transactions: HashMap<TxId, Transaction>,
}

impl Engine {
    pub fn apply(&mut self, command: Command) -> Result<(), Rejection> {
        let Command { client, tx, action } = command;
        let (account, transaction) = match action {
            Action::Deposit(amount) => {
                self.ensure_unused(tx)?;
                let account = self.account(client).deposit(amount)?;
                (account, Transaction::Deposit(Deposit::new(client, amount)))
            }
            Action::Withdrawal(amount) => {
                self.ensure_unused(tx)?;
                let account = self.account(client).withdraw(amount)?;
                (account, Transaction::Withdrawal)
            }
            Action::Dispute => {
                let deposit = self.deposit_of(tx, client)?;
                let disputed = deposit.dispute()?;
                let account = self.account(client).hold(deposit.amount())?;
                (account, Transaction::Deposit(disputed))
            }
            Action::Resolve => {
                let deposit = self.deposit_of(tx, client)?;
                let resolved = deposit.resolve()?;
                let account = self.account(client).release(deposit.amount())?;
                (account, Transaction::Deposit(resolved))
            }
        };
        self.update(client, tx, account, transaction);
        Ok(())
    }

    pub fn accounts(&self) -> impl Iterator<Item = (ClientId, &Account)> {
        self.accounts
            .iter()
            .map(|(client, account)| (*client, account))
    }

    /// IDs are unique across all clients (README rule 7).
    fn ensure_unused(&self, tx: TxId) -> Result<(), Rejection> {
        if self.transactions.contains_key(&tx) {
            return Err(Rejection::DuplicateTx);
        }
        Ok(())
    }

    /// The deposit a dispute or resolve refers to, which must belong to the same client (README rules 1 and 4).
    fn deposit_of(&self, tx: TxId, client: ClientId) -> Result<Deposit, Rejection> {
        match self.transactions.get(&tx) {
            None => Err(Rejection::UnknownTx),
            Some(Transaction::Withdrawal) => Err(Rejection::NotADeposit),
            Some(Transaction::Deposit(deposit)) if deposit.client() != client => {
                Err(Rejection::ClientMismatch)
            }
            Some(Transaction::Deposit(deposit)) => Ok(*deposit),
        }
    }

    fn account(&self, client: ClientId) -> Account {
        self.accounts.get(&client).copied().unwrap_or_default()
    }

    /// The only write; it runs after every check, so a rejected command changes nothing (README rules 8 and 9).
    fn update(&mut self, client: ClientId, tx: TxId, account: Account, transaction: Transaction) {
        self.accounts.insert(client, account);
        self.transactions.insert(tx, transaction);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn deposit(client: u16, tx: u32, value: &str) -> Command {
        Command {
            client: ClientId(client),
            tx: TxId(tx),
            action: Action::Deposit(amount(value)),
        }
    }

    fn withdrawal(client: u16, tx: u32, value: &str) -> Command {
        Command {
            client: ClientId(client),
            tx: TxId(tx),
            action: Action::Withdrawal(amount(value)),
        }
    }

    fn dispute(client: u16, tx: u32) -> Command {
        Command {
            client: ClientId(client),
            tx: TxId(tx),
            action: Action::Dispute,
        }
    }

    fn resolve(client: u16, tx: u32) -> Command {
        Command {
            client: ClientId(client),
            tx: TxId(tx),
            action: Action::Resolve,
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
    fn a_repeated_id_for_the_same_client_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "2")).unwrap();
        assert_eq!(
            engine.apply(deposit(1, 1, "2")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            state(&engine, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_repeated_id_for_another_client_is_rejected_and_creates_no_account() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "2")).unwrap();
        assert_eq!(
            engine.apply(deposit(2, 1, "5")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(state(&engine, 2), None);
    }

    #[test]
    fn a_withdrawal_reusing_a_deposit_id_is_rejected() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "2")).unwrap();
        assert_eq!(
            engine.apply(withdrawal(1, 1, "1")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            state(&engine, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_rejected_transaction_does_not_claim_its_id() {
        let mut engine = Engine::default();
        assert_eq!(
            engine.apply(withdrawal(1, 1, "1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(engine.apply(deposit(1, 1, "2")), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_dispute_holds_the_deposited_amount() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(deposit(1, 2, "3")).unwrap();
        assert_eq!(engine.apply(dispute(1, 1)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("3.0000", "5.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_dispute_after_a_withdrawal_leaves_available_negative() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "10")).unwrap();
        engine.apply(withdrawal(1, 2, "10")).unwrap();
        assert_eq!(engine.apply(dispute(1, 1)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("-10.0000", "10.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_an_unknown_transaction_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        assert_eq!(engine.apply(dispute(1, 2)), Err(Rejection::UnknownTx));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_a_withdrawal_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(withdrawal(1, 2, "2")).unwrap();
        assert_eq!(engine.apply(dispute(1, 2)), Err(Rejection::NotADeposit));
        assert_eq!(
            state(&engine, 1),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_dispute_from_another_client_is_rejected_and_creates_no_account() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        assert_eq!(engine.apply(dispute(2, 1)), Err(Rejection::ClientMismatch));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
        assert_eq!(state(&engine, 2), None);
    }

    #[test]
    fn a_second_dispute_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(engine.apply(dispute(1, 1)), Err(Rejection::AlreadyDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolve_releases_the_held_funds() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(deposit(1, 2, "3")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(engine.apply(resolve(1, 1)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("8.0000", "0.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_resolve_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        assert_eq!(engine.apply(resolve(1, 1)), Err(Rejection::NotDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_second_resolve_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        engine.apply(resolve(1, 1)).unwrap();
        assert_eq!(engine.apply(resolve(1, 1)), Err(Rejection::NotDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolved_deposit_cannot_be_disputed_again() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        engine.apply(resolve(1, 1)).unwrap();
        assert_eq!(engine.apply(dispute(1, 1)), Err(Rejection::AlreadyDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolve_from_another_client_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(engine.apply(resolve(2, 1)), Err(Rejection::ClientMismatch));
        assert_eq!(
            state(&engine, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
        assert_eq!(state(&engine, 2), None);
    }
}
