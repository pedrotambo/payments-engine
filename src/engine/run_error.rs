//! The one error type both runs return, so main handles them alike.

use crate::io::input::InputError;

/// Why the run stopped: the input could not be read, or the output or a warning could not be written (README rule 11).
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Input(#[from] InputError),
    #[error("cannot write output: {0}")]
    Output(#[from] std::io::Error),
}
