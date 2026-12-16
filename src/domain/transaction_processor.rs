//! Processes commands against the accounts and transactions it owns, under the rules that span them (README rules 1 and 7).

use std::collections::HashMap;

use crate::domain::account::{Account, AccountSnapshot, Transition};
use crate::domain::command::{Command, Kind};
use crate::domain::deposit::Deposit;
use crate::domain::id::{ClientId, TxId};
use crate::domain::rejection::Rejection;

/// A withdrawal keeps nothing: it cannot be disputed (README rule 1), so only its ID matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transaction {
    Deposit(Deposit),
    Withdrawal,
}

/// A processor's data, kept apart from its rules so it can be persisted or moved as one unit.
#[derive(Debug, Default)]
struct Store {
    accounts: HashMap<ClientId, Account>,
    transactions: HashMap<(ClientId, TxId), Transaction>,
}

/// Takes a `Command`, the spec's "transaction"; `Transaction` is only the record it keeps of an accepted one.
#[derive(Debug, Default)]
pub struct TransactionProcessor {
    store: Store,
}

impl TransactionProcessor {
    pub fn process(&mut self, command: Command) -> Result<(), Rejection> {
        let Command {
            client_id,
            tx_id,
            kind,
        } = command;
        let (account, transaction) = match kind {
            Kind::Deposit(amount) => {
                self.ensure_unused(client_id, tx_id)?;
                let Transition { account, deposit } = self.account(client_id).deposit(amount)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Withdrawal(amount) => {
                self.ensure_unused(client_id, tx_id)?;
                let account = self.account(client_id).withdraw(amount)?;
                (account, Transaction::Withdrawal)
            }
            Kind::Dispute => {
                let deposit = self.deposit_of(client_id, tx_id)?;
                let Transition { account, deposit } = self.account(client_id).dispute(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Resolve => {
                let deposit = self.deposit_of(client_id, tx_id)?;
                let Transition { account, deposit } = self.account(client_id).resolve(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Chargeback => {
                let deposit = self.deposit_of(client_id, tx_id)?;
                let Transition { account, deposit } =
                    self.account(client_id).chargeback(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
        };
        // The only write; it runs after every check, so a rejected command changes nothing (README rules 8 and 9).
        self.store.accounts.insert(client_id, account);
        self.store
            .transactions
            .insert((client_id, tx_id), transaction);
        Ok(())
    }

    pub fn accounts(&self) -> impl Iterator<Item = AccountSnapshot> {
        self.store.accounts.values().map(Account::snapshot)
    }

    /// IDs are checked per client; uniqueness across clients is the input's guarantee (README rule 7).
    fn ensure_unused(&self, client_id: ClientId, tx_id: TxId) -> Result<(), Rejection> {
        if self.store.transactions.contains_key(&(client_id, tx_id)) {
            return Err(Rejection::DuplicateTx);
        }
        Ok(())
    }

    /// The deposit a dispute, resolve or chargeback refers to; only deposits can be disputed (README rule 1).
    fn deposit_of(&self, client_id: ClientId, tx_id: TxId) -> Result<Deposit, Rejection> {
        match self.store.transactions.get(&(client_id, tx_id)) {
            None => Err(Rejection::UnknownTx),
            Some(Transaction::Withdrawal) => Err(Rejection::NotADeposit),
            Some(Transaction::Deposit(deposit)) => Ok(*deposit),
        }
    }

    fn account(&self, client_id: ClientId) -> Account {
        self.store
            .accounts
            .get(&client_id)
            .copied()
            .unwrap_or_else(|| Account::new(client_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;
    use crate::domain::balance::Balance;
    use proptest::collection::vec;
    use proptest::prelude::*;

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn amount_from_units(units: i64) -> Amount {
        amount(&format!("{}.{:04}", units / 10_000, units % 10_000))
    }

    fn deposit(client_id: u16, tx_id: u32, value: &str) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Deposit(amount(value)),
        }
    }

    fn withdrawal(client_id: u16, tx_id: u32, value: &str) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Withdrawal(amount(value)),
        }
    }

    fn dispute(client_id: u16, tx_id: u32) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Dispute,
        }
    }

    fn resolve(client_id: u16, tx_id: u32) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Resolve,
        }
    }

    fn chargeback(client_id: u16, tx_id: u32) -> Command {
        Command {
            client_id: ClientId(client_id),
            tx_id: TxId(tx_id),
            kind: Kind::Chargeback,
        }
    }

    fn snapshot(
        processor: &TransactionProcessor,
        client_id: u16,
    ) -> Option<(String, String, String, bool)> {
        processor
            .accounts()
            .find(|account| account.client_id == ClientId(client_id))
            .map(|account| {
                (
                    account.available.to_string(),
                    account.held.to_string(),
                    account.total.to_string(),
                    account.locked,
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
        let mut processor = TransactionProcessor::default();
        assert_eq!(processor.process(deposit(1, 1, "1.5")), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("1.5000", "0.0000", "1.5000", false)
        );
    }

    #[test]
    fn deposits_accumulate_per_client() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "1.5")).unwrap();
        processor.process(deposit(2, 2, "2")).unwrap();
        processor.process(deposit(1, 3, "0.0001")).unwrap();
        assert_eq!(
            snapshot(&processor, 1),
            expected("1.5001", "0.0000", "1.5001", false)
        );
        assert_eq!(
            snapshot(&processor, 2),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_withdrawal_beyond_available_funds_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "3")).unwrap();
        assert_eq!(
            processor.process(withdrawal(1, 2, "3.0001")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_rejected_withdrawal_does_not_create_the_account() {
        let mut processor = TransactionProcessor::default();
        assert_eq!(
            processor.process(withdrawal(1, 1, "1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(snapshot(&processor, 1), None);
    }

    #[test]
    fn a_repeated_id_for_the_same_client_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "2")).unwrap();
        assert_eq!(
            processor.process(deposit(1, 1, "2")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_repeated_id_for_another_client_is_accepted() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "2")).unwrap();
        assert_eq!(processor.process(deposit(2, 1, "5")), Ok(()));
        assert_eq!(
            snapshot(&processor, 2),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_dispute_finds_its_own_client_deposit_when_ids_repeat() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(2, 1, "3")).unwrap();
        assert_eq!(processor.process(dispute(2, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
        assert_eq!(
            snapshot(&processor, 2),
            expected("0.0000", "3.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_withdrawal_reusing_a_deposit_id_is_rejected() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "2")).unwrap();
        assert_eq!(
            processor.process(withdrawal(1, 1, "1")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_rejected_transaction_does_not_claim_its_id() {
        let mut processor = TransactionProcessor::default();
        assert_eq!(
            processor.process(withdrawal(1, 1, "1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(processor.process(deposit(1, 1, "2")), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_dispute_holds_the_deposited_amount() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(1, 2, "3")).unwrap();
        assert_eq!(processor.process(dispute(1, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("3.0000", "5.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_dispute_after_a_withdrawal_leaves_available_negative() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "10")).unwrap();
        processor.process(withdrawal(1, 2, "10")).unwrap();
        assert_eq!(processor.process(dispute(1, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("-10.0000", "10.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_an_unknown_transaction_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        assert_eq!(processor.process(dispute(1, 2)), Err(Rejection::UnknownTx));
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_a_withdrawal_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(withdrawal(1, 2, "2")).unwrap();
        assert_eq!(
            processor.process(dispute(1, 2)),
            Err(Rejection::NotADeposit)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_dispute_from_another_client_is_rejected_and_creates_no_account() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        assert_eq!(processor.process(dispute(2, 1)), Err(Rejection::UnknownTx));
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
        assert_eq!(snapshot(&processor, 2), None);
    }

    #[test]
    fn a_second_dispute_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(
            processor.process(dispute(1, 1)),
            Err(Rejection::AlreadyDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolve_releases_the_held_funds() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(1, 2, "3")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(processor.process(resolve(1, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("8.0000", "0.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_resolve_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        assert_eq!(
            processor.process(resolve(1, 1)),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_second_resolve_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        processor.process(resolve(1, 1)).unwrap();
        assert_eq!(
            processor.process(resolve(1, 1)),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolved_deposit_cannot_be_disputed_again() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        processor.process(resolve(1, 1)).unwrap();
        assert_eq!(
            processor.process(dispute(1, 1)),
            Err(Rejection::AlreadyDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolve_from_another_client_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(processor.process(resolve(2, 1)), Err(Rejection::UnknownTx));
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
        assert_eq!(snapshot(&processor, 2), None);
    }

    #[test]
    fn a_chargeback_removes_the_held_funds_and_locks_the_account() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(1, 2, "3")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(processor.process(chargeback(1, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    #[test]
    fn a_chargeback_after_a_withdrawal_leaves_the_client_owing_funds() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "10")).unwrap();
        processor.process(withdrawal(1, 2, "10")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(processor.process(chargeback(1, 1)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("-10.0000", "0.0000", "-10.0000", true)
        );
    }

    #[test]
    fn a_chargeback_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        assert_eq!(
            processor.process(chargeback(1, 1)),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_chargeback_from_another_client_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(
            processor.process(chargeback(2, 1)),
            Err(Rejection::UnknownTx)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
        assert_eq!(snapshot(&processor, 2), None);
    }

    #[test]
    fn a_second_chargeback_is_rejected_and_changes_nothing() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(1, 2, "3")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        processor.process(chargeback(1, 1)).unwrap();
        assert_eq!(
            processor.process(chargeback(1, 1)),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    fn charged_back_processor() -> TransactionProcessor {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(deposit(1, 2, "3")).unwrap();
        processor.process(deposit(1, 3, "4")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        processor.process(dispute(1, 2)).unwrap();
        processor.process(chargeback(1, 1)).unwrap();
        processor
    }

    #[test]
    fn a_locked_account_rejects_deposits_and_changes_nothing() {
        let mut processor = charged_back_processor();
        assert_eq!(
            processor.process(deposit(1, 4, "1")),
            Err(Rejection::Locked)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_rejects_withdrawals_and_changes_nothing() {
        let mut processor = charged_back_processor();
        assert_eq!(
            processor.process(withdrawal(1, 4, "1")),
            Err(Rejection::Locked)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_resolves_disputes_on_earlier_deposits() {
        let mut processor = charged_back_processor();
        assert_eq!(processor.process(resolve(1, 2)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("7.0000", "0.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_disputes_and_charges_back_earlier_deposits() {
        let mut processor = charged_back_processor();
        assert_eq!(processor.process(dispute(1, 3)), Ok(()));
        assert_eq!(processor.process(chargeback(1, 2)), Ok(()));
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "4.0000", "4.0000", true)
        );
    }

    /// Few IDs, each owned by one client 4 times in 5, so dispute chains and locks happen and IDs repeat.
    fn command() -> impl Strategy<Value = Command> {
        let amounts = || {
            prop_oneof![9 => 1..=1_000_000_i64, 1 => (i64::MAX - 10_000)..=i64::MAX]
                .prop_map(amount_from_units)
        };
        let kind = prop_oneof![
            3 => amounts().prop_map(Kind::Deposit),
            2 => amounts().prop_map(Kind::Withdrawal),
            2 => Just(Kind::Dispute),
            1 => Just(Kind::Resolve),
            1 => Just(Kind::Chargeback),
        ];
        let client_id = prop_oneof![4 => Just(None), 1 => (0..=2_u16).prop_map(Some)];
        (1..=8_u16, client_id, kind).prop_map(|(tx_id, client_id, kind)| Command {
            client_id: ClientId(client_id.unwrap_or(tx_id % 3)),
            tx_id: TxId(tx_id.into()),
            kind,
        })
    }

    fn units(balance: Balance) -> i128 {
        balance.to_string().replace('.', "").parse().unwrap()
    }

    fn run(commands: &[Command]) -> (Vec<Result<(), Rejection>>, Vec<AccountSnapshot>) {
        let mut processor = TransactionProcessor::default();
        let results = commands
            .iter()
            .map(|command| processor.process(*command))
            .collect();
        let mut accounts: Vec<_> = processor.accounts().collect();
        accounts.sort_by_key(|account| account.client_id);
        (results, accounts)
    }

    fn without<T: Copy>(items: &[T], index: usize) -> Vec<T> {
        let (before, after) = items.split_at(index);
        before.iter().chain(after.iter().skip(1)).copied().collect()
    }

    proptest! {
        #[test]
        fn every_account_keeps_total_equal_to_available_plus_held(commands in vec(command(), 1..=50)) {
            let mut processor = TransactionProcessor::default();
            for command in commands {
                let _ = processor.process(command);
                for account in processor.accounts() {
                    let sum = units(account.available).checked_add(units(account.held));
                    prop_assert_eq!(sum, Some(units(account.total)));
                }
            }
        }

        #[test]
        fn removing_a_rejected_command_changes_no_other_outcome(commands in vec(command(), 1..=50)) {
            let (results, accounts) = run(&commands);
            for (index, result) in results.iter().enumerate() {
                if result.is_ok() {
                    continue;
                }
                let expected = (without(&results, index), accounts.clone());
                prop_assert_eq!(run(&without(&commands, index)), expected);
            }
        }
    }
}
