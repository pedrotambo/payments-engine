//! What a concurrent run reports on stderr, and the row each report points at.

use std::fmt;

use crate::domain::rejection::Rejection;
use crate::io::input::{InputError, RowError};

/// How many warnings the warning channel holds before a sender waits.
pub const WARNING_CHANNEL_CAPACITY: usize = 1024;

/// Where a command came from: its input stream and line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub stream: usize,
    pub line: u64,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "stream {}, line {}", self.stream, self.line)
    }
}

#[derive(Debug)]
pub enum Warning {
    Skipped {
        origin: Origin,
        error: RowError,
    },
    Rejected {
        origin: Origin,
        rejection: Rejection,
    },
    Stopped {
        stream: usize,
        error: InputError,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Skipped { origin, error } => write!(f, "{origin}: skipped: {error}"),
            Self::Rejected { origin, rejection } => write!(f, "{origin}: rejected: {rejection}"),
            Self::Stopped { stream, error } => write!(f, "stream {stream}: stopped: {error}"),
        }
    }
}
