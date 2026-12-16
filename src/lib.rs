//! Toy payments engine: processes transactions into client accounts.

mod domain;
mod engine;
mod io;

pub use crate::engine::concurrent;
pub use crate::engine::run_error::RunError;
pub use crate::engine::sequential::run;
