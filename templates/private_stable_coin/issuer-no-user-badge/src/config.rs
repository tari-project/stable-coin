// Copyright 2024 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use core::fmt;
use tari_template_lib::types::Amount;

#[derive(Debug, Clone, PartialEq, Eq, minicbor::Encode, minicbor::Decode, minicbor::CborLen)]
pub struct StableCoinConfig {
    #[n(0)]
    pub transfer_fee: FeeSpec,
    #[n(1)]
    pub wrapped_exchange_fee: FeeSpec,
    #[n(2)]
    pub default_exchange_limit: Amount,
    /// Caps the outstanding supply of the coin plus the wrapped token. `None` leaves supply uncapped.
    #[n(3)]
    pub max_supply: Option<Amount>,
}

impl Default for StableCoinConfig {
    fn default() -> Self {
        Self {
            wrapped_exchange_fee: FeeSpec::Percentage(1),
            transfer_fee: FeeSpec::Fixed(1u64.into()),
            default_exchange_limit: 1000u64.into(),
            max_supply: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, minicbor::Encode, minicbor::CborLen)]
pub enum FeeSpec {
    #[n(0)]
    Fixed(#[n(0)] Amount),
    #[n(1)]
    Percentage(#[n(0)] u8),
}

#[derive(minicbor::Decode)]
enum RawFeeSpec {
    #[n(0)]
    Fixed(#[n(0)] Amount),
    #[n(1)]
    Percentage(#[n(0)] u8),
}

impl<'b, C> minicbor::Decode<'b, C> for FeeSpec {
    fn decode(d: &mut minicbor::Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        match RawFeeSpec::decode(d, ctx)? {
            RawFeeSpec::Fixed(fee) => Ok(Self::Fixed(fee)),
            RawFeeSpec::Percentage(percentage) => {
                if percentage > 100 {
                    return Err(minicbor::decode::Error::message(
                        "Percentage fee must be between 0 and 100",
                    ));
                }
                Ok(Self::Percentage(percentage))
            }
        }
    }
}

impl FeeSpec {
    pub fn calculate_fee(&self, amount: Amount) -> Amount {
        match self {
            Self::Fixed(fee) => *fee,
            Self::Percentage(percentage) => {
                assert!(
                    *percentage <= 100,
                    "Percentage fee must be between 0 and 100"
                );
                perc_rounded(amount, *percentage)
            }
        }
    }
}

impl fmt::Display for FeeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed(fee) => write!(f, "{}", fee),
            Self::Percentage(perc) => write!(f, "{}%", perc),
        }
    }
}

fn perc_rounded<A: Into<Amount>>(v: A, percentage: u8) -> Amount {
    assert!(
        percentage <= 100,
        "Percentage fee must be between 0 and 100"
    );
    let v = v.into();
    let p = Amount::from(percentage);

    // Split `v = 100 * whole_hundreds + sub_hundred` (`sub_hundred < 100`) so `v * p`
    // never overflows `Amount` (`u128::MAX`) before dividing by 100.
    let whole_hundreds = v / Amount::ONE_HUNDRED;
    let sub_hundred = v - (whole_hundreds * Amount::ONE_HUNDRED);

    let sub_scaled = sub_hundred * p;
    let extra_whole = sub_scaled / Amount::ONE_HUNDRED;
    let remainder = sub_scaled - (extra_whole * Amount::ONE_HUNDRED);
    let whole = (whole_hundreds * p) + extra_whole;

    // If the fractional part is >= 0.5 (remainder >= 50), round half up.
    if remainder >= 50 {
        whole + Amount::ONE
    } else {
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_perc_round() {
        assert_eq!(perc_rounded(0u64, 5), 0);
        assert_eq!(perc_rounded(100u64, 0), 0);
        assert_eq!(perc_rounded(100u64, 5), 5);
        assert_eq!(perc_rounded(123u64, 5), 6);
        assert_eq!(perc_rounded(130u64, 5), 7);
        assert_eq!(perc_rounded(120u64, 10), 12);
        assert_eq!(perc_rounded(1234560000000u64, 11), 135801600000u64);
        assert_eq!(perc_rounded(Amount::MAX, 0), Amount::ZERO);
        assert_eq!(perc_rounded(Amount::MAX, 100), Amount::MAX);
        assert_eq!(
            perc_rounded(Amount::MAX, 50),
            (Amount::MAX / 2u64) + Amount::ONE
        );
    }

    #[test]
    #[should_panic(expected = "Percentage fee must be between 0 and 100")]
    fn test_perc_rejects_above_100() {
        let _ = FeeSpec::Percentage(101).calculate_fee(Amount::from(100u64));
    }
}
