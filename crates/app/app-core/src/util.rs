//! Port of `libraries/app/util.cpp` and
//! `libraries/app/include/graphene/app/util.hpp`.
//!
//! The helpers format 128-bit amounts with a decimal precision and render
//! asset prices (and the percentage change between two prices) as strings.
//!
//! ## Deliberate differences
//!
//! - The C++ uses `boost::multiprecision::uint256_t` for the price change.
//!   Rattle has no 256-bit integer, so a small four-limb [`U256`] provides
//!   the one operation that needs it: a 128-bit value times 10000, divided by
//!   a 128-bit value, saturating at `u128::MAX` exactly like the C++
//!   `to_capped_128`.
//! - `fc::variant(amount, 2).as_string()` is just the decimal form of a
//!   `uint128_t`, so `amount.to_string()` replaces it.
//! - The C++ indexes its digit string with `uint8_t` positions. A `u128` has
//!   at most 39 digits, so `usize` is used here; the truncation that the C++
//!   would do for longer strings cannot happen.
//! - Errors are `fc::assert_exception`s in the C++; they are returned as
//!   [`Exception`] values, as everywhere else in this workspace.

use chain_core::asset::AssetObject;
use fc_base::exception::{Exception, ExceptionKind};
use fc_base::uint128::Uint128;
use protocol::asset::asset::{Asset, Price};
use protocol::types::ids::AssetId;

/// `fc::assert_exception`: an `FC_ASSERT` failure.
fn assert_exception(message: impl Into<String>) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// `to_capped_128(t)`: `t` as a `uint128_t`, or its maximum.
///
/// The input is already a 128-bit value here (see [`U256`]); a value above
/// the maximum is saturated by [`U256::div_u128_capped`].
pub fn to_capped_128(t: Uint128) -> Uint128 {
    t
}

/// A minimal 256-bit unsigned integer: four little-endian 64-bit limbs.
///
/// Only what `price_diff_percent_string` needs is implemented: multiply a
/// 128-bit value by a 64-bit factor, then divide by a 128-bit value,
/// saturating the quotient at `u128::MAX`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct U256 {
    limbs: [u64; 4],
}

impl U256 {
    /// The value of a `u128`.
    pub fn from_u128(value: Uint128) -> Self {
        U256 {
            limbs: [value as u64, (value >> 64) as u64, 0, 0],
        }
    }

    /// `value * factor` without overflow (`value < 2^128`,
    /// `factor < 2^64`).
    pub fn mul_u128_u64(value: Uint128, factor: u64) -> Self {
        let source = [value as u64, (value >> 64) as u64];
        let mut limbs = [0u64; 4];
        let mut carry: u128 = 0;
        let mut i = 0;
        while i < 2 {
            let product = source[i] as u128 * factor as u128 + carry;
            limbs[i] = product as u64;
            carry = product >> 64;
            i += 1;
        }
        limbs[2] = carry as u64;
        U256 { limbs }
    }

    /// Bit `index`, counting from the least significant.
    fn bit(&self, index: usize) -> bool {
        (self.limbs[index / 64] >> (index % 64)) & 1 == 1
    }

    /// `self / divisor` as a `u128`, or `u128::MAX` when it does not fit.
    pub fn div_u128_capped(self, divisor: Uint128) -> Uint128 {
        assert!(divisor != 0, "division by zero");
        let mut quotient: Uint128 = 0;
        let mut overflow = false;
        let mut remainder: Uint128 = 0;
        let mut index = 256;
        while index > 0 {
            index -= 1;
            // remainder < divisor <= 2^128-1, so the shifted value needs one
            // extra bit; `carry` is that bit.
            let carry = remainder >> 127;
            let shifted = (remainder << 1) | u128::from(self.bit(index));
            if carry == 1 || shifted >= divisor {
                remainder = shifted.wrapping_sub(divisor);
                if index >= 128 {
                    overflow = true;
                } else {
                    quotient |= 1u128 << index;
                }
            } else {
                remainder = shifted;
            }
        }
        if overflow { Uint128::MAX } else { quotient }
    }
}

