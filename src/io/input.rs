//! Reads transaction rows from CSV into commands, skipping malformed rows and stopping only on fatal errors.

use std::io::Read;

use csv::{ReaderBuilder, StringRecord, Trim};

use crate::domain::amount::AmountError;
use crate::domain::command::{Action, Command};
use crate::domain::deposit::Settlement;
use crate::domain::id::{ClientId, TxId};

const HEADER: [&str; 4] = ["type", "client", "tx", "amount"];

/// A problem that stops reading: no usable header, or input that cannot be read (README rule 11).
#[derive(Debug, thiserror::Error)]
pub enum InputError {
    #[error("input has no header")]
    MissingHeader,
    #[error("header must be: type, client, tx, amount")]
    InvalidHeader,
    #[error("cannot read input: {0}")]
    Read(#[source] csv::Error),
}

/// Why a row was skipped (README rule 10).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RowError {
    #[error("row must have 3 or 4 fields, found {0}")]
    FieldCount(usize),
    #[error("unknown transaction type {0:?}")]
    UnknownType(String),
    #[error("client is not a valid client ID")]
    InvalidClientId,
    #[error("tx is not a valid transaction ID")]
    InvalidTxId,
    #[error("deposit or withdrawal has no amount")]
    MissingAmount,
    #[error("dispute, resolve or chargeback has an amount")]
    UnexpectedAmount,
    #[error(transparent)]
    Amount(#[from] AmountError),
    #[error("row is not valid UTF-8")]
    NotUtf8,
}

/// One data row: its line in the input, and its command or why it was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line: u64,
    pub command: Result<Command, RowError>,
}

pub struct Rows<R> {
    reader: csv::Reader<R>,
    record: StringRecord,
}

/// Checks the header, then yields the rows below it one at a time.
pub fn read<R: Read>(input: R) -> Result<Rows<R>, InputError> {
    let mut reader = ReaderBuilder::new()
        .trim(Trim::All)
        .flexible(true)
        .quoting(false)
        .from_reader(input);
    let header = reader
        .headers()
        .map_err(|error| match error.is_io_error() {
            true => InputError::Read(error),
            false => InputError::InvalidHeader,
        })?;
    if header.is_empty() {
        return Err(InputError::MissingHeader);
    }
    if !header.iter().eq(HEADER) {
        return Err(InputError::InvalidHeader);
    }
    Ok(Rows {
        reader,
        record: StringRecord::new(),
    })
}

impl<R: Read> Iterator for Rows<R> {
    type Item = Result<Row, InputError>;

    fn next(&mut self) -> Option<Self::Item> {
        let line = |position: Option<&csv::Position>| position.map_or(0, csv::Position::line);
        let row = match self.reader.read_record(&mut self.record) {
            Ok(false) => return None,
            Ok(true) => Row {
                line: line(self.record.position()),
                command: parse(&self.record),
            },
            Err(error) => match error.kind() {
                csv::ErrorKind::Utf8 { .. } => Row {
                    line: line(error.position()),
                    command: Err(RowError::NotUtf8),
                },
                _ => return Some(Err(InputError::Read(error))),
            },
        };
        Some(Ok(row))
    }
}

