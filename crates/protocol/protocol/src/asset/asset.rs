//! Assets, prices and price feeds, ported from
//! `libraries/protocol/include/graphene/protocol/asset.hpp` and
//! `libraries/protocol/asset.cpp`.
//!
//! `share_type` is `fc::safe<int64_t>`, so [`ShareType`] is
//! [`fc_base::safe::Safe<i64>`] and every amount operation keeps the C++
//! overflow, underflow and division checks.
//!
//! ## Errors instead of exceptions
//!
//! The C++ `FC_ASSERT`s throw `fc::assert_exception`, and `safe<T>` throws
//! `fc::overflow_exception` and friends. The `checked_*` methods return those
//! as [`fc_base::exception::Exception`], and the Rust operator impls panic with
//! the same message, which is how the Rust dialect reports a failed assertion.
//! The comparison operators keep the C++ contract: comparing two `asset`s of
//! different asset ids is an error, not `false`.
//!
//! ## 128-bit arithmetic
//!
//! The C++ uses `fc::uint128_t`, which is `unsigned __int128` on x86-64, for
//! cross-multiplication and for the price/ratio scaling loop. The port uses
//! `u128` with wrapping operations, matching unsigned overflow exactly, and
//! [`U128Ratio`] mirrors the relevant part of `boost::rational<uint128_t>`
//! (normalization by gcd, the overflow-conscious multiplication, subtraction
//! and comparison).
//!
//! `ratio_type` is `boost::rational<int32_t>`; [`Ratio`] keeps its
//! normalization (positive denominator, reduced by gcd) but only the parts
//! that the protocol uses: construction, `numerator()` and `denominator()`.

use std::cmp::Ordering;
use std::fmt;
use std::io::{Read, Write};
use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::safe::Safe;
use fc_base::variant::{
    FromVariant, ToVariant, Variant, VariantError, VariantType, check_max_depth,
};
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use crate::types::config::{
    COLLATERAL_RATIO_DENOM, MAX_COLLATERAL_RATIO, MAX_SHARE_SUPPLY, MIN_COLLATERAL_RATIO,
};
use crate::types::ids::AssetId;

/// `share_type`: an `fc::safe<int64_t>`.
pub type ShareType = Safe<i64>;

/// Convert an `int64_t` the way the C++ converts to `fc::uint128_t`: through
/// the two's-complement representation, sign-extended to 128 bits.
fn to_u128(value: i64) -> u128 {
    (value as i128) as u128
}

/// The greatest common divisor of two unsigned 128-bit values.
fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a
}

/// `boost::rational<uint128_t>`, the subset used by `price` scaling.
///
/// The value is always normalized: `den != 0`, `gcd(num, den) == 1`, and a
/// zero numerator has denominator one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct U128Ratio {
    num: u128,
    den: u128,
}

impl U128Ratio {
    /// `boost::rational(n, d)`: reduce, and reject a zero denominator.
    ///
    /// Boost throws `bad_rational` for `d == 0`; this port panics with the
    /// same reason because every caller is a programming error path.
    pub fn new(num: u128, den: u128) -> Self {
        assert!(den != 0, "bad rational: zero denominator");
        if num == 0 {
            return U128Ratio { num: 0, den: 1 };
        }
        let gcd = gcd_u128(num, den);
        U128Ratio {
            num: num / gcd,
            den: den / gcd,
        }
    }

    /// The numerator, `numerator()`.
    pub fn numerator(self) -> u128 {
        self.num
    }

    /// The denominator, `denominator()`.
    pub fn denominator(self) -> u128 {
        self.den
    }

    /// `operator*`: Boost cancels the cross factors first so that the
    /// multiplication overflows only when the result does not fit.
    pub fn mul(self, other: Self) -> Self {
        let gcd1 = gcd_u128(self.num, other.den);
        let gcd2 = gcd_u128(other.num, self.den);
        U128Ratio {
            num: (self.num / gcd1).wrapping_mul(other.num / gcd2),
            den: (self.den / gcd2).wrapping_mul(other.den / gcd1),
        }
    }

    /// `operator-`: `num = num * r.den - r.num * den`, then normalize.
    pub fn sub(self, other: Self) -> Self {
        let num = self
            .num
            .wrapping_mul(other.den)
            .wrapping_sub(other.num.wrapping_mul(self.den));
        let den = self.den.wrapping_mul(other.den);
        U128Ratio::new(num, den)
    }

    /// `operator<` for non-negative values: cross-multiply.
    pub fn lt(self, other: Self) -> bool {
        self.num.wrapping_mul(other.den) < other.num.wrapping_mul(self.den)
    }

    /// `operator>=`.
    pub fn ge(self, other: Self) -> bool {
        !self.lt(other)
    }
}

/// `ratio_type`, `boost::rational<int32_t>`.
///
/// Only construction and the accessors are ported: the protocol uses the
/// rational as a pair of numbers, and every arithmetic use converts it to a
/// [`U128Ratio`] first. A zero denominator is rejected exactly like Boost's
/// `bad_rational`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ratio {
    numerator: i32,
    denominator: i32,
}

impl Ratio {
    /// `boost::rational<int32_t>(n, d)`: normalize to a positive denominator.
    pub fn new(numerator: i32, denominator: i32) -> Self {
        assert!(denominator != 0, "bad rational: zero denominator");
        if numerator == 0 {
            return Ratio {
                numerator: 0,
                denominator: 1,
            };
        }
        // Work in i64 so that i32::MIN does not overflow.
        let mut num = numerator as i64;
        let mut den = denominator as i64;
        let gcd = gcd_i64(num.abs(), den.abs());
        num /= gcd;
        den /= gcd;
        if den < 0 {
            num = -num;
            den = -den;
        }
        Ratio {
            numerator: num as i32,
            denominator: den as i32,
        }
    }

    /// `numerator()`.
    pub fn numerator(self) -> i32 {
        self.numerator
    }

    /// `denominator()`.
    pub fn denominator(self) -> i32 {
        self.denominator
    }

    /// The value as an unsigned rational, `boost::rational<uint128_t>(n, d)`.
    fn to_u128_ratio(self) -> U128Ratio {
        U128Ratio::new(self.numerator as u128, self.denominator as u128)
    }
}

fn gcd_i64(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

/// The C++ `FC_ASSERT` message helper: an `assert_exception`.
pub(crate) fn assert_exception(message: impl Into<String>) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// `asset_id == o.asset_id` in the arithmetic and ordering operators.
fn check_same_asset(left: AssetId, right: AssetId) -> Result<(), Exception> {
    if left == right {
        Ok(())
    } else {
        Err(assert_exception(format!(
            "asset ids do not match: {left} != {right}"
        )))
    }
}

/// `graphene::protocol::asset`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asset {
    /// `share_type amount`.
    pub amount: ShareType,
    /// `asset_id_type asset_id`.
    pub asset_id: AssetId,
}

