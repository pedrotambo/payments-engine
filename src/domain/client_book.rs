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
    /// The only constructor, so a client exists only once a command for it is accepted (README rule 9).
    pub fn open(client_id: ClientId, tx_id: TxId, kind: Kind) -> Result<Self, Rejection> {
        let mut book = Self {
            account: Account::new(client_id),
            transactions: HashMap::new(),
        };
        book.process(tx_id, kind)?;
        Ok(book)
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