fn parse(record: &StringRecord) -> Result<Command, RowError> {
    if !(3..=4).contains(&record.len()) {
        return Err(RowError::FieldCount(record.len()));
    }
    let field = |index| record.get(index).unwrap_or_default();
    let client_id = field(1)
        .parse()
        .map(ClientId)
        .map_err(|_| RowError::InvalidClientId)?;
    let tx_id = field(2)
        .parse()
        .map(TxId)
        .map_err(|_| RowError::InvalidTxId)?;
    let amount = record.get(3).filter(|amount| !amount.is_empty());
    let action = match (field(0), amount) {
        ("deposit", Some(amount)) => Action::Deposit(amount.parse()?),
        ("withdrawal", Some(amount)) => Action::Withdrawal(amount.parse()?),
        ("deposit" | "withdrawal", None) => return Err(RowError::MissingAmount),
        ("dispute", None) => Action::Dispute,
        ("resolve", None) => Action::Settle(Settlement::Resolve),
        ("chargeback", None) => Action::Settle(Settlement::Chargeback),
        ("dispute" | "resolve" | "chargeback", Some(_)) => {
            return Err(RowError::UnexpectedAmount);
        }
        (kind, _) => return Err(RowError::UnknownType(kind.to_owned())),
    };
    Ok(Command {
        client_id,
        tx_id,
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;

    fn rows(input: &[u8]) -> Vec<Row> {
        read(input).unwrap().map(Result::unwrap).collect()
    }

    fn row(line: u64, client_id: u16, tx_id: u32, action: Action) -> Row {
        Row {
            line,
            command: Ok(Command {
                client_id: ClientId(client_id),
                tx_id: TxId(tx_id),
                action,
            }),
        }
    }

    fn skipped(line: u64, error: RowError) -> Row {
        Row {
            line,
            command: Err(error),
        }
    }

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    #[test]
    fn reads_every_type_with_surrounding_spaces_and_an_optional_amount_column() {
        let input = "type, client, tx, amount\n\
                     deposit, 1, 1, 1.0\n\
                     withdrawal, 2, 5, 3.0\n\
                     dispute, 1, 1,\n\
                     resolve, 1, 1\n\
                     chargeback, 1, 1, \n";
        assert_eq!(
            rows(input.as_bytes()),
            vec![
                row(2, 1, 1, Action::Deposit(amount("1.0"))),
                row(3, 2, 5, Action::Withdrawal(amount("3.0"))),
                row(4, 1, 1, Action::Dispute),
                row(5, 1, 1, Action::Settle(Settlement::Resolve)),
                row(6, 1, 1, Action::Settle(Settlement::Chargeback)),
            ]
        );
    }

    #[test]
    fn skips_malformed_rows_with_the_reason() {
        let cases = [
            (
                "transfer, 1, 1, 1.0",
                RowError::UnknownType("transfer".into()),
            ),
            (
                "Deposit, 1, 1, 1.0",
                RowError::UnknownType("Deposit".into()),
            ),
            ("deposit, 1, 1", RowError::MissingAmount),
            ("withdrawal, 1, 1, ", RowError::MissingAmount),
            (
                "deposit, 1, 1, 0",
                RowError::Amount(AmountError::NotPositive),
            ),
            (
                "withdrawal, 1, 1, -1.0",
                RowError::Amount(AmountError::Malformed),
            ),
            (
                "deposit, 1, 1, 1.00001",
                RowError::Amount(AmountError::TooManyDecimals),
            ),
            ("dispute, 1, 1, 1.0", RowError::UnexpectedAmount),
            ("resolve, 1, 1, 1.0", RowError::UnexpectedAmount),
            ("chargeback, 1, 1, 1.0", RowError::UnexpectedAmount),
            ("deposit, x, 1, 1.0", RowError::InvalidClientId),
            ("deposit, 65536, 1, 1.0", RowError::InvalidClientId),
            ("deposit, 1, -1, 1.0", RowError::InvalidTxId),
            ("deposit, 1, 4294967296, 1.0", RowError::InvalidTxId),
            ("deposit, 1", RowError::FieldCount(2)),
            ("deposit, 1, 1, 1.0, 1", RowError::FieldCount(5)),
        ];
        for (line, error) in cases {
            let input = format!("type, client, tx, amount\n{line}\n");
            assert_eq!(rows(input.as_bytes()), vec![skipped(2, error)], "{line}");
        }
    }

    #[test]
    fn keeps_reading_after_a_malformed_row() {
        let input = b"type,client,tx,amount\ntransfer,1,1,1.0\ndeposit,1,2,\xff\ndeposit,1,3,1.0\n";
        assert_eq!(
            rows(input),
            vec![
                skipped(2, RowError::UnknownType("transfer".into())),
                skipped(3, RowError::NotUtf8),
                row(4, 1, 3, Action::Deposit(amount("1.0"))),
            ]
        );
    }

    #[test]
    fn an_unmatched_quote_spoils_only_its_own_row() {
        let input = "type,client,tx,amount\n\
                     deposit,1,1,\"1.0\n\
                     deposit,2,2,5.0\n\
                     deposit,3,3,7.0\n";
        assert_eq!(
            rows(input.as_bytes()),
            vec![
                skipped(2, RowError::Amount(AmountError::Malformed)),
                row(3, 2, 2, Action::Deposit(amount("5.0"))),
                row(4, 3, 3, Action::Deposit(amount("7.0"))),
            ]
        );
    }

    #[test]
    fn rejects_a_missing_or_invalid_header() {
        assert!(matches!(read(&b""[..]), Err(InputError::MissingHeader)));
        for header in [
            "deposit, 1, 1, 1.0",
            "type, client, tx",
            "client, type, tx, amount",
            "type, client, tx, amount, note",
        ] {
            let input = format!("{header}\n");
            assert!(
                matches!(read(input.as_bytes()), Err(InputError::InvalidHeader)),
                "{header}"
            );
        }
    }

    struct Unreadable;

    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("device gone"))
        }
    }

    #[test]
    fn stops_on_input_that_cannot_be_read() {
        assert!(matches!(read(Unreadable), Err(InputError::Read(_))));
        let input = &b"type,client,tx,amount\ndeposit,1,1,1.0\n"[..];
        let mut rows = read(input.chain(Unreadable)).unwrap();
        assert_eq!(
            rows.next().map(Result::unwrap),
            Some(row(2, 1, 1, Action::Deposit(amount("1.0"))))
        );
        assert!(matches!(rows.next(), Some(Err(InputError::Read(_)))));
    }
}
