//! Hands each command to its client's ClientBook, opening the book on the first command naming the client (README rule 9).

use std::collections::HashMap;

use crate::domain::account::AccountSnapshot;
use crate::domain::client_book::ClientBook;
use crate::domain::command::Command;
use crate::domain::id::ClientId;
use crate::domain::rejection::Rejection;

/// Named for the spec's "transaction", which the code calls a `Command`.
#[derive(Debug, Default)]
pub struct TransactionProcessor {
    books: HashMap<ClientId, ClientBook>,
}

impl TransactionProcessor {
    pub fn process(&mut self, command: Command) -> Result<(), Rejection> {
        let Command {
            client_id,
            tx_id,
            kind,
        } = command;
        self.books
            .entry(client_id)
            .or_insert_with(|| ClientBook::new(client_id))
            .process(tx_id, kind)
    }

    pub fn accounts(&self) -> impl Iterator<Item = AccountSnapshot> {
        self.books.values().map(ClientBook::snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;
    use crate::domain::balance::Balance;
    use crate::domain::command::Kind;
    use crate::domain::id::TxId;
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
    fn a_rejected_withdrawal_still_creates_an_empty_account() {
        let mut processor = TransactionProcessor::default();
        assert_eq!(
            processor.process(withdrawal(1, 1, "1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "0.0000", "0.0000", false)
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
    fn a_dispute_from_another_client_is_rejected_and_creates_an_empty_account() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        assert_eq!(processor.process(dispute(2, 1)), Err(Rejection::UnknownTx));
        assert_eq!(
            snapshot(&processor, 1),
            expected("5.0000", "0.0000", "5.0000", false)
        );
        assert_eq!(
            snapshot(&processor, 2),
            expected("0.0000", "0.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_resolve_from_another_client_is_rejected_and_changes_no_balance() {
        let mut processor = TransactionProcessor::default();
        processor.process(deposit(1, 1, "5")).unwrap();
        processor.process(dispute(1, 1)).unwrap();
        assert_eq!(processor.process(resolve(2, 1)), Err(Rejection::UnknownTx));
        assert_eq!(
            snapshot(&processor, 1),
            expected("0.0000", "5.0000", "5.0000", false)
        );
        assert_eq!(
            snapshot(&processor, 2),
            expected("0.0000", "0.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_chargeback_from_another_client_is_rejected_and_changes_no_balance() {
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
        assert_eq!(
            snapshot(&processor, 2),
            expected("0.0000", "0.0000", "0.0000", false)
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
        fn every_client_named_by_a_command_has_one_account(commands in vec(command(), 1..=50)) {
            let (_, accounts) = run(&commands);
            let mut named: Vec<_> = commands.iter().map(|command| command.client_id).collect();
            named.sort();
            named.dedup();
            let listed: Vec<_> = accounts.iter().map(|account| account.client_id).collect();
            prop_assert_eq!(listed, named);
        }

        #[test]
        fn removing_a_rejected_command_changes_no_other_result_and_no_balance(commands in vec(command(), 1..=50)) {
            let (results, accounts) = run(&commands);
            for (index, result) in results.iter().enumerate() {
                if result.is_ok() {
                    continue;
                }
                let remaining = without(&commands, index);
                let client_id = commands[index].client_id;
                let mut expected_accounts = accounts.clone();
                if remaining.iter().all(|command| command.client_id != client_id) {
                    expected_accounts.retain(|account| account.client_id != client_id);
                }
                prop_assert_eq!(run(&remaining), (without(&results, index), expected_accounts));
            }
        }
    }
}
