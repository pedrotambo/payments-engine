//! One client's account and the transactions it accepted: no rule reaches past one client, so this is the aggregate.

use std::collections::HashMap;

use crate::domain::account::{Account, AccountSnapshot, Transition};
use crate::domain::command::Kind;
use crate::domain::deposit::Deposit;
use crate::domain::id::{ClientId, TxId};
use crate::domain::rejection::Rejection;

/// The record of an accepted command; a withdrawal cannot be disputed (README rule 1), so only its ID matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transaction {
    Deposit(Deposit),
    Withdrawal,
}

#[derive(Debug)]
pub struct ClientBook {
    account: Account,
    transactions: HashMap<TxId, Transaction>,
}

impl ClientBook {
    pub fn new(client_id: ClientId) -> Self {
        Self {
            account: Account::new(client_id),
            transactions: HashMap::new(),
        }
    }

    pub fn process(&mut self, tx_id: TxId, kind: Kind) -> Result<(), Rejection> {
        let (account, transaction) = match kind {
            Kind::Deposit(amount) => {
                self.ensure_unused(tx_id)?;
                let Transition { account, deposit } = self.account.deposit(amount)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Withdrawal(amount) => {
                self.ensure_unused(tx_id)?;
                let account = self.account.withdraw(amount)?;
                (account, Transaction::Withdrawal)
            }
            Kind::Dispute => {
                let deposit = self.deposit_of(tx_id)?;
                let Transition { account, deposit } = self.account.dispute(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Resolve => {
                let deposit = self.deposit_of(tx_id)?;
                let Transition { account, deposit } = self.account.resolve(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
            Kind::Chargeback => {
                let deposit = self.deposit_of(tx_id)?;
                let Transition { account, deposit } = self.account.chargeback(deposit)?;
                (account, Transaction::Deposit(deposit))
            }
        };
        // The only write; it runs after every check, so a rejected command changes nothing (README rule 8).
        self.account = account;
        self.transactions.insert(tx_id, transaction);
        Ok(())
    }

    pub fn snapshot(&self) -> AccountSnapshot {
        self.account.snapshot()
    }

    /// IDs are checked per client; uniqueness across clients is the input's guarantee (README rule 7).
    fn ensure_unused(&self, tx_id: TxId) -> Result<(), Rejection> {
        if self.transactions.contains_key(&tx_id) {
            return Err(Rejection::DuplicateTx);
        }
        Ok(())
    }

    /// The deposit a dispute, resolve or chargeback refers to; only deposits can be disputed (README rule 1).
    fn deposit_of(&self, tx_id: TxId) -> Result<Deposit, Rejection> {
        match self.transactions.get(&tx_id) {
            None => Err(Rejection::UnknownTx),
            Some(Transaction::Withdrawal) => Err(Rejection::NotADeposit),
            Some(Transaction::Deposit(deposit)) => Ok(*deposit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deposit(value: &str) -> Kind {
        Kind::Deposit(value.parse().unwrap())
    }

    fn withdrawal(value: &str) -> Kind {
        Kind::Withdrawal(value.parse().unwrap())
    }

    fn book_with_deposit(value: &str) -> ClientBook {
        let mut book = ClientBook::new(ClientId(1));
        book.process(TxId(1), deposit(value)).unwrap();
        book
    }

    fn balances(book: &ClientBook) -> (String, String, String, bool) {
        let account = book.snapshot();
        (
            account.available.to_string(),
            account.held.to_string(),
            account.total.to_string(),
            account.locked,
        )
    }

    fn expected(
        available: &str,
        held: &str,
        total: &str,
        locked: bool,
    ) -> (String, String, String, bool) {
        (available.into(), held.into(), total.into(), locked)
    }

    #[test]
    fn a_new_book_holds_an_empty_unlocked_account() {
        let book = ClientBook::new(ClientId(7));
        assert_eq!(book.snapshot().client_id, ClientId(7));
        assert_eq!(
            balances(&book),
            expected("0.0000", "0.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_deposit_credits_available_and_total() {
        let mut book = ClientBook::new(ClientId(1));
        assert_eq!(book.process(TxId(1), deposit("1.5")), Ok(()));
        assert_eq!(
            balances(&book),
            expected("1.5000", "0.0000", "1.5000", false)
        );
    }

    #[test]
    fn a_rejected_first_command_leaves_the_account_empty() {
        let mut book = ClientBook::new(ClientId(1));
        assert_eq!(
            book.process(TxId(1), withdrawal("1")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(
            book.process(TxId(1), Kind::Dispute),
            Err(Rejection::UnknownTx)
        );
        assert_eq!(
            balances(&book),
            expected("0.0000", "0.0000", "0.0000", false)
        );
    }

    #[test]
    fn deposits_accumulate() {
        let mut book = book_with_deposit("1.5");
        assert_eq!(book.process(TxId(2), deposit("0.0001")), Ok(()));
        assert_eq!(
            balances(&book),
            expected("1.5001", "0.0000", "1.5001", false)
        );
    }

    #[test]
    fn a_withdrawal_beyond_available_funds_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("3");
        assert_eq!(
            book.process(TxId(2), withdrawal("3.0001")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(
            balances(&book),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_repeated_id_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("2");
        assert_eq!(
            book.process(TxId(1), deposit("2")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            balances(&book),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_withdrawal_reusing_a_deposit_id_is_rejected() {
        let mut book = book_with_deposit("2");
        assert_eq!(
            book.process(TxId(1), withdrawal("1")),
            Err(Rejection::DuplicateTx)
        );
        assert_eq!(
            balances(&book),
            expected("2.0000", "0.0000", "2.0000", false)
        );
    }

    #[test]
    fn a_rejected_transaction_does_not_claim_its_id() {
        let mut book = book_with_deposit("2");
        assert_eq!(
            book.process(TxId(2), withdrawal("3")),
            Err(Rejection::InsufficientFunds)
        );
        assert_eq!(book.process(TxId(2), deposit("1")), Ok(()));
        assert_eq!(
            balances(&book),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_dispute_holds_the_deposited_amount() {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), deposit("3")).unwrap();
        assert_eq!(book.process(TxId(1), Kind::Dispute), Ok(()));
        assert_eq!(
            balances(&book),
            expected("3.0000", "5.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_dispute_after_a_withdrawal_leaves_available_negative() {
        let mut book = book_with_deposit("10");
        book.process(TxId(2), withdrawal("10")).unwrap();
        assert_eq!(book.process(TxId(1), Kind::Dispute), Ok(()));
        assert_eq!(
            balances(&book),
            expected("-10.0000", "10.0000", "0.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_an_unknown_transaction_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        assert_eq!(
            book.process(TxId(2), Kind::Dispute),
            Err(Rejection::UnknownTx)
        );
        assert_eq!(
            balances(&book),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_dispute_on_a_withdrawal_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), withdrawal("2")).unwrap();
        assert_eq!(
            book.process(TxId(2), Kind::Dispute),
            Err(Rejection::NotADeposit)
        );
        assert_eq!(
            balances(&book),
            expected("3.0000", "0.0000", "3.0000", false)
        );
    }

    #[test]
    fn a_second_dispute_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        book.process(TxId(1), Kind::Dispute).unwrap();
        assert_eq!(
            book.process(TxId(1), Kind::Dispute),
            Err(Rejection::AlreadyDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("0.0000", "5.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolve_releases_the_held_funds() {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), deposit("3")).unwrap();
        book.process(TxId(1), Kind::Dispute).unwrap();
        assert_eq!(book.process(TxId(1), Kind::Resolve), Ok(()));
        assert_eq!(
            balances(&book),
            expected("8.0000", "0.0000", "8.0000", false)
        );
    }

    #[test]
    fn a_resolve_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        assert_eq!(
            book.process(TxId(1), Kind::Resolve),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_second_resolve_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        book.process(TxId(1), Kind::Dispute).unwrap();
        book.process(TxId(1), Kind::Resolve).unwrap();
        assert_eq!(
            book.process(TxId(1), Kind::Resolve),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_resolved_deposit_cannot_be_disputed_again() {
        let mut book = book_with_deposit("5");
        book.process(TxId(1), Kind::Dispute).unwrap();
        book.process(TxId(1), Kind::Resolve).unwrap();
        assert_eq!(
            book.process(TxId(1), Kind::Dispute),
            Err(Rejection::AlreadyDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_chargeback_removes_the_held_funds_and_locks_the_account() {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), deposit("3")).unwrap();
        book.process(TxId(1), Kind::Dispute).unwrap();
        assert_eq!(book.process(TxId(1), Kind::Chargeback), Ok(()));
        assert_eq!(
            balances(&book),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    #[test]
    fn a_chargeback_after_a_withdrawal_leaves_the_client_owing_funds() {
        let mut book = book_with_deposit("10");
        book.process(TxId(2), withdrawal("10")).unwrap();
        book.process(TxId(1), Kind::Dispute).unwrap();
        assert_eq!(book.process(TxId(1), Kind::Chargeback), Ok(()));
        assert_eq!(
            balances(&book),
            expected("-10.0000", "0.0000", "-10.0000", true)
        );
    }

    #[test]
    fn a_chargeback_without_a_dispute_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        assert_eq!(
            book.process(TxId(1), Kind::Chargeback),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("5.0000", "0.0000", "5.0000", false)
        );
    }

    #[test]
    fn a_second_chargeback_is_rejected_and_changes_nothing() {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), deposit("3")).unwrap();
        book.process(TxId(1), Kind::Dispute).unwrap();
        book.process(TxId(1), Kind::Chargeback).unwrap();
        assert_eq!(
            book.process(TxId(1), Kind::Chargeback),
            Err(Rejection::NotDisputed)
        );
        assert_eq!(
            balances(&book),
            expected("3.0000", "0.0000", "3.0000", true)
        );
    }

    fn charged_back_book() -> ClientBook {
        let mut book = book_with_deposit("5");
        book.process(TxId(2), deposit("3")).unwrap();
        book.process(TxId(3), deposit("4")).unwrap();
        book.process(TxId(1), Kind::Dispute).unwrap();
        book.process(TxId(2), Kind::Dispute).unwrap();
        book.process(TxId(1), Kind::Chargeback).unwrap();
        book
    }

    #[test]
    fn a_locked_account_rejects_deposits_and_changes_nothing() {
        let mut book = charged_back_book();
        assert_eq!(book.process(TxId(4), deposit("1")), Err(Rejection::Locked));
        assert_eq!(
            balances(&book),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_rejects_withdrawals_and_changes_nothing() {
        let mut book = charged_back_book();
        assert_eq!(
            book.process(TxId(4), withdrawal("1")),
            Err(Rejection::Locked)
        );
        assert_eq!(
            balances(&book),
            expected("4.0000", "3.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_resolves_disputes_on_earlier_deposits() {
        let mut book = charged_back_book();
        assert_eq!(book.process(TxId(2), Kind::Resolve), Ok(()));
        assert_eq!(
            balances(&book),
            expected("7.0000", "0.0000", "7.0000", true)
        );
    }

    #[test]
    fn a_locked_account_still_disputes_and_charges_back_earlier_deposits() {
        let mut book = charged_back_book();
        assert_eq!(book.process(TxId(3), Kind::Dispute), Ok(()));
        assert_eq!(book.process(TxId(2), Kind::Chargeback), Ok(()));
        assert_eq!(
            balances(&book),
            expected("0.0000", "4.0000", "4.0000", true)
        );
    }
}
