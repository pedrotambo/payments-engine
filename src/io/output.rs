//! Writes account states as CSV, in the order given, because the spec leaves row order open.

use std::io::{self, Write};

use crate::domain::account::AccountSnapshot;

/// Writes the header, one row per account, then flushes so a failed flush is reported, not dropped.
pub fn write(
    accounts: impl IntoIterator<Item = AccountSnapshot>,
    mut output: impl Write,
) -> io::Result<()> {
    writeln!(output, "client,available,held,total,locked")?;
    for AccountSnapshot {
        client_id,
        available,
        held,
        total,
        locked,
    } in accounts
    {
        writeln!(
            output,
            "{},{available},{held},{total},{locked}",
            client_id.0
        )?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::amount::Amount;
    use crate::domain::balance::Balance;
    use crate::domain::id::ClientId;

    fn balance(text: &str) -> Balance {
        let amount: Amount = text.trim_start_matches('-').parse().unwrap();
        if text.starts_with('-') {
            Balance::ZERO.checked_sub(amount).unwrap()
        } else {
            Balance::ZERO.checked_add(amount).unwrap()
        }
    }

    fn account(client_id: u16, available: &str, total: &str) -> AccountSnapshot {
        AccountSnapshot {
            client_id: ClientId(client_id),
            available: balance(available),
            held: Balance::ZERO,
            total: balance(total),
            locked: false,
        }
    }

    fn written(accounts: &[AccountSnapshot]) -> String {
        let mut output = Vec::new();
        write(accounts.iter().copied(), &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    struct FailsOnFlush;

    impl Write for FailsOnFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }

    #[test]
    fn writes_only_the_header_when_there_are_no_accounts() {
        assert_eq!(written(&[]), "client,available,held,total,locked\n");
    }

    #[test]
    fn writes_one_row_per_account_in_the_order_given() {
        let accounts = [account(2, "2", "2"), account(1, "1.5", "1.5")];
        assert_eq!(
            written(&accounts),
            "client,available,held,total,locked\n\
             2,2.0000,0.0000,2.0000,false\n\
             1,1.5000,0.0000,1.5000,false\n"
        );
    }

    #[test]
    fn writes_each_field_in_its_column_with_negative_balances_and_locked() {
        let snapshot = AccountSnapshot {
            client_id: ClientId(7),
            available: balance("-10"),
            held: balance("3"),
            total: balance("-7"),
            locked: true,
        };
        assert_eq!(
            written(&[snapshot]),
            "client,available,held,total,locked\n7,-10.0000,3.0000,-7.0000,true\n"
        );
    }

    #[test]
    fn returns_the_error_when_the_header_or_a_row_cannot_be_written() {
        let header_does_not_fit = write(Vec::new(), &mut [0_u8; 8][..]);
        assert_eq!(
            header_does_not_fit.unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );

        let row_does_not_fit = write([account(1, "1", "1")], &mut [0_u8; 40][..]);
        assert_eq!(
            row_does_not_fit.unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }

    #[test]
    fn returns_the_error_when_output_cannot_be_flushed() {
        assert!(write(Vec::new(), FailsOnFlush).is_err());
    }
}
