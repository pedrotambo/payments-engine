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
}
