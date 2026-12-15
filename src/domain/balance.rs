//! An account balance, signed because disputes can leave a client owing funds.

use std::fmt;

use crate::domain::amount::{Amount, DECIMALS, UNITS_PER_WHOLE};

/// A balance in units of 0.0001.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Balance(i64);

impl Balance {
    pub const ZERO: Self = Self(0);

    /// Returns `None` on overflow.
    pub fn checked_add(self, amount: Amount) -> Option<Self> {
        self.0.checked_add(amount.units()).map(Self)
    }

    /// Returns `None` on overflow.
    pub fn checked_sub(self, amount: Amount) -> Option<Self> {
        self.0.checked_sub(amount.units()).map(Self)
    }
}

impl fmt::Display for Balance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let magnitude = self.0.unsigned_abs();
        let whole = magnitude / UNITS_PER_WHOLE;
        let fraction = magnitude % UNITS_PER_WHOLE;
        write!(f, "{sign}{whole}.{fraction:0width$}", width = DECIMALS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn amount(text: &str) -> Amount {
        text.parse().unwrap()
    }

    fn amount_from_units(units: i64) -> Amount {
        amount(&format!("{}.{:04}", units / 10_000, units % 10_000))
    }

    #[test]
    fn displays_balances_with_four_decimal_places() {
        let cases = [
            (0, "0.0000"),
            (15_000, "1.5000"),
            (1, "0.0001"),
            (-5_000, "-0.5000"),
            (-12_345, "-1.2345"),
            (i64::MAX, "922337203685477.5807"),
            (i64::MIN, "-922337203685477.5808"),
        ];
        for (units, text) in cases {
            assert_eq!(Balance(units).to_string(), text, "units {units}");
        }
    }

    #[test]
    fn adds_and_subtracts_amounts() {
        let amount = amount("2.5");
        assert_eq!(Balance(10_000).checked_add(amount), Some(Balance(35_000)));
        assert_eq!(Balance(10_000).checked_sub(amount), Some(Balance(-15_000)));
    }

    #[test]
    fn reports_overflow_as_none() {
        let smallest = amount("0.0001");
        assert_eq!(Balance(i64::MAX).checked_add(smallest), None);
        assert_eq!(Balance(i64::MIN).checked_sub(smallest), None);
    }

    proptest! {
        #[test]
        fn every_balance_displays_exactly_four_decimals(units in any::<i64>()) {
            let text = Balance(units).to_string();
            let (whole, fraction) = text.trim_start_matches('-').split_once('.').unwrap();
            prop_assert!(!whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()));
            prop_assert!(fraction.len() == 4 && fraction.bytes().all(|b| b.is_ascii_digit()));
        }

        #[test]
        fn positive_balances_parse_back_as_the_same_amount(units in 1..=i64::MAX) {
            let parsed = Balance(units).to_string().parse::<Amount>().map(Amount::units);
            prop_assert_eq!(parsed, Ok(units));
        }

        #[test]
        fn subtracting_an_added_amount_restores_the_balance(
            units in any::<i64>(),
            amount in (1..=i64::MAX).prop_map(amount_from_units),
        ) {
            prop_assume!(units.checked_add(amount.units()).is_some());
            let sum = Balance(units).checked_add(amount);
            prop_assert!(sum.is_some());
            prop_assert_eq!(sum.and_then(|sum| sum.checked_sub(amount)), Some(Balance(units)));
        }
    }
}