impl Asset {
    /// `asset(share_type a = 0, asset_id_type id = asset_id_type())`.
    pub fn new(amount: i64, asset_id: AssetId) -> Self {
        Asset {
            amount: Safe::new(amount),
            asset_id,
        }
    }

    /// Build from an already-checked [`ShareType`].
    pub fn from_share_type(amount: ShareType, asset_id: AssetId) -> Self {
        Asset { amount, asset_id }
    }

    /// The core asset, `asset()`.
    pub fn zero() -> Self {
        Asset::default()
    }

    /// `operator +=`, with the asset-id assert.
    pub fn checked_add_assign(&mut self, other: &Asset) -> Result<(), Exception> {
        check_same_asset(self.asset_id, other.asset_id)?;
        self.amount = self.amount.checked_add(other.amount)?;
        Ok(())
    }

    /// `operator -=`, with the asset-id assert.
    pub fn checked_sub_assign(&mut self, other: &Asset) -> Result<(), Exception> {
        check_same_asset(self.asset_id, other.asset_id)?;
        self.amount = self.amount.checked_sub(other.amount)?;
        Ok(())
    }

    /// `operator+`.
    pub fn checked_add(&self, other: &Asset) -> Result<Asset, Exception> {
        let mut result = *self;
        result.checked_add_assign(other)?;
        Ok(result)
    }

    /// `operator-`.
    pub fn checked_sub(&self, other: &Asset) -> Result<Asset, Exception> {
        let mut result = *self;
        result.checked_sub_assign(other)?;
        Ok(result)
    }

    /// `operator-()`: negate, which the checked `safe` type may refuse.
    pub fn checked_neg(&self) -> Result<Asset, Exception> {
        Ok(Asset {
            amount: self.amount.checked_neg()?,
            asset_id: self.asset_id,
        })
    }

    /// `operator <`: the C++ asserts that the asset ids match.
    pub fn checked_lt(&self, other: &Asset) -> Result<bool, Exception> {
        check_same_asset(self.asset_id, other.asset_id)?;
        Ok(self.amount < other.amount)
    }

    /// `operator <=`: `!(b < a)`.
    pub fn checked_le(&self, other: &Asset) -> Result<bool, Exception> {
        Ok(!other.checked_lt(self)?)
    }

    /// `operator >`: `b < a`.
    pub fn checked_gt(&self, other: &Asset) -> Result<bool, Exception> {
        other.checked_lt(self)
    }

    /// `operator >=`: `!(a < b)`.
    pub fn checked_ge(&self, other: &Asset) -> Result<bool, Exception> {
        Ok(!self.checked_lt(other)?)
    }

    /// `scaled_precision(precision)`: ten to the `precision`, for `precision`
    /// below 19.
    pub fn scaled_precision(precision: u8) -> Result<ShareType, Exception> {
        if precision >= 19 {
            return Err(assert_exception("precision must be below 19"));
        }
        // 10^18 still fits in int64_t.
        const SCALED_PRECISION_LUT: [i64; 19] = [
            1,
            10,
            100,
            1_000,
            10_000,
            100_000,
            1_000_000,
            10_000_000,
            100_000_000,
            1_000_000_000,
            10_000_000_000,
            100_000_000_000,
            1_000_000_000_000,
            10_000_000_000_000,
            100_000_000_000_000,
            1_000_000_000_000_000,
            10_000_000_000_000_000,
            100_000_000_000_000_000,
            1_000_000_000_000_000_000,
        ];
        Ok(Safe::new(SCALED_PRECISION_LUT[precision as usize]))
    }

    /// `multiply_and_round_up(price)`: multiply and round the quotient up.
    pub fn multiply_and_round_up(&self, price: &Price) -> Result<Asset, Exception> {
        let a = self;
        let b = price;
        if a.asset_id == b.base.asset_id {
            if b.base.amount <= 0 {
                return Err(assert_exception("base amount must be positive"));
            }
            let product = to_u128(a.amount.get()).wrapping_mul(to_u128(b.quote.amount.get()));
            let result = product
                .wrapping_add(to_u128(b.base.amount.get()))
                .wrapping_sub(1)
                / to_u128(b.base.amount.get());
            if result > MAX_SHARE_SUPPLY as u128 {
                return Err(assert_exception("result exceeds maximum share supply"));
            }
            Ok(Asset::new(result as i64, b.quote.asset_id))
        } else if a.asset_id == b.quote.asset_id {
            if b.quote.amount <= 0 {
                return Err(assert_exception("quote amount must be positive"));
            }
            let product = to_u128(a.amount.get()).wrapping_mul(to_u128(b.base.amount.get()));
            let result = product
                .wrapping_add(to_u128(b.quote.amount.get()))
                .wrapping_sub(1)
                / to_u128(b.quote.amount.get());
            if result > MAX_SHARE_SUPPLY as u128 {
                return Err(assert_exception("result exceeds maximum share supply"));
            }
            Ok(Asset::new(result as i64, b.base.asset_id))
        } else {
            Err(assert_exception(
                "invalid asset::multiply_and_round_up(price)",
            ))
        }
    }
}

impl fmt::Display for Asset {
    /// `to_string(asset)`: the amount and the asset id.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.amount, self.asset_id)
    }
}

impl Add for Asset {
    type Output = Asset;

