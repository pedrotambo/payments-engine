//! The amount on a transaction row; only this file can create one, so it is always positive.

use std::str::FromStr;

pub(crate) const DECIMALS: usize = 4;
pub(crate) const UNITS_PER_WHOLE: u64 = 10_u64.pow(DECIMALS as u32);

/// A transaction amount in units of 0.0001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(i64);

impl Amount {
    pub(crate) fn units(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AmountError {
    #[error("amount is empty")]
    Empty,
    #[error("amount is not a plain decimal number")]
    Malformed,
    #[error("amount has more than four decimal places")]
    TooManyDecimals,
    #[error("amount must be greater than zero")]
    NotPositive,
    #[error("amount is too large")]
    TooLarge,
}

impl FromStr for Amount {
    type Err = AmountError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() {
            return Err(AmountError::Empty);
        }
        let (whole, fraction) = match text.split_once('.') {
            Some((whole, fraction)) => (whole, Some(fraction)),
            None => (text, None),
        };
        let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if !is_digits(whole) || fraction.is_some_and(|fraction| !is_digits(fraction)) {
            return Err(AmountError::Malformed);
        }
        let fraction = fraction.unwrap_or_default();
        if fraction.len() > DECIMALS {
            return Err(AmountError::TooManyDecimals);
        }
        let padding = std::iter::repeat_n('0', DECIMALS.saturating_sub(fraction.len()));
        let units = whole
            .chars()
            .chain(fraction.chars())
            .chain(padding)
            .try_fold(0_i64, |units, digit| {
                units
                    .checked_mul(10)?
                    .checked_add(i64::from(digit.to_digit(10)?))
            })
            .ok_or(AmountError::TooLarge)?;
        if units == 0 {
            return Err(AmountError::NotPositive);
        }
        Ok(Self(units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_amounts_into_units_of_one_ten_thousandth() {
        let cases = [
            ("1", 10_000),
            ("1.0", 10_000),
            ("2.5", 25_000),
            ("0.0001", 1),
            ("1.2345", 12_345),
            ("007.5", 75_000),
            ("922337203685477.5807", i64::MAX),
        ];
        for (text, units) in cases {
            assert_eq!(text.parse(), Ok(Amount(units)), "input {text:?}");
        }
    }

    #[test]
    fn rejects_invalid_amounts_with_the_reason() {
        let cases = [
            ("", AmountError::Empty),
            ("-1", AmountError::Malformed),
            ("+1", AmountError::Malformed),
            ("1e5", AmountError::Malformed),
            ("abc", AmountError::Malformed),
            ("1.2.3", AmountError::Malformed),
            (".5", AmountError::Malformed),
            ("5.", AmountError::Malformed),
            (" 1", AmountError::Malformed),
            ("1.00000", AmountError::TooManyDecimals),
            ("1.23456", AmountError::TooManyDecimals),
            ("0", AmountError::NotPositive),
            ("0.0000", AmountError::NotPositive),
            ("922337203685477.5808", AmountError::TooLarge),
            ("99999999999999999999", AmountError::TooLarge),
        ];
        for (text, error) in cases {
            assert_eq!(text.parse::<Amount>(), Err(error), "input {text:?}");
        }
    }
}