/// `uint128_amount_to_string(amount, precision)`: the decimal amount with a
/// decimal point `precision` digits from the right, trailing zeros dropped.
pub fn uint128_amount_to_string(amount: Uint128, precision: u8) -> String {
    let digits = amount.to_string();
    if precision == 0 || amount == 0 {
        return digits;
    }

    let precision = usize::from(precision);
    let mut out = String::new();
    // The C++ comment says this "should be >= 0": the last digit is non-zero
    // because a zero amount returned above.
    let last_nonzero = digits.rfind(|c| c != '0').unwrap_or(0);
    let len = digits.len();
    if len > precision {
        let left_len = len - precision;
        out.push_str(&digits[..left_len]);
        if last_nonzero >= left_len {
            out.push('.');
            out.push_str(&digits[left_len..=last_nonzero]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(precision - len) {
            out.push('0');
        }
        out.push_str(&digits[..=last_nonzero]);
    }
    out
}

/// `price_to_string(price, base_precision, quote_precision)`.
pub fn price_to_string(
    price: &Price,
    base_precision: u8,
    quote_precision: u8,
) -> Result<String, Exception> {
    if price.base.amount.value() == 0 {
        return Ok("0".to_string());
    }
    if price.base.amount.value() < 0 {
        return Err(assert_exception("base amount is negative"));
    }
    if price.quote.amount.value() < 0 {
        return Err(assert_exception("quote amount is negative"));
    }
    if base_precision > 19 {
        return Err(assert_exception("base precision is greater than 19"));
    }
    if quote_precision > 19 {
        return Err(assert_exception("quote precision is greater than 19"));
    }

    let mut base = price.base.amount.value();
    let mut quote = price.quote.amount.value();
    if quote == 0 {
        base = i64::MAX;
        quote = 1;
    }

    // Times 10**19 so the result does not overflow but has good accuracy.
    let price128 = (base as Uint128) * 10_000_000_000_000_000_000u128 / (quote as Uint128);
    Ok(uint128_amount_to_string(
        price128,
        19 + base_precision - quote_precision,
    ))
}

/// `price_to_string(price, base_asset_object, quote_asset_object)`.
///
/// The asset ids decide whether the price is already in base/quote order or
/// has to be inverted; a price for other assets is an error.
pub fn price_to_string_with_assets(
    price: &Price,
    base: &AssetObject,
    quote: &AssetObject,
) -> Result<String, Exception> {
    let base_id = AssetId::from_object_id(base.base.id)
        .map_err(|error| assert_exception(format!("bad base asset id: {error}")))?;
    let quote_id = AssetId::from_object_id(quote.base.id)
        .map_err(|error| assert_exception(format!("bad quote asset id: {error}")))?;

    if price.base.asset_id == base_id && price.quote.asset_id == quote_id {
        price_to_string(price, base.precision, quote.precision)
    } else if price.base.asset_id == quote_id && price.quote.asset_id == base_id {
        price_to_string(&price.invert(), base.precision, quote.precision)
    } else {
        Err(assert_exception("bad parameters"))
    }
}

/// `price_diff_percent_string(old_price, new_price)`: the relative change in
/// percent, with at most two decimal digits and a leading `-` when negative.
pub fn price_diff_percent_string(
    old_price: &Price,
    new_price: &Price,
) -> Result<String, Exception> {
    if old_price.base.asset_id != new_price.base.asset_id {
        return Err(assert_exception("base asset ids do not match"));
    }
    if old_price.quote.asset_id != new_price.quote.asset_id {
        return Err(assert_exception("quote asset ids do not match"));
    }
    if old_price.base.amount.value() < 0 || old_price.quote.amount.value() < 0 {
        return Err(assert_exception("old price is negative"));
    }
    if new_price.base.amount.value() < 0 || new_price.quote.amount.value() < 0 {
        return Err(assert_exception("new price is negative"));
    }

    let mut old_price1 = *old_price;
    if old_price.base.amount.value() == 0 {
        old_price1.base = Asset::new(1, old_price.base.asset_id);
        old_price1.quote = Asset::new(i64::MAX, old_price.quote.asset_id);
    } else if old_price.quote.amount.value() == 0 {
        old_price1.base = Asset::new(i64::MAX, old_price.base.asset_id);
        old_price1.quote = Asset::new(1, old_price.quote.asset_id);
    }
    let mut new_price1 = *new_price;
    if new_price.base.amount.value() == 0 {
        new_price1.base = Asset::new(1, new_price.base.asset_id);
        new_price1.quote = Asset::new(i64::MAX, new_price.quote.asset_id);
    } else if new_price.quote.amount.value() == 0 {
        new_price1.base = Asset::new(i64::MAX, new_price.base.asset_id);
        new_price1.quote = Asset::new(1, new_price.quote.asset_id);
    }

    // change = new/old - 1 = (new_base * old_quote - new_quote * old_base)
    //                       / (new_quote * old_base)
    let new256 = new_price1.base.amount.value() as Uint128
        * old_price1.quote.amount.value() as Uint128;
    let old256 = old_price1.base.amount.value() as Uint128
        * new_price1.quote.amount.value() as Uint128;
    let non_negative = new256 >= old256;
    let diff256 = if non_negative {
        new256 - old256
    } else {
        old256 - new256
    };
    let quotient = U256::mul_u128_u64(diff256, 10000).div_u128_capped(old256);
    let diff_str = uint128_amount_to_string(quotient, 2);
    if non_negative || diff_str == "0" {
        Ok(diff_str)
    } else {
        Ok(format!("-{diff_str}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, AssetId::new(id).unwrap())
    }

    fn price(base: i64, quote: i64) -> Price {
        Price::new(asset(base, 1), asset(quote, 2))
    }

    #[test]
    fn amount_formatting() {
        assert_eq!(uint128_amount_to_string(0, 5), "0");
        assert_eq!(uint128_amount_to_string(12345, 0), "12345");
        assert_eq!(uint128_amount_to_string(12345, 2), "123.45");
        assert_eq!(uint128_amount_to_string(12300, 2), "123");
        assert_eq!(uint128_amount_to_string(5, 2), "0.05");
        assert_eq!(uint128_amount_to_string(5, 5), "0.00005");
        assert_eq!(uint128_amount_to_string(100, 3), "0.1");
        assert_eq!(uint128_amount_to_string(u128::MAX, 2), format!("{}.{}", u128::MAX / 100, (u128::MAX % 100).to_string().trim_end_matches('0')));
    }

    #[test]
    fn u256_multiplies_and_divides() {
        let product = U256::mul_u128_u64(1u128 << 100, 10000);
        assert_eq!(product.div_u128_capped(1u128 << 90), (1u128 << 10) * 10_000);
        // u128::MAX * 10000 / 1 does not fit: saturated.
        assert_eq!(U256::mul_u128_u64(u128::MAX, 10000).div_u128_capped(1), u128::MAX);
        // Small values stay exact.
        assert_eq!(U256::mul_u128_u64(300, 10000).div_u128_capped(700), 4285);
    }

    #[test]
    fn price_formatting() {
        assert_eq!(price_to_string(&price(0, 5), 2, 2).unwrap(), "0");
        assert_eq!(price_to_string(&price(5, 1), 2, 2).unwrap(), "5");
        assert_eq!(price_to_string(&price(4, 2), 0, 0).unwrap(), "2");
        // A zero quote becomes the maximum price.
        let max = price_to_string(&price(1, 0), 0, 0).unwrap();
        assert!(max.starts_with("922337203685477580"));
        // Precision shifts the decimal point.
        assert_eq!(price_to_string(&price(4, 2), 2, 0).unwrap(), "0.02");
        assert_eq!(price_to_string(&price(4, 2), 0, 2).unwrap(), "200");
        assert!(price_to_string(&price(1, 1), 20, 0).is_err());
        assert!(price_to_string(&price(-1, 1), 0, 0).is_err());
    }

    #[test]
    fn price_diff_percent() {
        assert_eq!(
            price_diff_percent_string(&price(100, 100), &price(200, 100)).unwrap(),
            "100"
        );
        assert_eq!(
            price_diff_percent_string(&price(100, 100), &price(50, 100)).unwrap(),
            "-50"
        );
        // A zero old quote is normalized to the largest old price, so the
        // change is negative; a zero old base is the smallest old price and
        // the change saturates positive.
        let drop = price_diff_percent_string(&price(1, 0), &price(1, 1)).unwrap();
        assert!(drop.starts_with('-'), "{drop}");
        let rise = price_diff_percent_string(&price(0, 1), &price(1, 1)).unwrap();
        assert!(!rise.starts_with('-'));
        // Same price: zero percent.
        assert_eq!(
            price_diff_percent_string(&price(7, 3), &price(7, 3)).unwrap(),
            "0"
        );
        // Mismatched asset ids are rejected.
        let mismatched = Price::new(asset(1, 9), asset(1, 2));
        assert!(price_diff_percent_string(&price(1, 1), &mismatched).is_err());
    }
}
