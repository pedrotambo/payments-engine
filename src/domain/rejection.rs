//! Why the engine refused a command; a refused command changes nothing.

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    #[error("insufficient available funds")]
    InsufficientFunds,
    #[error("balance would overflow")]
    Overflow,
    #[error("transaction id was already used")]
    DuplicateTx,
    #[error("account is locked")]
    Locked,
    #[error("transaction does not exist")]
    UnknownTx,
    #[error("only deposits can be disputed")]
    NotADeposit,
    #[error("transaction belongs to another client")]
    ClientMismatch,
    #[error("transaction was already disputed")]
    AlreadyDisputed,
    #[error("transaction is not under dispute")]
    NotDisputed,
}
