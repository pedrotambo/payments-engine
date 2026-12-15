//! Applies commands to client accounts, enforcing the business rules in the README.

use std::collections::HashMap;

use crate::domain::account::{Account, Transition};
use crate::domain::command::{Action, Command};
use crate::domain::deposit::Deposit;
use crate::domain::id::{ClientId, TxId};
use crate::domain::rejection::Rejection;
use crate::domain::transaction::Transaction;

#[derive(Debug, Default, Clone, PartialEq)]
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
                let Transition { account, deposit } = self.account(client).deposit(amount)?;
                (account, Transaction::Deposit(deposit))
            }
            Action::Withdrawal(amount) => {
                self.ensure_unused(tx)?;
                let account = self.account(client).withdraw(amount)?;
                (account, Transaction::Withdrawal)
            }
            Action::Dispute => {
                let deposit = self.deposit_of(tx)?;
                let Transition { account, deposit } = self.account(client).dispute(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
            Action::Settle(settlement) => {
                let deposit = self.deposit_of(tx)?;
                let Transition { account, deposit } =
                    self.account(client).settle(deposit, settlement)?;
                (account, Transaction::Deposit(deposit))
            }
        };
        self.update(tx, account, transaction);
        Ok(())
    }

    pub fn accounts(&self) -> impl Iterator<Item = &Account> {
        self.accounts.values()
    }

    /// IDs are unique across all clients (README rule 7).
    fn ensure_unused(&self, tx: TxId) -> Result<(), Rejection> {
        if self.transactions.contains_key(&tx) {
            return Err(Rejection::DuplicateTx);
        }
        Ok(())
    }

    /// The deposit a dispute or its settlement refers to; only deposits can be disputed (README rule 1).
    fn deposit_of(&self, tx: TxId) -> Result<Deposit, Rejection> {
        match self.transactions.get(&tx) {
            None => Err(Rejection::UnknownTx),
            Some(Transaction::Withdrawal) => Err(Rejection::NotADeposit),
            Some(Transaction::Deposit(deposit)) => Ok(*deposit),
        }
    }

    fn account(&self, client: ClientId) -> Account {
        self.accounts
            .get(&client)
            .copied()
            .unwrap_or_else(|| Account::new(client))
    }

    /// The only write; it runs after every check, so a rejected command changes nothing (README rules 8 and 9).
    fn update(&mut self, tx: TxId, account: Account, transaction: Transaction) {
        self.accounts.insert(account.client(), account);
        self.transactions.insert(tx, transaction);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;
    use crate::domain::balance::Balance;
    use crate::domain::deposit::Settlement;
    use proptest::collection::vec;
    use proptest::prelude::*;

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn amount_from_units(units: i64) -> Amount {
        amount(&format!("{}.{:04}", units / 10_000, units % 10_000))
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
            action: Action::Settle(Settlement::Resolve),
        }
    }

    fn chargeback(client: u16, tx: u32) -> Command {
        Command {
            client: ClientId(client),
            tx: TxId(tx),
            action: Action::Settle(Settlement::Chargeback),
        }
    }

    fn state(engine: &Engine, client: u16) -> Option<(String, String, String, bool)> {
        engine
            .accounts()
            .find(|account| account.client() == ClientId(client))
            .map(|account| {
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

    #[test]
    fn a_chargeback_removes_the_held_funds_and_locks_the_account() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(deposit(1, 2, "3")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(engine.apply(chargeback(1, 1)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    #[test]
    fn a_chargeback_after_a_withdrawal_leaves_the_client_owing_funds() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "10")).unwrap();
        engine.apply(withdrawal(1, 2, "10")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(engine.apply(chargeback(1, 1)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("-10.0000", "0.0000", "-10.0000", true)
        );
    }

    #[test]
    fn a_chargeback_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        assert_eq!(engine.apply(chargeback(1, 1)), Err(Rejection::NotDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_chargeback_from_another_client_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        assert_eq!(
            engine.apply(chargeback(2, 1)),
            Err(Rejection::ClientMismatch)
        );
        assert_eq!(
            state(&engine, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
        assert_eq!(state(&engine, 2), None);
    }

    #[test]
    fn a_second_chargeback_is_rejected_and_changes_nothing() {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(deposit(1, 2, "3")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        engine.apply(chargeback(1, 1)).unwrap();
        assert_eq!(engine.apply(chargeback(1, 1)), Err(Rejection::NotDisputed));
        assert_eq!(
            state(&engine, 1),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    fn charged_back_engine() -> Engine {
        let mut engine = Engine::default();
        engine.apply(deposit(1, 1, "5")).unwrap();
        engine.apply(deposit(1, 2, "3")).unwrap();
        engine.apply(deposit(1, 3, "4")).unwrap();
        engine.apply(dispute(1, 1)).unwrap();
        engine.apply(dispute(1, 2)).unwrap();
        engine.apply(chargeback(1, 1)).unwrap();
        engine
    }

    #[test]
    fn a_locked_account_rejects_deposits_and_changes_nothing() {
        let mut engine = charged_back_engine();
        assert_eq!(engine.apply(deposit(1, 4, "1")), Err(Rejection::Locked));
        assert_eq!(
            state(&engine, 1),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_rejects_withdrawals_and_changes_nothing() {
        let mut engine = charged_back_engine();
        assert_eq!(engine.apply(withdrawal(1, 4, "1")), Err(Rejection::Locked));
        assert_eq!(
            state(&engine, 1),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_resolves_disputes_on_earlier_deposits() {
        let mut engine = charged_back_engine();
        assert_eq!(engine.apply(resolve(1, 2)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("7.0000", "0.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_disputes_and_charges_back_earlier_deposits() {
        let mut engine = charged_back_engine();
        assert_eq!(engine.apply(dispute(1, 3)), Ok(()));
        assert_eq!(engine.apply(chargeback(1, 2)), Ok(()));
        assert_eq!(
            state(&engine, 1),
            expected("0.0000", "4.0000", "4.0000", true)
        );
    }

    /// Few IDs, each owned by one client 4 times in 5, so dispute chains and locks happen and IDs repeat.
    fn command() -> impl Strategy<Value = Command> {
        let amounts = || {
            prop_oneof![9 => 1..=1_000_000_i64, 1 => (i64::MAX - 10_000)..=i64::MAX]
                .prop_map(amount_from_units)
        };
        let action = prop_oneof![
            3 => amounts().prop_map(Action::Deposit),
            2 => amounts().prop_map(Action::Withdrawal),
            2 => Just(Action::Dispute),
            1 => Just(Action::Settle(Settlement::Resolve)),
            1 => Just(Action::Settle(Settlement::Chargeback)),
        ];
        let client = prop_oneof![4 => Just(None), 1 => (0..=2_u16).prop_map(Some)];
        (1..=8_u16, client, action).prop_map(|(tx, client, action)| Command {
            client: ClientId(client.unwrap_or(tx % 3)),
            tx: TxId(tx.into()),
            action,
        })
    }

    fn units(balance: Balance) -> i128 {
        balance.to_string().replace('.', "").parse().unwrap()
    }

    proptest! {
        #[test]
        fn every_account_keeps_total_equal_to_available_plus_held(commands in vec(command(), 1..=50)) {
            let mut engine = Engine::default();
            for command in commands {
                let _ = engine.apply(command);
                for account in engine.accounts() {
                    let sum = units(account.available()).checked_add(units(account.held()));
                    prop_assert_eq!(sum, Some(units(account.total())));
                }
            }
        }

        #[test]
        fn a_rejected_command_leaves_the_engine_unchanged(commands in vec(command(), 1..=50)) {
            let mut engine = Engine::default();
            for command in commands {
                let before = engine.clone();
                if engine.apply(command).is_err() {
                    prop_assert_eq!(&engine, &before);
                }
            }
        }
    }
}