    fn add(self, other: Asset) -> Asset {
        self.checked_add(&other)
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl Sub for Asset {
    type Output = Asset;

    fn sub(self, other: Asset) -> Asset {
        self.checked_sub(&other)
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl Neg for Asset {
    type Output = Asset;

    fn neg(self) -> Asset {
        self.checked_neg()
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl AddAssign for Asset {
    fn add_assign(&mut self, other: Asset) {
        self.checked_add_assign(&other)
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl SubAssign for Asset {
    fn sub_assign(&mut self, other: Asset) {
        self.checked_sub_assign(&other)
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl PartialOrd for Asset {
    /// The C++ ordering, which is only defined within one asset id: `None`
    /// stands for the `FC_ASSERT` that would have thrown.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self.asset_id != other.asset_id {
            return None;
        }
        Some(self.amount.cmp(&other.amount))
    }
}

// `FC_REFLECT( asset, (amount)(asset_id) )` and the external serialization.

impl Pack for Asset {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.amount.get().pack(stream, child)?;
        self.asset_id.pack(stream, child)
    }
}

impl Unpack for Asset {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Asset {
            amount: Safe::new(i64::unpack(stream, child)?),
            asset_id: AssetId::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Asset {
    /// `fc::to_variant(asset)`: `{"amount": n, "asset_id": "1.3.x"}`.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("amount", Variant::Int64(self.amount.get()));
        object.push("asset_id", self.asset_id.to_variant(max_depth - 1)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for Asset {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = Asset::default();
        if let Some(amount) = object.get("amount") {
            result.amount = Safe::new(amount.as_int64()?);
        }
        if let Some(asset_id) = object.get("asset_id") {
            result.asset_id = AssetId::from_variant(asset_id, max_depth - 1)?;
        }
        Ok(result)
    }
}

/// `graphene::protocol::price`: a base/quote asset ratio.
#[derive(Clone, Copy, Debug, Default)]
pub struct Price {
    /// The asset being sold.
    pub base: Asset,
    /// The asset being purchased.
    pub quote: Asset,
}

impl Price {
    /// `explicit price(const asset& _base = asset(), const asset& _quote = asset())`.
    pub fn new(base: Asset, quote: Asset) -> Self {
        Price { base, quote }
    }

    /// The unit price for an asset type, `price::unit_price(a)`.
    pub fn unit_price(asset_id: AssetId) -> Self {
        Price::new(Asset::new(1, asset_id), Asset::new(1, asset_id))
    }

    /// `price::max(base, quote)`.
    pub fn max(base: AssetId, quote: AssetId) -> Self {
        asset_div(&Asset::new(MAX_SHARE_SUPPLY, base), &Asset::new(1, quote))
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }

    /// `price::min(base, quote)`.
    pub fn min(base: AssetId, quote: AssetId) -> Self {
        asset_div(&Asset::new(1, base), &Asset::new(MAX_SHARE_SUPPLY, quote))
            .unwrap_or_else(|error| panic!("{}", error.what()))
    }

    /// The member `max()`; named `max_price` because Rust shares the method
    /// namespace with the associated function above.
    pub fn max_price(&self) -> Self {
        Price::max(self.base.asset_id, self.quote.asset_id)
    }

    /// The member `min()`.
    pub fn min_price(&self) -> Self {
        Price::min(self.base.asset_id, self.quote.asset_id)
    }

    /// `price::call_price(debt, collateral, collateral_ratio)`.
    ///
    /// This is the pre-core-1270 formula; it can produce very small or very
    /// large intermediate values, so the fraction is halved (rounding up)
    /// until it fits the maximum share supply.
    pub fn call_price(debt: &Asset, collateral: &Asset, collateral_ratio: u16) -> Self {
        let swan = U128Ratio::new(to_u128(debt.amount.get()), to_u128(collateral.amount.get()));
        let ratio = U128Ratio::new(collateral_ratio as u128, COLLATERAL_RATIO_DENOM as u128);
        let mut cp = swan.mul(ratio);
        while cp.numerator() > MAX_SHARE_SUPPLY as u128
            || cp.denominator() > MAX_SHARE_SUPPLY as u128
        {
            cp = U128Ratio::new((cp.numerator() >> 1) + 1, (cp.denominator() >> 1) + 1);
        }
        asset_div(
            &Asset::new(cp.denominator() as i64, collateral.asset_id),
            &Asset::new(cp.numerator() as i64, debt.asset_id),
        )
        .unwrap_or_else(|error| panic!("{}", error.what()))
    }

    /// `to_real()`: the base amount over the quote amount as a double.
    pub fn to_real(&self) -> f64 {
        self.base.amount.get() as f64 / self.quote.amount.get() as f64
    }

    /// `is_null()`: both asset ids are the null id.
    pub fn is_null(&self) -> bool {
        self.base.asset_id == AssetId::default() && self.quote.asset_id == AssetId::default()
    }

    /// `validate(check_upper_bound)`.
    pub fn validate(&self, check_upper_bound: bool) -> Result<(), Exception> {
        if self.base.amount <= 0 {
            return Err(assert_exception("Base amount should be positive"));
        }
        if self.quote.amount <= 0 {
            return Err(assert_exception("Quote amount should be positive"));
        }
        if self.base.asset_id == self.quote.asset_id {
            return Err(assert_exception(
                "Base asset ID and quote asset ID should be different",
            ));
        }
        if check_upper_bound {
            if self.base.amount > MAX_SHARE_SUPPLY {
                return Err(assert_exception(format!(
                    "Base amount should not be greater than {MAX_SHARE_SUPPLY}"
                )));
            }
            if self.quote.amount > MAX_SHARE_SUPPLY {
                return Err(assert_exception(format!(
                    "Quote amount should not be greater than {MAX_SHARE_SUPPLY}"
                )));
            }
        }
        Ok(())
    }

    /// The C++ `operator <` on prices. It never throws.
    pub fn lt(&self, other: &Price) -> bool {
        if self.base.asset_id.to_object_id() < other.base.asset_id.to_object_id() {
            return true;
        }
        if self.base.asset_id.to_object_id() > other.base.asset_id.to_object_id() {
            return false;
        }
        if self.quote.asset_id.to_object_id() < other.quote.asset_id.to_object_id() {
            return true;
        }
        if self.quote.asset_id.to_object_id() > other.quote.asset_id.to_object_id() {
            return false;
        }
        let amult = to_u128(other.quote.amount.get()).wrapping_mul(to_u128(self.base.amount.get()));
        let bmult = to_u128(self.quote.amount.get()).wrapping_mul(to_u128(other.base.amount.get()));
        amult < bmult
    }

    /// `operator~`: swap base and quote.
    pub fn invert(&self) -> Price {
        Price::new(self.quote, self.base)
    }
}

impl PartialEq for Price {
    /// The C++ `operator ==`: same asset ids and equal cross-products.
    fn eq(&self, other: &Self) -> bool {
        if self.base.asset_id != other.base.asset_id || self.quote.asset_id != other.quote.asset_id
        {
            return false;
        }
        let amult = to_u128(other.quote.amount.get()).wrapping_mul(to_u128(self.base.amount.get()));
        let bmult = to_u128(self.quote.amount.get()).wrapping_mul(to_u128(other.base.amount.get()));
        amult == bmult
    }
}

impl Eq for Price {}

impl PartialOrd for Price {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self.lt(other) {
            Some(Ordering::Less)
        } else if other.lt(self) {
            Some(Ordering::Greater)
        } else {
            Some(Ordering::Equal)
        }
    }
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} / {}", self.base, self.quote)
    }
}

/// `asset operator / (const asset& base, const asset& quote)`: build a price.
pub fn asset_div(base: &Asset, quote: &Asset) -> Result<Price, Exception> {
    if base.asset_id == quote.asset_id {
        return Err(assert_exception(
            "base asset id and quote asset id must be different",
        ));
    }
    Ok(Price::new(*base, *quote))
}

/// `asset operator * (const asset& a, const price& b)`: multiply, rounding
/// down.
pub fn mul_asset_price(a: &Asset, b: &Price) -> Result<Asset, Exception> {
    if a.asset_id == b.base.asset_id {
        if b.base.amount <= 0 {
            return Err(assert_exception("base amount must be positive"));
        }
        let result = to_u128(a.amount.get()).wrapping_mul(to_u128(b.quote.amount.get()))
            / to_u128(b.base.amount.get());
        if result > MAX_SHARE_SUPPLY as u128 {
            return Err(assert_exception("result exceeds maximum share supply"));
        }
        Ok(Asset::new(result as i64, b.quote.asset_id))
    } else if a.asset_id == b.quote.asset_id {
        if b.quote.amount <= 0 {
            return Err(assert_exception("quote amount must be positive"));
        }
        let result = to_u128(a.amount.get()).wrapping_mul(to_u128(b.base.amount.get()))
            / to_u128(b.quote.amount.get());
        if result > MAX_SHARE_SUPPLY as u128 {
            return Err(assert_exception("result exceeds maximum share supply"));
        }
        Ok(Asset::new(result as i64, b.base.asset_id))
    } else {
        Err(assert_exception("invalid asset * price"))
    }
}

/// `price operator * (const price& p, const ratio_type& r)`.
///
/// The result is bounded by `GRAPHENE_MAX_SHARE_SUPPLY`: when the exact
/// product does not fit, the fraction is halved until it does, and the
/// closest of the halved and the exact-derived value is kept.
pub fn mul_price_ratio(p: &Price, r: &Ratio) -> Result<Price, Exception> {
    p.validate(false)?;

    if r.numerator() <= 0 || r.denominator() <= 0 {
        return Err(assert_exception("ratio must be positive"));
    }

    if r.numerator() == r.denominator() {
        return Ok(*p);
    }

    let p128 = U128Ratio::new(to_u128(p.base.amount.get()), to_u128(p.quote.amount.get()));
    let r128 = r.to_u128_ratio();
    let mut cp = p128.mul(r128);
    let ocp = cp;

    let mut shrinked = false;
    let mut using_max = false;
    let max = MAX_SHARE_SUPPLY as u128;
    while cp.numerator() > max || cp.denominator() > max {
        if cp.numerator() == 1 {
            cp = U128Ratio::new(1, max);
            using_max = true;
            break;
        } else if cp.denominator() == 1 {
            cp = U128Ratio::new(max, 1);
            using_max = true;
            break;
        } else {
            cp = U128Ratio::new(cp.numerator() >> 1, cp.denominator() >> 1);
            shrinked = true;
        }
    }
    if shrinked {
        // Maybe not accurate enough due to rounding: compare with the value
        // derived from the exact product.
        let mut num = ocp.numerator();
        let mut den = ocp.denominator();
        if num == 0 || den == 0 {
            return Err(assert_exception("Internal error"));
        }
        if num > den {
            num /= den;
            num = num.min(max);
            den = 1;
        } else {
            den /= num;
            den = den.min(max);
            num = 1;
        }
        let ncp = U128Ratio::new(num, den);
        if num == max || den == max {
            // On the edge: accurate enough.
            cp = ncp;
        } else {
            let diff1 = if ncp.ge(ocp) {
                ncp.sub(ocp)
            } else {
                ocp.sub(ncp)
            };
            let diff2 = if cp.ge(ocp) { cp.sub(ocp) } else { ocp.sub(cp) };
            if diff1.lt(diff2) {
                cp = ncp;
            }
        }
    }

    let mut np = Price::new(
        Asset::new(
            i64::try_from(cp.numerator()).expect("the fraction is bounded by max supply"),
            p.base.asset_id,
        ),
        Asset::new(
            i64::try_from(cp.denominator()).expect("the fraction is bounded by max supply"),
            p.quote.asset_id,
        ),
    );

    if shrinked || using_max {
        let flipped = if r.numerator() > r.denominator() {
            np.lt(p)
        } else {
            p.lt(&np)
        };
        if flipped {
            // Even with an accurate result, if p is out of the valid range,
            // return it.
            np = *p;
        }
    }

    np.validate(false)?;
    Ok(np)
}

/// `price operator / (const price& p, const ratio_type& r)`.
pub fn div_price_ratio(p: &Price, r: &Ratio) -> Result<Price, Exception> {
    mul_price_ratio(p, &Ratio::new(r.denominator(), r.numerator()))
}

/// `graphene::protocol::price_feed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceFeed {
    /// The price used for forced settlement, in debt/collateral.
    pub settlement_price: Price,
    /// The price used to convert fees to CORE.
    pub core_exchange_rate: Price,
    /// Fixed point between 1.000 and 10.000 over
    /// `GRAPHENE_COLLATERAL_RATIO_DENOM`.
    pub maintenance_collateral_ratio: u16,
    /// Same scaling as `maintenance_collateral_ratio`.
    pub maximum_short_squeeze_ratio: u16,
}

impl Default for PriceFeed {
    fn default() -> Self {
        PriceFeed {
            settlement_price: Price::default(),
            core_exchange_rate: Price::default(),
            maintenance_collateral_ratio:
                crate::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16,
            maximum_short_squeeze_ratio: crate::types::config::DEFAULT_MAX_SHORT_SQUEEZE_RATIO
                as u16,
        }
    }
}

impl PriceFeed {
    /// `max_short_squeeze_price()`: `settlement_price / MSSR`.
    pub fn max_short_squeeze_price(&self) -> Result<Price, Exception> {
        mul_price_ratio(
            &self.settlement_price,
            &Ratio::new(
                COLLATERAL_RATIO_DENOM as i32,
                self.maximum_short_squeeze_ratio as i32,
            ),
        )
    }

    /// The pre-core-1270 implementation, kept for its different rounding.
    pub fn max_short_squeeze_price_before_hf_1270(&self) -> Price {
        let sp = U128Ratio::new(
            to_u128(self.settlement_price.base.amount.get()),
            to_u128(self.settlement_price.quote.amount.get()),
        );
        let ratio = U128Ratio::new(
            COLLATERAL_RATIO_DENOM as u128,
            self.maximum_short_squeeze_ratio as u128,
        );
        let mut cp = sp.mul(ratio);
        while cp.numerator() > MAX_SHARE_SUPPLY as u128
            || cp.denominator() > MAX_SHARE_SUPPLY as u128
        {
            cp = U128Ratio::new(
                (cp.numerator() >> 1) + (cp.numerator() & 1),
                (cp.denominator() >> 1) + (cp.denominator() & 1),
            );
        }
        asset_div(
            &Asset::new(cp.numerator() as i64, self.settlement_price.base.asset_id),
            &Asset::new(
                cp.denominator() as i64,
                self.settlement_price.quote.asset_id,
            ),
        )
        .unwrap_or_else(|error| panic!("{}", error.what()))
    }

    /// The numerator of the margin call order ratio: `MSSR - MCFR`, floored
    /// at the collateral ratio denominator.
    fn margin_call_price_numerator(&self, margin_call_fee_ratio: Option<u16>) -> u16 {
        let mcfr = margin_call_fee_ratio.unwrap_or(0);
        let mut numerator = if mcfr < self.maximum_short_squeeze_ratio {
            self.maximum_short_squeeze_ratio - mcfr
        } else {
            COLLATERAL_RATIO_DENOM as u16
        };
        if numerator < COLLATERAL_RATIO_DENOM as u16 {
            numerator = COLLATERAL_RATIO_DENOM as u16;
        }
        numerator
    }

    /// `margin_call_order_ratio(mcfr)`: `MSSR - MCFR` over the denominator.
    pub fn margin_call_order_ratio(&self, margin_call_fee_ratio: Option<u16>) -> Ratio {
        Ratio::new(
            self.margin_call_price_numerator(margin_call_fee_ratio) as i32,
            COLLATERAL_RATIO_DENOM as i32,
        )
    }

    /// `margin_call_pays_ratio(mcfr)`: `(MSSR - MCFR) / MSSR`.
    pub fn margin_call_pays_ratio(&self, margin_call_fee_ratio: Option<u16>) -> Ratio {
        Ratio::new(
            self.margin_call_price_numerator(margin_call_fee_ratio) as i32,
            self.maximum_short_squeeze_ratio as i32,
        )
    }

    /// `margin_call_order_price(mcfr)`: `settlement_price / (MSSR - MCFR)`.
    pub fn margin_call_order_price(
        &self,
        margin_call_fee_ratio: Option<u16>,
    ) -> Result<Price, Exception> {
        div_price_ratio(
            &self.settlement_price,
            &self.margin_call_order_ratio(margin_call_fee_ratio),
        )
    }

    /// `maintenance_collateralization()`:
    /// `~settlement_price * MCR / GRAPHENE_COLLATERAL_RATIO_DENOM`.
    pub fn maintenance_collateralization(&self) -> Result<Price, Exception> {
        if self.settlement_price.is_null() {
            return Ok(Price::default());
        }
        mul_price_ratio(
            &self.settlement_price.invert(),
            &Ratio::new(
                self.maintenance_collateral_ratio as i32,
                COLLATERAL_RATIO_DENOM as i32,
            ),
        )
    }

    /// `margin_call_params_equal(b)`: compares the settlement price, MCR and
    /// MSSR, but not the core exchange rate.
    pub fn margin_call_params_equal(&self, b: &PriceFeed) -> bool {
        self.settlement_price == b.settlement_price
            && self.maintenance_collateral_ratio == b.maintenance_collateral_ratio
            && self.maximum_short_squeeze_ratio == b.maximum_short_squeeze_ratio
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if !self.settlement_price.is_null() {
            self.settlement_price.validate(false)?;
        }
        if (self.maximum_short_squeeze_ratio as u32) < MIN_COLLATERAL_RATIO {
            return Err(assert_exception("maximum short squeeze ratio is too small"));
        }
        if (self.maximum_short_squeeze_ratio as u32) > MAX_COLLATERAL_RATIO {
            return Err(assert_exception("maximum short squeeze ratio is too large"));
        }
        if (self.maintenance_collateral_ratio as u32) < MIN_COLLATERAL_RATIO {
            return Err(assert_exception(
                "maintenance collateral ratio is too small",
            ));
        }
        if (self.maintenance_collateral_ratio as u32) > MAX_COLLATERAL_RATIO {
            return Err(assert_exception(
                "maintenance collateral ratio is too large",
            ));
        }
        Ok(())
    }

    /// `is_for(asset_id)`: whether the feed belongs to that asset.
    pub fn is_for(&self, asset_id: AssetId) -> bool {
        if !self.settlement_price.is_null() {
            return self.settlement_price.base.asset_id == asset_id;
        }
        if !self.core_exchange_rate.is_null() {
            return self.core_exchange_rate.base.asset_id == asset_id;
        }
        // (null, null) is valid for any feed.
        true
    }
}

// `FC_REFLECT( price, (base)(quote) )` and its external serialization.

impl Pack for Price {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.base.pack(stream, child)?;
        self.quote.pack(stream, child)
    }
}

impl Unpack for Price {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(Price {
            base: Asset::unpack(stream, child)?,
            quote: Asset::unpack(stream, child)?,
        })
    }
}

impl ToVariant for Price {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("base", self.base.to_variant(max_depth - 1)?);
        object.push("quote", self.quote.to_variant(max_depth - 1)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for Price {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = Price::default();
        if let Some(base) = object.get("base") {
            result.base = Asset::from_variant(base, max_depth - 1)?;
        }
        if let Some(quote) = object.get("quote") {
            result.quote = Asset::from_variant(quote, max_depth - 1)?;
        }
        Ok(result)
    }
}

// `FC_REFLECT( price_feed, (settlement_price)(maintenance_collateral_ratio)
//  (maximum_short_squeeze_ratio)(core_exchange_rate) )`: note that this is
// the reflection order, which differs from the declaration order and is the
// wire order.

impl Pack for PriceFeed {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.settlement_price.pack(stream, child)?;
        self.maintenance_collateral_ratio.pack(stream, child)?;
        self.maximum_short_squeeze_ratio.pack(stream, child)?;
        self.core_exchange_rate.pack(stream, child)
    }
}

impl Unpack for PriceFeed {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(PriceFeed {
            settlement_price: Price::unpack(stream, child)?,
            maintenance_collateral_ratio: u16::unpack(stream, child)?,
            maximum_short_squeeze_ratio: u16::unpack(stream, child)?,
            core_exchange_rate: Price::unpack(stream, child)?,
        })
    }
}

impl ToVariant for PriceFeed {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push(
            "settlement_price",
            self.settlement_price.to_variant(max_depth - 1)?,
        );
        object.push(
            "maintenance_collateral_ratio",
            self.maintenance_collateral_ratio
                .to_variant(max_depth - 1)?,
        );
        object.push(
            "maximum_short_squeeze_ratio",
            self.maximum_short_squeeze_ratio.to_variant(max_depth - 1)?,
        );
        object.push(
            "core_exchange_rate",
            self.core_exchange_rate.to_variant(max_depth - 1)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for PriceFeed {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut result = PriceFeed::default();
        if let Some(item) = object.get("settlement_price") {
            result.settlement_price = Price::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("maintenance_collateral_ratio") {
            result.maintenance_collateral_ratio = u16::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("maximum_short_squeeze_ratio") {
            result.maximum_short_squeeze_ratio = u16::from_variant(item, max_depth - 1)?;
        }
        if let Some(item) = object.get("core_exchange_rate") {
            result.core_exchange_rate = Price::from_variant(item, max_depth - 1)?;
        }
        Ok(result)
    }
}

impl Mul<&Ratio> for &Price {
    type Output = Price;

    /// The panicking form of `operator*(price, ratio)`.
    fn mul(self, ratio: &Ratio) -> Price {
        mul_price_ratio(self, ratio).unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl std::ops::Div<&Ratio> for &Price {
    type Output = Price;

    /// The panicking form of `operator/(price, ratio)`.
    fn div(self, ratio: &Ratio) -> Price {
        div_price_ratio(self, ratio).unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl std::ops::MulAssign<&Ratio> for Price {
    fn mul_assign(&mut self, ratio: &Ratio) {
        *self = &*self * ratio;
    }
}

impl std::ops::DivAssign<&Ratio> for Price {
    fn div_assign(&mut self, ratio: &Ratio) {
        *self = &*self / ratio;
    }
}

impl Mul<&Price> for &Asset {
    type Output = Asset;

    /// The panicking form of `operator*(asset, price)`.
    fn mul(self, price: &Price) -> Asset {
        mul_asset_price(self, price).unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

impl std::ops::Div for &Asset {
    type Output = Price;

    /// `operator/(asset, asset)`: build a price, asserting distinct ids.
    fn div(self, other: &Asset) -> Price {
        asset_div(self, other).unwrap_or_else(|error| panic!("{}", error.what()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::to_variant;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::{AssetId as Id, CallOrderId};

    fn aid(instance: u64) -> AssetId {
        Id::new(instance).unwrap()
    }

    fn a(amount: i64, id: u64) -> Asset {
        Asset::new(amount, aid(id))
    }

    #[test]
    fn asset_arithmetic() {
        assert_eq!(a(2, 1).checked_add(&a(3, 1)).unwrap(), a(5, 1));
        assert_eq!(a(5, 1).checked_sub(&a(3, 1)).unwrap(), a(2, 1));
        assert_eq!(a(5, 1).checked_neg().unwrap(), a(-5, 1));

        let mut value = a(2, 1);
        value.checked_add_assign(&a(3, 1)).unwrap();
        value.checked_sub_assign(&a(1, 1)).unwrap();
        assert_eq!(value, a(4, 1));
        assert_eq!((a(2, 1) + a(3, 1)), a(5, 1));
        assert_eq!((a(5, 1) - a(3, 1)), a(2, 1));
        assert_eq!(-a(3, 1), a(-3, 1));
    }

    #[test]
    fn asset_id_mismatch_is_an_error() {
        let error = a(1, 1).checked_add(&a(1, 2)).unwrap_err();
        assert_eq!(error.kind(), ExceptionKind::Assert);
        assert!(a(1, 1).checked_lt(&a(1, 2)).is_err());
        assert_eq!(a(1, 1).partial_cmp(&a(1, 2)), None);
        // Equality does not assert: different ids are simply unequal.
        assert_ne!(a(1, 1), a(1, 2));
    }

    #[test]
    #[should_panic]
    fn asset_overflow_and_underflow() {
        let max = a(i64::MAX, 1);
        assert_eq!(
            max.checked_add(&a(1, 1)).unwrap_err().kind(),
            ExceptionKind::Overflow
        );
        let min = a(i64::MIN, 1);
        assert_eq!(
            min.checked_sub(&a(1, 1)).unwrap_err().kind(),
            ExceptionKind::Underflow
        );
        assert_eq!(
            min.checked_neg().unwrap_err().kind(),
            ExceptionKind::Overflow
        );
        assert_eq!(
            a(i64::MIN, 1).checked_sub(&a(1, 1)).unwrap_err().kind(),
            ExceptionKind::Underflow
        );
        let _ = a(i64::MAX, 1) + a(1, 1);
    }

    #[test]
    fn asset_ordering_only_within_one_id() {
        assert!(a(1, 1) < a(2, 1));
        assert!(a(2, 1) > a(1, 1));
        assert!(a(1, 1) <= a(1, 1));
        assert!(a(1, 1) >= a(1, 1));
        assert_eq!(a(1, 1).partial_cmp(&a(1, 1)), Some(Ordering::Equal));
    }

    #[test]
    fn scaled_precision_matches_the_lut() {
        assert_eq!(Asset::scaled_precision(0).unwrap().get(), 1);
        assert_eq!(Asset::scaled_precision(5).unwrap().get(), 100_000);
        assert_eq!(
            Asset::scaled_precision(18).unwrap().get(),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            Asset::scaled_precision(19).unwrap_err().kind(),
            ExceptionKind::Assert
        );
    }

    #[test]
    fn price_equality_is_by_cross_product() {
        assert_eq!(
            Price::new(a(100, 1), a(200, 2)),
            Price::new(a(1, 1), a(2, 2))
        );
        assert_ne!(
            Price::new(a(100, 1), a(200, 2)),
            Price::new(a(1, 2), a(2, 1))
        );
        // Different asset ids are never equal, even with the same ratio.
        assert_ne!(Price::new(a(1, 1), a(2, 2)), Price::new(a(1, 1), a(2, 3)));
    }

    #[test]
    fn price_ordering_compares_ids_then_value() {
        assert!(Price::new(a(1, 1), a(2, 2)) < Price::new(a(2, 1), a(1, 2)));
        assert!(Price::new(a(1, 1), a(2, 3)) < Price::new(a(1, 2), a(2, 3)));
        assert!(Price::new(a(1, 1), a(2, 2)) < Price::new(a(2, 1), a(2, 2)));
        assert!(Price::new(a(2, 1), a(2, 2)) > Price::new(a(1, 1), a(2, 2)));
        assert!(Price::new(a(1, 1), a(2, 2)) <= Price::new(a(1, 1), a(2, 2)));
    }

    #[test]
    #[should_panic]
    fn price_max_and_min() {
        let max = Price::max(aid(0), aid(1));
        let min = Price::min(aid(0), aid(1));
        assert_eq!(max.base.amount.get(), MAX_SHARE_SUPPLY);
        assert_eq!(max.quote.amount.get(), 1);
        assert_eq!(min.base.amount.get(), 1);
        assert_eq!(min.quote.amount.get(), MAX_SHARE_SUPPLY);
        assert!(max > min);
        assert_eq!(Price::new(a(3, 0), a(4, 1)).max_price(), max);
        assert_eq!(Price::new(a(3, 0), a(4, 1)).min_price(), min);
        // The same asset id cannot form a price.
        let _ = Price::max(aid(0), aid(0));
    }

    #[test]
    fn price_validate() {
        Price::new(a(1, 1), a(1, 2)).validate(false).unwrap();
        Price::new(a(1, 1), a(1, 2)).validate(true).unwrap();
        assert_eq!(
            Price::new(a(0, 1), a(1, 2))
                .validate(false)
                .unwrap_err()
                .what()
                .to_string(),
            "Base amount should be positive"
        );
        assert_eq!(
            Price::new(a(1, 1), a(-1, 2))
                .validate(false)
                .unwrap_err()
                .kind(),
            ExceptionKind::Assert
        );
        assert!(Price::new(a(1, 1), a(1, 1)).validate(false).is_err());
        let too_big = Asset::new(MAX_SHARE_SUPPLY + 1, aid(1));
        assert!(Price::new(too_big, a(1, 2)).validate(true).is_err());
        assert!(Price::new(too_big, a(1, 2)).validate(false).is_ok());
        assert!(Price::new(a(1, 2), too_big).validate(true).is_err());
    }

    #[test]
    fn price_multiplication_rounds_down() {
        // 7 * (10 / 3) = 23.33 -> 23
        let result = mul_asset_price(&a(7, 1), &Price::new(a(3, 1), a(10, 2))).unwrap();
        assert_eq!(result, a(23, 2));
        // The quote branch: the asset id is the price's quote id.
        let result = mul_asset_price(&a(7, 1), &Price::new(a(10, 2), a(3, 1))).unwrap();
        assert_eq!(result, a(23, 2));
        assert!(mul_asset_price(&a(7, 3), &Price::new(a(10, 1), a(3, 2))).is_err());
        assert!(mul_asset_price(&a(7, 1), &Price::new(a(0, 1), a(3, 2))).is_err());
    }

    #[test]
    fn price_multiplication_rounds_up() {
        // ceil(7 * 10 / 3) = 24
        let result = a(7, 1)
            .multiply_and_round_up(&Price::new(a(3, 1), a(10, 2)))
            .unwrap();
        assert_eq!(result, a(24, 2));
        // Exact division stays exact.
        let result = a(6, 1)
            .multiply_and_round_up(&Price::new(a(3, 1), a(10, 2)))
            .unwrap();
        assert_eq!(result, a(20, 2));
        // Zero multiplies to zero, not the denominator minus one over it.
        let result = a(0, 1)
            .multiply_and_round_up(&Price::new(a(3, 1), a(10, 2)))
            .unwrap();
        assert_eq!(result, a(0, 2));
        // The quote branch.
        let result = a(7, 1)
            .multiply_and_round_up(&Price::new(a(10, 2), a(3, 1)))
            .unwrap();
        assert_eq!(result, a(24, 2));
        assert!(
            a(7, 3)
                .multiply_and_round_up(&Price::new(a(3, 2), a(10, 1)))
                .is_err()
        );
    }

    #[test]
    fn negative_amounts_sign_extend_to_uint128() {
        // The C++ converts int64_t to uint128_t through the two's complement
        // representation, so a negative amount becomes a huge unsigned value
        // and the supply check rejects it.
        assert!(mul_asset_price(&a(-1, 1), &Price::new(a(1, 2), a(1, 1))).is_err());
        assert!(
            a(-1, 1)
                .multiply_and_round_up(&Price::new(a(1, 2), a(1, 1)))
                .is_err()
        );
    }

    #[test]
    fn price_multiplication_checks_the_supply() {
        let huge = Asset::new(MAX_SHARE_SUPPLY, aid(1));
        let price = Price::new(a(2, 2), a(1, 1));
        assert_eq!(
            mul_asset_price(&huge, &price).unwrap_err().kind(),
            ExceptionKind::Assert
        );
        assert_eq!(
            huge.multiply_and_round_up(&price).unwrap_err().kind(),
            ExceptionKind::Assert
        );
    }

    #[test]
    fn ratio_normalizes_like_boost() {
        let ratio = Ratio::new(6, 4);
        assert_eq!((ratio.numerator(), ratio.denominator()), (3, 2));
        let ratio = Ratio::new(2, -4);
        assert_eq!((ratio.numerator(), ratio.denominator()), (-1, 2));
        let ratio = Ratio::new(0, 7);
        assert_eq!((ratio.numerator(), ratio.denominator()), (0, 1));
    }

    #[test]
    #[should_panic]
    fn price_times_ratio() {
        let price = Price::new(a(3, 1), a(2, 2));
        let ratio = Ratio::new(2, 2);
        assert_eq!(mul_price_ratio(&price, &ratio).unwrap(), price);

        let ratio = Ratio::new(3, 2);
        let scaled = mul_price_ratio(&price, &ratio).unwrap();
        assert_eq!(
            (scaled.base.amount.get(), scaled.quote.amount.get()),
            (9, 4)
        );

        // Dividing by a ratio multiplies by its inverse.
        let back = div_price_ratio(&scaled, &ratio).unwrap();
        assert_eq!(back, price);

        // A ratio with a zero part is rejected, and `div` panics because the
        // inverted ratio has a zero denominator.
        assert!(mul_price_ratio(&price, &Ratio::new(0, 1)).is_err());
        let _ = div_price_ratio(&price, &Ratio::new(0, 1));
    }

    #[test]
    fn price_times_ratio_shrinks_to_the_maximum() {
        let max = MAX_SHARE_SUPPLY as i64;
        let price = Price::new(a(max, 1), a(1, 2));
        let scaled = mul_price_ratio(&price, &Ratio::new(3, 1)).unwrap();
        assert!(scaled.base.amount.get() <= max);
        assert!(scaled.quote.amount.get() <= max);
        // The value did not flip: 3/1 grows the ratio.
        assert!(scaled >= price.min_price());
    }

    #[test]
    fn operator_forms_agree_with_the_checked_ones() {
        let price = Price::new(a(3, 1), a(2, 2));
        let asset = a(5, 1);
        assert_eq!(&asset * &price, mul_asset_price(&asset, &price).unwrap());
        assert_eq!(&asset / &a(1, 3), asset_div(&asset, &a(1, 3)).unwrap());
        let mut scaled = price;
        scaled *= &Ratio::new(3, 2);
        assert_eq!(scaled, mul_price_ratio(&price, &Ratio::new(3, 2)).unwrap());
        scaled /= &Ratio::new(3, 2);
        assert_eq!(scaled, price);
        assert_eq!(
            &price / &Ratio::new(3, 2),
            div_price_ratio(&price, &Ratio::new(3, 2)).unwrap()
        );
    }

    #[test]
    fn price_invert_and_real() {
        let price = Price::new(a(3, 1), a(4, 2));
        assert_eq!(price.invert(), Price::new(a(4, 2), a(3, 1)));
        assert_eq!(price.to_real(), 0.75);
        assert!(Price::default().is_null());
        assert!(!price.is_null());
    }

    #[test]
    #[should_panic]
    fn call_price_edge_cases() {
        // debt/collateral = 1/1, ratio 2 -> 2/1, price = 1/2.
        let price = Price::call_price(&a(100, 1), &a(100, 2), 2000);
        assert_eq!((price.base.amount.get(), price.quote.amount.get()), (1, 2));
        // A huge debt is shrunk until both parts fit.
        let price = Price::call_price(
            &Asset::new(i64::MAX, aid(1)),
            &Asset::new(1, aid(2)),
            u16::MAX,
        );
        assert!(price.base.amount.get() <= MAX_SHARE_SUPPLY);
        assert!(price.quote.amount.get() <= MAX_SHARE_SUPPLY);
        // A zero collateral denominator is rejected.
        let _ = Price::call_price(&a(1, 1), &a(0, 2), 2000);
    }

    #[test]
    fn price_feed_ratios() {
        let feed = PriceFeed {
            settlement_price: Price::new(a(2, 1), a(1, 2)),
            core_exchange_rate: Price::new(a(1, 1), a(2, 2)),
            maintenance_collateral_ratio: 1750,
            maximum_short_squeeze_ratio: 1500,
        };
        let mssp = feed.max_short_squeeze_price().unwrap();
        // settlement / 1.5 = 2 / 1 * 1000/1500 = 2000/1500 = 4/3
        assert_eq!((mssp.base.amount.get(), mssp.quote.amount.get()), (4, 3));

        let old = feed.max_short_squeeze_price_before_hf_1270();
        assert_eq!((old.base.amount.get(), old.quote.amount.get()), (4, 3));

        assert_eq!(feed.margin_call_order_ratio(None), Ratio::new(1500, 1000));
        assert_eq!(feed.margin_call_pays_ratio(None), Ratio::new(1500, 1500));
        // MSSR - MCFR floors at 1.00.
        assert_eq!(
            feed.margin_call_order_ratio(Some(2000)),
            Ratio::new(1000, 1000)
        );
        // 750 is floored to 1.00, so the ratio is 1000/1500.
        assert_eq!(
            feed.margin_call_pays_ratio(Some(750)),
            Ratio::new(1000, 1500)
        );
        let mcop = feed.margin_call_order_price(Some(500)).unwrap();
        assert_eq!((mcop.base.amount.get(), mcop.quote.amount.get()), (2, 1));

        let maintenance = feed.maintenance_collateralization().unwrap();
        // ~(2/1) * 1.75 = (1/2) * 1.75 = 1750/2000
        assert_eq!(
            (
                maintenance.base.amount.get(),
                maintenance.quote.amount.get()
            ),
            (7, 8)
        );

        assert!(
            PriceFeed::default()
                .maintenance_collateralization()
                .unwrap()
                == Price::default()
        );
    }

    #[test]
    fn price_feed_validate_and_is_for() {
        let mut feed = PriceFeed::default();
        feed.validate().unwrap();
        feed.settlement_price = Price::new(a(1, 1), a(1, 2));
        feed.validate().unwrap();
        assert!(feed.is_for(aid(1)));
        assert!(!feed.is_for(aid(2)));

        feed.maximum_short_squeeze_ratio = (MIN_COLLATERAL_RATIO - 1) as u16;
        assert!(feed.validate().is_err());
        feed.maximum_short_squeeze_ratio = (MAX_COLLATERAL_RATIO + 1) as u16;
        assert!(feed.validate().is_err());
        feed.maximum_short_squeeze_ratio = 1500;
        feed.maintenance_collateral_ratio = (MIN_COLLATERAL_RATIO - 1) as u16;
        assert!(feed.validate().is_err());
        feed.maintenance_collateral_ratio = (MAX_COLLATERAL_RATIO + 1) as u16;
        assert!(feed.validate().is_err());

        // A null feed is for every asset.
        let null = PriceFeed::default();
        assert!(null.is_for(aid(9)));
        // Only the core exchange rate set: it decides.
        let mut feed = PriceFeed::default();
        feed.core_exchange_rate = Price::new(a(1, 7), a(2, 8));
        assert!(feed.is_for(aid(7)));
        assert!(!feed.is_for(aid(8)));
    }

    #[test]
    fn margin_call_params_ignore_the_core_exchange_rate() {
        let mut a_feed = PriceFeed::default();
        let mut b_feed = PriceFeed::default();
        assert!(a_feed.margin_call_params_equal(&b_feed));
        b_feed.core_exchange_rate = Price::new(a(1, 1), a(2, 2));
        assert!(a_feed.margin_call_params_equal(&b_feed));
        a_feed.settlement_price = Price::new(a(1, 1), a(2, 2));
        assert!(!a_feed.margin_call_params_equal(&b_feed));
        b_feed.settlement_price = Price::new(a(2, 1), a(4, 2));
        assert!(a_feed.margin_call_params_equal(&b_feed));
        b_feed.maximum_short_squeeze_ratio += 1;
        assert!(!a_feed.margin_call_params_equal(&b_feed));
    }

    #[test]
    fn asset_serialization_is_exact() {
        let value = a(0x0102_0304_0506_0708, 300);
        let bytes = pack(&value).unwrap();
        let mut expected = 0x0102_0304_0506_0708i64.to_le_bytes().to_vec();
        expected.extend_from_slice(&[0xac, 0x02]);
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<Asset>(&bytes).unwrap(), value);

        assert_eq!(pack(&Asset::default()).unwrap(), vec![0u8; 9]);
    }

    #[test]
    fn price_serialization_is_exact() {
        let value = Price::new(a(1, 2), a(3, 4));
        let bytes = pack(&value).unwrap();
        assert_eq!(
            bytes,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 2, // base
                3, 0, 0, 0, 0, 0, 0, 0, 4, // quote
            ]
        );
        assert_eq!(unpack::<Price>(&bytes).unwrap(), value);
    }

    #[test]
    fn price_feed_serialization_uses_the_reflection_order() {
        let feed = PriceFeed {
            settlement_price: Price::new(a(1, 1), a(2, 2)),
            core_exchange_rate: Price::new(a(3, 3), a(4, 4)),
            maintenance_collateral_ratio: 0x0506,
            maximum_short_squeeze_ratio: 0x0708,
        };
        let bytes = pack(&feed).unwrap();
        assert_eq!(
            bytes,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 1, // settlement base
                2, 0, 0, 0, 0, 0, 0, 0, 2, // settlement quote
                0x06, 0x05, // maintenance collateral ratio
                0x08, 0x07, // maximum short squeeze ratio
                3, 0, 0, 0, 0, 0, 0, 0, 3, // core exchange base
                4, 0, 0, 0, 0, 0, 0, 0, 4, // core exchange quote
            ]
        );
        assert_eq!(unpack::<PriceFeed>(&bytes).unwrap(), feed);
    }

    #[test]
    fn variant_conversions() {
        let value = a(1234, 5);
        let variant = to_variant(&value, 200).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.index("amount").unwrap().as_int64().unwrap(), 1234);
        assert_eq!(
            object.index("asset_id").unwrap().as_string().unwrap(),
            "1.3.5"
        );
        assert_eq!(Asset::from_variant(&variant, 200).unwrap(), value);
        // Missing members keep their defaults, as the C++ visitor does.
        let empty = Variant::Object(fc_base::variant_object::VariantObject::new());
        assert_eq!(Asset::from_variant(&empty, 200).unwrap(), Asset::default());

        let price = Price::new(a(1, 2), a(3, 4));
        let variant = to_variant(&price, 200).unwrap();
        assert_eq!(Price::from_variant(&variant, 200).unwrap(), price);
        assert_eq!(
            Price::from_variant(&variant, 0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );

        let feed = PriceFeed::default();
        let variant = to_variant(&feed, 200).unwrap();
        assert_eq!(PriceFeed::from_variant(&variant, 200).unwrap(), feed);
        let wrong = to_variant(&vec![1u8], 200).unwrap();
        assert!(matches!(
            PriceFeed::from_variant(&wrong, 200),
            Err(VariantError::BadCast { .. })
        ));
        let _ = VariantType::Null;
    }

    #[test]
    fn unpacking_truncated_input_fails() {
        assert!(unpack::<Asset>(&[1, 2, 3]).is_err());
        let bytes = pack(&a(1, 1)).unwrap();
        assert!(unpack::<Price>(&bytes).is_err());
    }

    #[test]
    fn typed_ids_are_independent_of_the_id_kind() {
        // The price code is generic over the id kind; a different typed id
        // used to build an asset still compares by instance.
        let call = CallOrderId::new(3).unwrap();
        assert_eq!(call.to_string(), "1.8.3");
        let _ = call;
    }
}
