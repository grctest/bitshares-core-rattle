//! The predicate functors and value model of the Custom Active Authority
//! restriction engine, ported from
//! `libraries/protocol/custom_authorities/restriction_predicate.hxx` and
//! `safe_compare.hpp`.
//!
//! The C++ is a template metaprogram: `predicate_eq<Field, Argument>` is
//! selected by partial specialization over the field type, and the argument is
//! a `static_variant` of 42 types. Rattle has no specialization, so this port
//! keeps the same type analysis in a runtime descriptor, [`FieldType`], and
//! the same values in [`FieldValue`]. Every branch below corresponds to one
//! C++ specialization, and the comments name it.
//!
//! ## Numeric comparisons
//!
//! `safe_compare.hpp` exists because C++ compares a signed and an unsigned
//! integer by converting the signed one to the unsigned type, so `-1 < 1u` is
//! false. The port keeps the exact mathematical value of every integer in a
//! `i128` and compares them as arbitrary-precision [`BigInt`]s
//! (`platform_crypto::bigint`), so no value is ever truncated or wrapped.
//! `i128` holds every protocol integer type exactly (`i8`..`i64`,
//! `u8`..`u64`, `usize`, and `fc::safe<T>`'s payload).
//!
//! ## Behavioral quirks that are preserved
//!
//! The C++ functors mostly return `bool`, and `predicate_result` converts to
//! `bool` as `success`. A returned rejection therefore becomes plain `false`,
//! losing its reason. The observable consequences, all reproduced here:
//!
//! - `eq`, `ne`, `in`, `not_in`, `has_all`, `has_none` on a null optional
//!   produce `predicate_was_false`, not `null_optional`;
//! - `ne`/`not_in` on a null optional *succeed* (they negate `false`);
//! - the comparison functor returns `int8_t`, so a null optional compares as
//!   zero: `lt` and `gt` fail, while `le` and `ge` succeed;
//! - `has_none` on an optional field inherits `has_all` in the C++ (a bug), so
//!   it checks that the inner container has all of the argument;
//! - only attribute and variant assertions return `predicate_result` directly,
//!   so only they keep a `null_optional` reason.

use std::cmp::Ordering;

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::{Entry, VariantObject};
use platform_crypto::bigint::BigInt;
use crate::types::object_id::ObjectIdKind;

use crate::custom_auths::restriction::{PublicKey, RestrictionArgument, Sha256};

/// The exact value of an integer as a signed arbitrary-precision number.
///
/// Equivalent to `boost::safe_numerics::safe_compare`'s conversions: the sign
/// is kept and the magnitude is never truncated.
pub fn to_bigint(value: i128) -> BigInt {
    if value < 0 && value >= i64::MIN as i128 {
        BigInt::from_i64(value as i64)
    } else if value >= 0 && value <= u64::MAX as i128 {
        BigInt::from_u64(value as u64)
    } else {
        BigInt::parse_decimal(&value.to_string()).expect("decimal i128 is valid")
    }
}

/// `safenum::less_than(lhs, rhs)`, exact for every integer pair.
pub fn safe_less_than(lhs: i128, rhs: i128) -> bool {
    to_bigint(lhs) < to_bigint(rhs)
}

/// `safenum::greater_than(lhs, rhs)`.
pub fn safe_greater_than(lhs: i128, rhs: i128) -> bool {
    to_bigint(lhs) > to_bigint(rhs)
}

/// `safenum::less_than_equal(lhs, rhs)`: `!greater_than(lhs, rhs)`.
pub fn safe_less_than_equal(lhs: i128, rhs: i128) -> bool {
    !safe_greater_than(lhs, rhs)
}

/// `safenum::greater_than_equal(lhs, rhs)`: `!less_than(lhs, rhs)`.
pub fn safe_greater_than_equal(lhs: i128, rhs: i128) -> bool {
    !safe_less_than(lhs, rhs)
}

/// `safenum::equal(lhs, rhs)`.
pub fn safe_equal(lhs: i128, rhs: i128) -> bool {
    to_bigint(lhs) == to_bigint(rhs)
}

/// `safenum::not_equal(lhs, rhs)`.
pub fn safe_not_equal(lhs: i128, rhs: i128) -> bool {
    !safe_equal(lhs, rhs)
}

/// The static type of a restricted field or of a restriction argument.
///
/// This is the port of the C++ template parameters: the analysis that decides
/// which predicate specialization applies.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FieldType {
    /// `void_t`
    Void,
    /// `bool`
    Bool,
    /// An integral type: `int8_t`..`uint64_t`, `size_t`, or `fc::safe<I>`.
    ///
    /// The exact C++ type is not kept because every predicate observes only
    /// the mathematical value; signedness is handled by [`BigInt`].
    Int,
    /// `fc::unsigned_int`, which C++ does *not* treat as integral.
    UnsignedInt,
    /// `std::string`
    String,
    /// `fc::time_point_sec`
    TimePointSec,
    /// `public_key_type`
    PublicKey,
    /// `fc::sha256`
    Sha256,
    /// A typed `object_id<Space, Type>`; the payload is the C++ type number.
    ObjectId(u8),
    /// `fc::flat_set<T>`
    FlatSet(Box<FieldType>),
    /// A container that is not a flat set, such as `std::vector<T>`.
    Vector(Box<FieldType>),
    /// `fc::optional<T>`
    Optional(Box<FieldType>),
    /// `fc::static_variant<Ts...>`
    StaticVariant(Vec<FieldType>),
    /// `graphene::protocol::extension<T>`
    Extension(Box<FieldType>),
}

impl FieldType {
    /// The C++ type name, for error messages.
    pub fn name(&self) -> &'static str {
        match self {
            FieldType::Void => "void_t",
            FieldType::Bool => "bool",
            FieldType::Int => "integral",
            FieldType::UnsignedInt => "fc::unsigned_int",
            FieldType::String => "string",
            FieldType::TimePointSec => "time_point_sec",
            FieldType::PublicKey => "public_key_type",
            FieldType::Sha256 => "fc::sha256",
            FieldType::ObjectId(_) => "object_id",
            FieldType::FlatSet(_) => "flat_set",
            FieldType::Vector(_) => "vector",
            FieldType::Optional(_) => "optional",
            FieldType::StaticVariant(_) => "static_variant",
            FieldType::Extension(_) => "extension",
        }
    }

    /// `is_integral`: C++'s `std::is_integral` plus `fc::safe`, minus `bool`
    /// and `fc::unsigned_int`.
    pub fn is_integral(&self) -> bool {
        matches!(self, FieldType::Int)
    }

    /// `is_container`: a `value_type` and a `size()`.
    pub fn is_container(&self) -> bool {
        matches!(
            self,
            FieldType::String | FieldType::FlatSet(_) | FieldType::Vector(_)
        )
    }

    /// The `value_type` of a container, as a field type.
    pub fn element_type(&self) -> Option<FieldType> {
        match self {
            FieldType::String => Some(FieldType::Int), // char, an integral type
            FieldType::FlatSet(element) | FieldType::Vector(element) => Some((**element).clone()),
            _ => None,
        }
    }

    /// `is_flat_set`.
    pub fn is_flat_set(&self) -> bool {
        matches!(self, FieldType::FlatSet(_))
    }

    /// The fields that `FC_REFLECT` gives this type, if any.
    ///
    /// Only `object_id` has a reflected member in the set of types this crate
    /// can express: `instance`, an `fc::unsigned_int`. `fc::unsigned_int`
    /// itself has no reflector, so the chain stops there, exactly as in C++.
    pub fn subfield_types(&self) -> Option<Vec<FieldType>> {
        match self {
            FieldType::ObjectId(_) => Some(vec![FieldType::UnsignedInt]),
            _ => None,
        }
    }
}

/// A runtime value of a restricted field or restriction argument.
///
/// The variant set mirrors the C++ types the predicate templates see.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldValue {
    /// `void_t`
    Void,
    /// `bool`
    Bool(bool),
    /// Any integral value, widened exactly.
    Int(i128),
    /// `fc::unsigned_int`
    UnsignedInt(u64),
    /// `std::string`
    String(String),
    /// `fc::time_point_sec`, as seconds since the epoch.
    TimePointSec(u32),
    /// `public_key_type`
    PublicKey(PublicKey),
    /// `fc::sha256`
    Sha256(Sha256),
    /// A typed object id: the C++ type number and the instance.
    ObjectId { type_number: u8, instance: u64 },
    /// `fc::flat_set<T>`, kept sorted.
    FlatSet(Vec<FieldValue>),
    /// A container that is not a flat set, in order.
    Vector(Vec<FieldValue>),
    /// `fc::optional<T>`
    Optional(Option<Box<FieldValue>>),
    /// `fc::static_variant<Ts...>`
    StaticVariant {
        which: usize,
        value: Box<FieldValue>,
    },
    /// `graphene::protocol::extension<T>`
    Extension(Box<FieldValue>),
}

impl FieldValue {
    /// A flat set from any iterator, sorted and deduplicated like the C++
    /// `flat_set` insertion.
    pub fn flat_set(values: impl IntoIterator<Item = FieldValue>) -> Self {
        let mut items: Vec<FieldValue> = values.into_iter().collect();
        items.sort();
        items.dedup();
        FieldValue::FlatSet(items)
    }

    /// `size()` for a container.
    pub fn container_len(&self) -> Option<usize> {
        match self {
            FieldValue::String(text) => Some(text.len()),
            FieldValue::FlatSet(items) | FieldValue::Vector(items) => Some(items.len()),
            _ => None,
        }
    }

    /// The container's elements, with `char` treated as the signed C++ type.
    pub fn container_elements(&self) -> Option<Vec<FieldValue>> {
        match self {
            FieldValue::String(text) => Some(
                text.bytes()
                    .map(|byte| FieldValue::Int(byte as i8 as i128))
                    .collect(),
            ),
            FieldValue::FlatSet(items) | FieldValue::Vector(items) => Some(items.clone()),
            _ => None,
        }
    }
}

/// `predicate_result::rejection_reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RejectionReason {
    /// `predicate_was_false`
    PredicateWasFalse,
    /// `null_optional`
    NullOptional,
    /// `incorrect_variant_type`
    IncorrectVariantType,
}

/// `predicate_result::rejection_indicator`: where a rejection happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectionIndicator {
    /// Index of the restriction that rejected, in its list.
    Index(usize),
    /// The results of the branches of a logical OR, all rejecting.
    Branches(Vec<PredicateResult>),
    /// The immediate reason.
    Reason(RejectionReason),
}

/// `graphene::protocol::predicate_result`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PredicateResult {
    /// Whether the operation complied.
    pub success: bool,
    /// From the outermost restriction to the innermost rejection.
    pub rejection_path: Vec<RejectionIndicator>,
}

impl PredicateResult {
    /// `predicate_result::Success()`.
    pub fn success() -> Self {
        PredicateResult {
            success: true,
            rejection_path: Vec::new(),
        }
    }

    /// `predicate_result::Rejection(rejection_reason)`.
    pub fn rejection(reason: RejectionReason) -> Self {
        PredicateResult {
            success: false,
            rejection_path: vec![RejectionIndicator::Reason(reason)],
        }
    }

    /// `predicate_result::Rejection(vector<predicate_result>)`.
    pub fn rejection_branches(branches: Vec<PredicateResult>) -> Self {
        PredicateResult {
            success: false,
            rejection_path: vec![RejectionIndicator::Branches(branches)],
        }
    }

    /// `operator bool`.
    pub fn as_bool(&self) -> bool {
        self.success
    }

    /// `predicate_result::reverse_path()`.
    ///
    /// The path is built from the innermost call to the outermost one, so it is
    /// reversed before it is shown. Both the top-level path and every branch
    /// list are reversed recursively; the order of the branches themselves is
    /// kept.
    pub fn reverse_path(&mut self) -> &mut Self {
        if self.success {
            return self;
        }
        self.rejection_path.reverse();
        for indicator in &mut self.rejection_path {
            if let RejectionIndicator::Branches(results) = indicator {
                for result in results {
                    result.reverse_path();
                }
            }
        }
        self
    }
}

impl RejectionReason {
    /// The C++ enumerator name.
    pub fn name(self) -> &'static str {
        match self {
            RejectionReason::PredicateWasFalse => "predicate_was_false",
            RejectionReason::NullOptional => "null_optional",
            RejectionReason::IncorrectVariantType => "incorrect_variant_type",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "predicate_was_false" => RejectionReason::PredicateWasFalse,
            "null_optional" => RejectionReason::NullOptional,
            "incorrect_variant_type" => RejectionReason::IncorrectVariantType,
            _ => return None,
        })
    }
}

impl ToVariant for RejectionReason {
    /// `FC_REFLECT_ENUM`: an enum is a string.
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.name().to_string()))
    }
}

impl FromVariant for RejectionReason {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let reason = if value.is_string() {
            RejectionReason::from_name(&value.as_string()?)
        } else {
            match value.as_int64()? {
                0 => Some(RejectionReason::PredicateWasFalse),
                1 => Some(RejectionReason::NullOptional),
                2 => Some(RejectionReason::IncorrectVariantType),
                _ => None,
            }
        };
        reason.ok_or(VariantError::BadCast {
            from: value.get_type(),
            to: "predicate_result::rejection_reason",
        })
    }
}

impl ToVariant for RejectionIndicator {
    /// The C++ `static_variant<size_t, vector<predicate_result>,
    /// rejection_reason>`: `[which, value]`.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let (which, value) = match self {
            RejectionIndicator::Index(index) => (0i64, Variant::Uint64(*index as u64)),
            RejectionIndicator::Branches(branches) => (1i64, branches.to_variant(depth)?),
            RejectionIndicator::Reason(reason) => (2i64, reason.to_variant(depth)?),
        };
        Ok(Variant::Array(vec![Variant::Int64(which), value]))
    }
}

impl FromVariant for RejectionIndicator {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let array = value.get_array()?;
        if array.len() < 2 {
            // The default static_variant value is the first alternative.
            return Ok(RejectionIndicator::Index(0));
        }
        let which = array[0].as_uint64()?;
        Ok(match which {
            0 => RejectionIndicator::Index(array[1].as_uint64()? as usize),
            1 => RejectionIndicator::Branches(Vec::<PredicateResult>::from_variant(
                &array[1], depth,
            )?),
            2 => RejectionIndicator::Reason(RejectionReason::from_variant(&array[1], depth)?),
            other => {
                return Err(VariantError::IndexOutOfBounds {
                    index: other as usize,
                    len: 3,
                });
            }
        })
    }
}

impl ToVariant for PredicateResult {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let object = VariantObject::from_entries(vec![
            Entry::new("success", self.success.to_variant(depth)?),
            Entry::new("rejection_path", self.rejection_path.to_variant(depth)?),
        ]);
        Ok(Variant::Object(object))
    }
}

impl FromVariant for PredicateResult {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = PredicateResult {
            success: false,
            rejection_path: Vec::new(),
        };
        if let Some(field) = object.get("success") {
            result.success = bool::from_variant(field, depth)?;
        }
        if let Some(field) = object.get("rejection_path") {
            result.rejection_path = Vec::<RejectionIndicator>::from_variant(field, depth)?;
        }
        Ok(result)
    }
}

/// The `bool`-returning functors' result, as `embed_argument` turns it into a
/// predicate result.
pub fn bool_result(value: bool) -> PredicateResult {
    if value {
        PredicateResult::success()
    } else {
        PredicateResult::rejection(RejectionReason::PredicateWasFalse)
    }
}

/// A predicate on one field value.
pub type FieldPredicate = Box<dyn Fn(FieldValue) -> PredicateResult>;

/// The errors that the C++ raises as `fc::assert_exception`s while building a
/// predicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PredicateError {
    /// `"Invalid types for predicate"`
    InvalidTypesForPredicate,
    /// `static_variant::import_from` found an argument type that the function
    /// does not accept.
    UnsupportedArgumentType {
        /// The function, such as `"func_eq"`.
        function: &'static str,
        /// The argument's C++ type.
        argument: &'static str,
    },
    /// `"Invalid function type on restriction"` or the range check.
    InvalidFunctionType(u64),
    /// `"Empty attribute assertions and logical OR branches are not permitted"`
    EmptyRestrictionList,
    /// `"Logical OR must have at least two branches"`
    LogicalOrNeedsTwoBranches,
    /// `"Invalid member index ${I} for object ${O}"`; the object type is
    /// dynamic here, so only the count is kept.
    InvalidMemberIndex {
        /// The requested member.
        index: u64,
        /// How many members the object has.
        member_count: usize,
    },
    /// `"Argument type for attribute assertion must be restriction list"`
    ArgumentMustBeRestrictionList,
    /// `"Argument type for attribute assertion must be pair of variant tag
    /// and restriction list"` (the C++ message says "attribute" here too).
    ArgumentMustBeVariantAssertion,
    /// A variant assertion tag outside the variant's type list.
    InvalidVariantTag {
        /// The requested tag.
        tag: i64,
        /// The number of alternatives.
        count: usize,
    },
    /// `"Invalid variant assertion on non-variant field"`
    InvalidVariantAssertionOnNonVariant {
        /// The field type's name.
        field: &'static str,
    },
    /// `"Invalid restriction references member of non-object type"`
    InvalidRestrictionReferencesMemberOfNonObject {
        /// The field type's name.
        field: &'static str,
    },
}

impl std::fmt::Display for PredicateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PredicateError::InvalidTypesForPredicate => f.write_str("Invalid types for predicate"),
            PredicateError::UnsupportedArgumentType { function, argument } => write!(
                f,
                "Cannot import unsupported type {argument} into static_variant for {function}"
            ),
            PredicateError::InvalidFunctionType(value) => {
                write!(f, "Invalid function type {value}")
            }
            PredicateError::EmptyRestrictionList => f.write_str(
                "Empty attribute assertions and logical OR branches are not permitted",
            ),
            PredicateError::LogicalOrNeedsTwoBranches => {
                f.write_str("Logical OR must have at least two branches")
            }
            PredicateError::InvalidMemberIndex {
                index,
                member_count,
            } => write!(
                f,
                "Invalid member index {index} for object with {member_count} members"
            ),
            PredicateError::ArgumentMustBeRestrictionList => {
                f.write_str("Argument type for attribute assertion must be restriction list")
            }
            PredicateError::ArgumentMustBeVariantAssertion => f.write_str(
                "Argument type for attribute assertion must be pair of variant tag and restriction list",
            ),
            PredicateError::InvalidVariantTag { tag, count } => {
                write!(f, "Invalid variant tag {tag} for variant with {count} types")
            }
            PredicateError::InvalidVariantAssertionOnNonVariant { field } => {
                write!(f, "Invalid variant assertion on non-variant field {field}")
            }
            PredicateError::InvalidRestrictionReferencesMemberOfNonObject { field } => {
                write!(
                    f,
                    "Invalid restriction references member of non-object type {field}"
                )
            }
        }
    }
}

impl std::error::Error for PredicateError {}

/// The C++ `comparable_types<T, U>` metafunction: not `void_t`, and either the
/// same type or both integral.
pub fn comparable_types(left: &FieldType, right: &FieldType) -> bool {
    *left != FieldType::Void && (left == right || (left.is_integral() && right.is_integral()))
}

impl RestrictionArgument {
    /// The field type this argument inhabits, when it is an ordinary value.
    ///
    /// `vector<restriction>`, `vector<vector<restriction>>` and the variant
    /// assertion pair are not values that a predicate compares; they are
    /// handled by the attribute, logical-or and variant layers.
    pub fn logical_type(&self) -> Option<FieldType> {
        Some(match self {
            RestrictionArgument::Void => FieldType::Void,
            RestrictionArgument::Bool(_) => FieldType::Bool,
            RestrictionArgument::Int64(_) => FieldType::Int,
            RestrictionArgument::String(_) => FieldType::String,
            RestrictionArgument::TimePointSec(_) => FieldType::TimePointSec,
            RestrictionArgument::PublicKey(_) => FieldType::PublicKey,
            RestrictionArgument::Sha256(_) => FieldType::Sha256,
            RestrictionArgument::AccountId(_) => {
                FieldType::ObjectId(crate::types::ids::AccountKind::TYPE)
            }
            RestrictionArgument::AssetId(_) => {
                FieldType::ObjectId(crate::types::ids::AssetKind::TYPE)
            }
            RestrictionArgument::ForceSettlementId(_) => {
                FieldType::ObjectId(crate::types::ids::ForceSettlementKind::TYPE)
            }
            RestrictionArgument::CommitteeMemberId(_) => {
                FieldType::ObjectId(crate::types::ids::CommitteeMemberKind::TYPE)
            }
            RestrictionArgument::WitnessId(_) => {
                FieldType::ObjectId(crate::types::ids::WitnessKind::TYPE)
            }
            RestrictionArgument::LimitOrderId(_) => {
                FieldType::ObjectId(crate::types::ids::LimitOrderKind::TYPE)
            }
            RestrictionArgument::CallOrderId(_) => {
                FieldType::ObjectId(crate::types::ids::CallOrderKind::TYPE)
            }
            RestrictionArgument::CustomId(_) => {
                FieldType::ObjectId(crate::types::ids::CustomKind::TYPE)
            }
            RestrictionArgument::ProposalId(_) => {
                FieldType::ObjectId(crate::types::ids::ProposalKind::TYPE)
            }
            RestrictionArgument::WithdrawPermissionId(_) => {
                FieldType::ObjectId(crate::types::ids::WithdrawPermissionKind::TYPE)
            }
            RestrictionArgument::VestingBalanceId(_) => {
                FieldType::ObjectId(crate::types::ids::VestingBalanceKind::TYPE)
            }
            RestrictionArgument::WorkerId(_) => {
                FieldType::ObjectId(crate::types::ids::WorkerKind::TYPE)
            }
            RestrictionArgument::BalanceId(_) => {
                FieldType::ObjectId(crate::types::ids::BalanceKind::TYPE)
            }
            RestrictionArgument::FlatSetBool(_) => FieldType::FlatSet(Box::new(FieldType::Bool)),
            RestrictionArgument::FlatSetInt64(_) => FieldType::FlatSet(Box::new(FieldType::Int)),
            RestrictionArgument::FlatSetString(_) => {
                FieldType::FlatSet(Box::new(FieldType::String))
            }
            RestrictionArgument::FlatSetTimePointSec(_) => {
                FieldType::FlatSet(Box::new(FieldType::TimePointSec))
            }
            RestrictionArgument::FlatSetPublicKey(_) => {
                FieldType::FlatSet(Box::new(FieldType::PublicKey))
            }
            RestrictionArgument::FlatSetSha256(_) => {
                FieldType::FlatSet(Box::new(FieldType::Sha256))
            }
            RestrictionArgument::FlatSetAccountId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::AccountKind::TYPE),
            )),
            RestrictionArgument::FlatSetAssetId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::AssetKind::TYPE),
            )),
            RestrictionArgument::FlatSetForceSettlementId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::ForceSettlementKind::TYPE),
            )),
            RestrictionArgument::FlatSetCommitteeMemberId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::CommitteeMemberKind::TYPE),
            )),
            RestrictionArgument::FlatSetWitnessId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::WitnessKind::TYPE),
            )),
            RestrictionArgument::FlatSetLimitOrderId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::LimitOrderKind::TYPE),
            )),
            RestrictionArgument::FlatSetCallOrderId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::CallOrderKind::TYPE),
            )),
            RestrictionArgument::FlatSetCustomId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::CustomKind::TYPE),
            )),
            RestrictionArgument::FlatSetProposalId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::ProposalKind::TYPE),
            )),
            RestrictionArgument::FlatSetWithdrawPermissionId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::WithdrawPermissionKind::TYPE),
            )),
            RestrictionArgument::FlatSetVestingBalanceId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::VestingBalanceKind::TYPE),
            )),
            RestrictionArgument::FlatSetWorkerId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::WorkerKind::TYPE),
            )),
            RestrictionArgument::FlatSetBalanceId(_) => FieldType::FlatSet(Box::new(
                FieldType::ObjectId(crate::types::ids::BalanceKind::TYPE),
            )),
            RestrictionArgument::VectorRestriction(_)
            | RestrictionArgument::VectorVectorRestriction(_)
            | RestrictionArgument::VariantAssert(_) => return None,
        })
    }

    /// The value this argument contributes to a predicate, if it is one.
    pub fn to_field_value(&self) -> Option<FieldValue> {
        fn id_value<K: ObjectIdKind>(instance: u64) -> FieldValue {
            FieldValue::ObjectId {
                type_number: K::TYPE,
                instance,
            }
        }
        Some(match self {
            RestrictionArgument::Void => FieldValue::Void,
            RestrictionArgument::Bool(value) => FieldValue::Bool(*value),
            RestrictionArgument::Int64(value) => FieldValue::Int(*value as i128),
            RestrictionArgument::String(value) => FieldValue::String(value.clone()),
            RestrictionArgument::TimePointSec(value) => {
                FieldValue::TimePointSec(value.sec_since_epoch())
            }
            RestrictionArgument::PublicKey(value) => FieldValue::PublicKey(*value),
            RestrictionArgument::Sha256(value) => FieldValue::Sha256(*value),
            RestrictionArgument::AccountId(value) => {
                id_value::<crate::types::ids::AccountKind>(value.instance)
            }
            RestrictionArgument::AssetId(value) => {
                id_value::<crate::types::ids::AssetKind>(value.instance)
            }
            RestrictionArgument::ForceSettlementId(value) => {
                id_value::<crate::types::ids::ForceSettlementKind>(value.instance)
            }
            RestrictionArgument::CommitteeMemberId(value) => {
                id_value::<crate::types::ids::CommitteeMemberKind>(value.instance)
            }
            RestrictionArgument::WitnessId(value) => {
                id_value::<crate::types::ids::WitnessKind>(value.instance)
            }
            RestrictionArgument::LimitOrderId(value) => {
                id_value::<crate::types::ids::LimitOrderKind>(value.instance)
            }
            RestrictionArgument::CallOrderId(value) => {
                id_value::<crate::types::ids::CallOrderKind>(value.instance)
            }
            RestrictionArgument::CustomId(value) => {
                id_value::<crate::types::ids::CustomKind>(value.instance)
            }
            RestrictionArgument::ProposalId(value) => {
                id_value::<crate::types::ids::ProposalKind>(value.instance)
            }
            RestrictionArgument::WithdrawPermissionId(value) => {
                id_value::<crate::types::ids::WithdrawPermissionKind>(value.instance)
            }
            RestrictionArgument::VestingBalanceId(value) => {
                id_value::<crate::types::ids::VestingBalanceKind>(value.instance)
            }
            RestrictionArgument::WorkerId(value) => {
                id_value::<crate::types::ids::WorkerKind>(value.instance)
            }
            RestrictionArgument::BalanceId(value) => {
                id_value::<crate::types::ids::BalanceKind>(value.instance)
            }
            RestrictionArgument::FlatSetBool(values) => {
                FieldValue::flat_set(values.iter().copied().map(FieldValue::Bool))
            }
            RestrictionArgument::FlatSetInt64(values) => {
                FieldValue::flat_set(values.iter().map(|v| FieldValue::Int(*v as i128)))
            }
            RestrictionArgument::FlatSetString(values) => {
                FieldValue::flat_set(values.iter().cloned().map(FieldValue::String))
            }
            RestrictionArgument::FlatSetTimePointSec(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| FieldValue::TimePointSec(v.sec_since_epoch())),
            ),
            RestrictionArgument::FlatSetPublicKey(values) => {
                FieldValue::flat_set(values.iter().copied().map(FieldValue::PublicKey))
            }
            RestrictionArgument::FlatSetSha256(values) => {
                FieldValue::flat_set(values.iter().copied().map(FieldValue::Sha256))
            }
            RestrictionArgument::FlatSetAccountId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::AccountKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetAssetId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::AssetKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetForceSettlementId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::ForceSettlementKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetCommitteeMemberId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::CommitteeMemberKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetWitnessId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::WitnessKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetLimitOrderId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::LimitOrderKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetCallOrderId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::CallOrderKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetCustomId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::CustomKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetProposalId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::ProposalKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetWithdrawPermissionId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::WithdrawPermissionKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetVestingBalanceId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::VestingBalanceKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetWorkerId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::WorkerKind>(v.instance)),
            ),
            RestrictionArgument::FlatSetBalanceId(values) => FieldValue::flat_set(
                values
                    .iter()
                    .map(|v| id_value::<crate::types::ids::BalanceKind>(v.instance)),
            ),
            RestrictionArgument::VectorRestriction(_)
            | RestrictionArgument::VectorVectorRestriction(_)
            | RestrictionArgument::VariantAssert(_) => return None,
        })
    }
}

/// The equality list: `equality_types_list`.
pub fn is_equality_argument(argument: &RestrictionArgument) -> bool {
    matches!(
        argument,
        RestrictionArgument::Void
            | RestrictionArgument::Bool(_)
            | RestrictionArgument::PublicKey(_)
            | RestrictionArgument::Sha256(_)
    ) || is_comparable_argument(argument)
        || is_list_argument(argument)
}

/// The magnitude-comparison list: `comparable_types_list`.
pub fn is_comparable_argument(argument: &RestrictionArgument) -> bool {
    matches!(
        argument,
        RestrictionArgument::Int64(_)
            | RestrictionArgument::String(_)
            | RestrictionArgument::TimePointSec(_)
            | RestrictionArgument::AccountId(_)
            | RestrictionArgument::AssetId(_)
            | RestrictionArgument::ForceSettlementId(_)
            | RestrictionArgument::CommitteeMemberId(_)
            | RestrictionArgument::WitnessId(_)
            | RestrictionArgument::LimitOrderId(_)
            | RestrictionArgument::CallOrderId(_)
            | RestrictionArgument::CustomId(_)
            | RestrictionArgument::ProposalId(_)
            | RestrictionArgument::WithdrawPermissionId(_)
            | RestrictionArgument::VestingBalanceId(_)
            | RestrictionArgument::WorkerId(_)
            | RestrictionArgument::BalanceId(_)
    )
}

/// The list-function list: `list_types_list`, every `flat_set` argument.
pub fn is_list_argument(argument: &RestrictionArgument) -> bool {
    matches!(
        argument,
        RestrictionArgument::FlatSetBool(_)
            | RestrictionArgument::FlatSetInt64(_)
            | RestrictionArgument::FlatSetString(_)
            | RestrictionArgument::FlatSetTimePointSec(_)
            | RestrictionArgument::FlatSetPublicKey(_)
            | RestrictionArgument::FlatSetSha256(_)
            | RestrictionArgument::FlatSetAccountId(_)
            | RestrictionArgument::FlatSetAssetId(_)
            | RestrictionArgument::FlatSetForceSettlementId(_)
            | RestrictionArgument::FlatSetCommitteeMemberId(_)
            | RestrictionArgument::FlatSetWitnessId(_)
            | RestrictionArgument::FlatSetLimitOrderId(_)
            | RestrictionArgument::FlatSetCallOrderId(_)
            | RestrictionArgument::FlatSetCustomId(_)
            | RestrictionArgument::FlatSetProposalId(_)
            | RestrictionArgument::FlatSetWithdrawPermissionId(_)
            | RestrictionArgument::FlatSetVestingBalanceId(_)
            | RestrictionArgument::FlatSetWorkerId(_)
            | RestrictionArgument::FlatSetBalanceId(_)
    )
}

/// A flat-set argument, split into its element type and values.
#[derive(Clone, Debug)]
pub struct SetArgument {
    /// The static type of each element.
    pub element_type: FieldType,
    /// The elements, sorted.
    pub values: Vec<FieldValue>,
}

impl SetArgument {
    /// Extract the set from a `flat_set` argument.
    pub fn from_argument(argument: &RestrictionArgument) -> Option<SetArgument> {
        let element_type = match argument.logical_type()? {
            FieldType::FlatSet(element) => *element,
            _ => return None,
        };
        let values = match argument.to_field_value()? {
            FieldValue::FlatSet(values) => values,
            _ => return None,
        };
        Some(SetArgument {
            element_type,
            values,
        })
    }

    /// `flat_set::count(value) != 0`.
    pub fn contains(&self, value: &FieldValue) -> bool {
        self.values.contains(value)
    }
}

/// Compare two values the way the C++ `operator<` / `operator>` pair does.
fn compare_ordering(left: &FieldValue, right: &FieldValue) -> Ordering {
    left.cmp(right)
}

/// `operator==` for the values a predicate compares.
///
/// `flat_set`'s invariant is that it is sorted, so comparing the sorted
/// elements is the C++ equality even if a caller built the vector by hand.
fn field_values_equal(left: &FieldValue, right: &FieldValue) -> bool {
    match (left, right) {
        (FieldValue::FlatSet(left), FieldValue::FlatSet(right)) => {
            let mut left = left.clone();
            let mut right = right.clone();
            left.sort();
            right.sort();
            left == right
        }
        _ => left == right,
    }
}

fn compare_int(left: i128, right: i128) -> i8 {
    match compare_bigint(left, right) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

fn compare_bigint(left: i128, right: i128) -> Ordering {
    to_bigint(left).cmp(&to_bigint(right))
}

/// `predicate_eq<Field, Argument>`, every specialization.
pub fn predicate_eq(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    // predicate_eq<Field, Argument, enable_if<is_same<Field, Argument>>>
    // predicate_eq<Field, Argument, enable_if<is_integral<Field> && is_integral<Argument>
    //                                          && !is_same>>
    if let Some(argument_type) = argument.logical_type() {
        if *field_type == argument_type {
            let value = argument
                .to_field_value()
                .ok_or(PredicateError::InvalidTypesForPredicate)?;
            return Ok(Box::new(move |field| {
                bool_result(field_values_equal(&field, &value))
            }));
        }
        if field_type.is_integral() && argument_type.is_integral() {
            let value = match argument.to_field_value() {
                Some(FieldValue::Int(value)) => value,
                _ => return Err(PredicateError::InvalidTypesForPredicate),
            };
            return Ok(Box::new(move |field| match field {
                FieldValue::Int(field) => bool_result(safe_equal(field, value)),
                _ => bool_result(false),
            }));
        }
    }
    // predicate_eq<Field, Argument, enable_if<is_container<Field> && is_integral<Argument>>>
    if field_type.is_container() {
        if let RestrictionArgument::Int64(value) = argument {
            let value = *value as i128;
            return Ok(Box::new(move |field| match field.container_len() {
                Some(size) => bool_result(safe_equal(size as i128, value)),
                None => bool_result(false),
            }));
        }
    }
    // predicate_eq<fc::optional<Field>, Argument, enable_if<comparable_types<Field, Argument>>>
    // predicate_eq<fc::optional<Field>, void_t, void>
    if let FieldType::Optional(inner) = field_type {
        if matches!(argument, RestrictionArgument::Void) {
            return Ok(Box::new(|field| match field {
                FieldValue::Optional(value) => bool_result(value.is_none()),
                _ => bool_result(false),
            }));
        }
        if let Some(argument_type) = argument.logical_type() {
            if comparable_types(inner, &argument_type) {
                let inner_predicate = predicate_eq(inner, argument)?;
                return Ok(Box::new(move |field| match field {
                    FieldValue::Optional(Some(value)) => inner_predicate(*value),
                    // The C++ returns a predicate_result from a bool function.
                    FieldValue::Optional(None) => bool_result(false),
                    _ => bool_result(false),
                }));
            }
        }
    }
    Err(PredicateError::InvalidTypesForPredicate)
}

/// `predicate_ne<Field, Argument>`: the equality predicate's `bool` negated.
pub fn predicate_ne(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    let equal = predicate_eq(field_type, argument)?;
    Ok(Box::new(move |field| {
        if equal(field).success {
            PredicateResult::rejection(RejectionReason::PredicateWasFalse)
        } else {
            PredicateResult::success()
        }
    }))
}

/// The shared `predicate_compare<Field, Argument>`: `-1`, `0` or `1`.
pub fn predicate_compare(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<Box<dyn Fn(FieldValue) -> i8>, PredicateError> {
    // predicate_compare<Field, Argument, enable_if<is_same<Field, Argument>>>
    // predicate_compare<Field, Argument, enable_if<is_integral<Field> && is_integral<Argument>
    //                                              && !is_same>>
    if let Some(argument_type) = argument.logical_type() {
        if *field_type == argument_type {
            let value = argument
                .to_field_value()
                .ok_or(PredicateError::InvalidTypesForPredicate)?;
            return Ok(Box::new(move |field| {
                match compare_ordering(&field, &value) {
                    Ordering::Less => -1,
                    Ordering::Equal => 0,
                    Ordering::Greater => 1,
                }
            }));
        }
        if field_type.is_integral() && argument_type.is_integral() {
            let value = match argument.to_field_value() {
                Some(FieldValue::Int(value)) => value,
                _ => return Err(PredicateError::InvalidTypesForPredicate),
            };
            return Ok(Box::new(move |field| match field {
                FieldValue::Int(field) => compare_int(field, value),
                _ => 0,
            }));
        }
    }
    // predicate_compare<fc::optional<Field>, Argument, void>
    if let FieldType::Optional(inner) = field_type {
        if let Some(argument_type) = argument.logical_type() {
            if comparable_types(inner, &argument_type) {
                let base = predicate_compare(inner, argument)?;
                return Ok(Box::new(move |field| match field {
                    FieldValue::Optional(Some(value)) => base(*value),
                    // The C++ returns predicate_result from an int8_t function:
                    // the rejection becomes false, then zero.
                    FieldValue::Optional(None) => 0,
                    _ => 0,
                }));
            }
        }
    }
    Err(PredicateError::InvalidTypesForPredicate)
}

fn comparison_predicate(
    field_type: &FieldType,
    argument: &RestrictionArgument,
    accepts: fn(i8) -> bool,
) -> Result<FieldPredicate, PredicateError> {
    let compare = predicate_compare(field_type, argument)?;
    Ok(Box::new(move |field| bool_result(accepts(compare(field)))))
}

/// `predicate_lt<Field, Argument>`.
pub fn predicate_lt(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    comparison_predicate(field_type, argument, |ordering| ordering < 0)
}

/// `predicate_le<Field, Argument>`.
pub fn predicate_le(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    comparison_predicate(field_type, argument, |ordering| ordering <= 0)
}

/// `predicate_gt<Field, Argument>`.
pub fn predicate_gt(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    comparison_predicate(field_type, argument, |ordering| ordering > 0)
}

/// `predicate_ge<Field, Argument>`.
pub fn predicate_ge(
    field_type: &FieldType,
    argument: &RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    comparison_predicate(field_type, argument, |ordering| ordering >= 0)
}

/// `predicate_in`, every specialization.
pub fn predicate_in(
    field_type: &FieldType,
    set: &SetArgument,
) -> Result<FieldPredicate, PredicateError> {
    // predicate_in<fc::optional<Field>, flat_set<Element>,
    //              enable_if<comparable_types<Field, Element>>>
    if let FieldType::Optional(inner) = field_type {
        if comparable_types(inner, &set.element_type) {
            let base = predicate_in(inner, set)?;
            return Ok(Box::new(move |field| match field {
                FieldValue::Optional(Some(value)) => base(*value),
                // bool-returning: the rejection reason is lost.
                FieldValue::Optional(None) => bool_result(false),
                _ => bool_result(false),
            }));
        }
        return Err(PredicateError::InvalidTypesForPredicate);
    }
    // predicate_in<Field, flat_set<Element>, enable_if<comparable_types<Field, Element>
    //                                                && !is_safe<Field>>>
    // predicate_in<fc::safe<Field>, flat_set<Element>, ...>
    if comparable_types(field_type, &set.element_type) {
        let set = set.clone();
        return Ok(Box::new(move |field| bool_result(set.contains(&field))));
    }
    // predicate_in<Container, flat_set<Element>,
    //              enable_if<is_container<Container>
    //                        && comparable_types<Container::value_type, Element>>>
    if let Some(element_type) = field_type.element_type() {
        if comparable_types(&element_type, &set.element_type) {
            let is_flat_set = field_type.is_flat_set();
            let values = set.values.clone();
            return Ok(Box::new(move |field| {
                let elements = match field.container_elements() {
                    Some(elements) => elements,
                    None => return bool_result(false),
                };
                if is_flat_set {
                    // std::includes(a, c): every element of the field is in
                    // the argument set.
                    bool_result(elements.iter().all(|element| values.contains(element)))
                } else {
                    bool_result(elements.iter().all(|element| values.contains(element)))
                }
            }));
        }
    }
    Err(PredicateError::InvalidTypesForPredicate)
}

/// `predicate_not_in`, every specialization.
pub fn predicate_not_in(
    field_type: &FieldType,
    set: &SetArgument,
) -> Result<FieldPredicate, PredicateError> {
    // predicate_not_in<Container, flat_set<Element>,
    //                  enable_if<is_container<Container>
    //                            && comparable_types<Container::value_type, Element>>>
    if let Some(element_type) = field_type.element_type() {
        if comparable_types(&element_type, &set.element_type) {
            let is_flat_set = field_type.is_flat_set();
            let values = set.values.clone();
            return Ok(Box::new(move |field| {
                let elements = match field.container_elements() {
                    Some(elements) => elements,
                    None => return bool_result(false),
                };
                if is_flat_set {
                    // An empty intersection.
                    bool_result(elements.iter().all(|element| !values.contains(element)))
                } else {
                    // std::none_of
                    bool_result(elements.iter().all(|element| !values.contains(element)))
                }
            }));
        }
    }
    // predicate_not_in<Field, Container>: the negation of predicate_in.
    let inside = predicate_in(field_type, set)?;
    Ok(Box::new(move |field| {
        if inside(field).success {
            PredicateResult::rejection(RejectionReason::PredicateWasFalse)
        } else {
            PredicateResult::success()
        }
    }))
}

fn sorted_set(values: Vec<FieldValue>) -> Vec<FieldValue> {
    let mut values = values;
    values.sort();
    values.dedup();
    values
}

/// `predicate_has_all`, every specialization.
pub fn predicate_has_all(
    field_type: &FieldType,
    set: &SetArgument,
) -> Result<FieldPredicate, PredicateError> {
    // predicate_has_all<fc::optional<OptionalType>, Argument, void>
    if let FieldType::Optional(inner) = field_type {
        let base = predicate_has_all(inner, set)?;
        return Ok(Box::new(move |field| match field {
            FieldValue::Optional(Some(value)) => base(*value),
            FieldValue::Optional(None) => bool_result(false),
            _ => bool_result(false),
        }));
    }
    // predicate_has_all<flat_set<FieldElement>, flat_set<ArgumentElement>,
    //                   enable_if<comparable_types<FieldElement, ArgumentElement>>>
    if let FieldType::FlatSet(element) = field_type {
        if comparable_types(element, &set.element_type) {
            let argument = set.values.clone();
            return Ok(Box::new(move |field| {
                let values = match field {
                    FieldValue::FlatSet(values) => values,
                    _ => return bool_result(false),
                };
                if values.len() < argument.len() {
                    return bool_result(false);
                }
                bool_result(argument.iter().all(|item| values.contains(item)))
            }));
        }
    }
    // predicate_has_all<FieldContainer, flat_set<ArgumentElement>,
    //                   enable_if<is_container<FieldContainer>
    //                             && !is_flat_set<FieldContainer>
    //                             && comparable_types<value_type, ArgumentElement>>>
    if field_type.is_container() && !field_type.is_flat_set() {
        if let Some(element_type) = field_type.element_type() {
            if comparable_types(&element_type, &set.element_type) {
                let argument = set.values.clone();
                return Ok(Box::new(move |field| {
                    let elements = match field.container_elements() {
                        Some(elements) => elements,
                        None => return bool_result(false),
                    };
                    if elements.len() < argument.len() {
                        return bool_result(false);
                    }
                    let values = sorted_set(elements);
                    bool_result(argument.iter().all(|item| values.contains(item)))
                }));
            }
        }
    }
    Err(PredicateError::InvalidTypesForPredicate)
}

/// `predicate_has_none`, every specialization.
pub fn predicate_has_none(
    field_type: &FieldType,
    set: &SetArgument,
) -> Result<FieldPredicate, PredicateError> {
    // predicate_has_none<fc::optional<OptionalType>, Argument, void>
    //   : predicate_has_all<OptionalType, Argument>   <-- the C++ bug
    if let FieldType::Optional(inner) = field_type {
        let base = predicate_has_all(inner, set)?;
        return Ok(Box::new(move |field| match field {
            FieldValue::Optional(Some(value)) => base(*value),
            FieldValue::Optional(None) => bool_result(false),
            _ => bool_result(false),
        }));
    }
    // predicate_has_none<flat_set<FieldElement>, flat_set<ArgumentElement>, ...>
    if let FieldType::FlatSet(element) = field_type {
        if comparable_types(element, &set.element_type) {
            let argument = set.values.clone();
            return Ok(Box::new(move |field| {
                let values = match field {
                    FieldValue::FlatSet(values) => values,
                    _ => return bool_result(false),
                };
                bool_result(values.iter().all(|item| !argument.contains(item)))
            }));
        }
    }
    // predicate_has_none<FieldContainer, flat_set<ArgumentElement>, ...>
    if field_type.is_container() && !field_type.is_flat_set() {
        if let Some(element_type) = field_type.element_type() {
            if comparable_types(&element_type, &set.element_type) {
                let argument = set.values.clone();
                return Ok(Box::new(move |field| {
                    let elements = match field.container_elements() {
                        Some(elements) => elements,
                        None => return bool_result(false),
                    };
                    bool_result(elements.iter().all(|item| !argument.contains(item)))
                }));
            }
        }
    }
    Err(PredicateError::InvalidTypesForPredicate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_auths::restriction::{Restriction, RestrictionFunction};
    use crate::custom_auths::restriction_predicate::{
        RestrictionObject, build_object_predicate, create_predicate_function,
        get_restriction_predicate,
    };
    use fc_base::time::TimePointSec;
    use fc_io::varint::UnsignedInt;
    use crate::types::ids::AccountKind;

    fn apply(
        field_type: FieldType,
        function: RestrictionFunction,
        argument: RestrictionArgument,
        value: FieldValue,
    ) -> Result<PredicateResult, PredicateError> {
        let predicate = create_predicate_function(&field_type, function.as_u64(), argument)?;
        Ok(predicate(value))
    }

    fn passes(
        field_type: FieldType,
        function: RestrictionFunction,
        argument: RestrictionArgument,
        value: FieldValue,
    ) -> bool {
        apply(field_type, function, argument, value)
            .unwrap()
            .success
    }

    fn int_set(values: &[i64]) -> RestrictionArgument {
        RestrictionArgument::FlatSetInt64(values.iter().copied().collect())
    }

    fn int_flat_set(values: &[i128]) -> FieldValue {
        FieldValue::FlatSet(values.iter().map(|&v| FieldValue::Int(v)).collect())
    }

    fn reason(result: &PredicateResult) -> Option<RejectionReason> {
        match result.rejection_path.as_slice() {
            [RejectionIndicator::Reason(reason)] => Some(*reason),
            _ => None,
        }
    }

    fn run_restrictions(
        types: &[FieldType],
        values: Vec<FieldValue>,
        restrictions: Vec<Restriction>,
        allow_empty: bool,
    ) -> Result<PredicateResult, PredicateError> {
        let predicate = build_object_predicate(
            restrictions,
            allow_empty,
            types,
            move |_: &(), index: usize| values[index].clone(),
        )?;
        Ok(predicate(&()))
    }

    #[test]
    fn safe_comparisons_are_exact_for_every_sign_and_width() {
        let values = [
            i128::MIN,
            i64::MIN as i128,
            -100,
            -1,
            0,
            1,
            100,
            i64::MAX as i128,
            u64::MAX as i128,
            i128::MAX,
        ];
        for &a in &values {
            for &b in &values {
                assert_eq!(safe_less_than(a, b), a < b, "{a} < {b}");
                assert_eq!(safe_greater_than(a, b), a > b, "{a} > {b}");
                assert_eq!(safe_less_than_equal(a, b), a <= b, "{a} <= {b}");
                assert_eq!(safe_greater_than_equal(a, b), a >= b, "{a} >= {b}");
                assert_eq!(safe_equal(a, b), a == b, "{a} == {b}");
                assert_eq!(safe_not_equal(a, b), a != b, "{a} != {b}");
            }
        }
        // The case safe_compare.hpp exists for: a signed value against the
        // largest unsigned one, with no wrap-around.
        assert!(safe_less_than(-1, u64::MAX as i128));
        assert!(!safe_less_than(u64::MAX as i128, -1));
        assert!(!safe_equal(-1, u64::MAX as i128));
    }

    #[test]
    fn equality_covers_every_primitive_shape() {
        let cases = [
            (FieldType::Void, FieldValue::Void, RestrictionArgument::Void),
            (
                FieldType::Bool,
                FieldValue::Bool(true),
                RestrictionArgument::Bool(true),
            ),
            (
                FieldType::Int,
                FieldValue::Int(-7),
                RestrictionArgument::Int64(-7),
            ),
            (
                FieldType::String,
                FieldValue::String("abc".into()),
                RestrictionArgument::String("abc".into()),
            ),
            (
                FieldType::TimePointSec,
                FieldValue::TimePointSec(12),
                RestrictionArgument::TimePointSec(TimePointSec::new(12)),
            ),
            (
                FieldType::PublicKey,
                FieldValue::PublicKey(PublicKey::new([3; 33])),
                RestrictionArgument::PublicKey(PublicKey::new([3; 33])),
            ),
            (
                FieldType::Sha256,
                FieldValue::Sha256(Sha256::new([4; 32])),
                RestrictionArgument::Sha256(Sha256::new([4; 32])),
            ),
            (
                FieldType::ObjectId(AccountKind::TYPE),
                FieldValue::ObjectId {
                    type_number: AccountKind::TYPE,
                    instance: 9,
                },
                RestrictionArgument::AccountId(crate::types::ids::AccountId::new(9).unwrap()),
            ),
            (
                FieldType::FlatSet(Box::new(FieldType::Int)),
                int_flat_set(&[1, 2]),
                int_set(&[1, 2]),
            ),
        ];
        for (field_type, value, argument) in cases {
            assert!(
                passes(
                    field_type.clone(),
                    RestrictionFunction::Eq,
                    argument.clone(),
                    value.clone()
                ),
                "{field_type:?} eq {argument:?}"
            );
            assert!(
                !passes(
                    field_type.clone(),
                    RestrictionFunction::Ne,
                    argument,
                    value.clone()
                ),
                "{field_type:?} ne"
            );
        }
        // Different values compare unequal.
        assert!(!passes(
            FieldType::Int,
            RestrictionFunction::Eq,
            RestrictionArgument::Int64(1),
            FieldValue::Int(2)
        ));
        assert!(passes(
            FieldType::Int,
            RestrictionFunction::Ne,
            RestrictionArgument::Int64(1),
            FieldValue::Int(2)
        ));
    }

    #[test]
    fn equality_of_a_container_compares_its_size() {
        assert!(passes(
            FieldType::String,
            RestrictionFunction::Eq,
            RestrictionArgument::Int64(3),
            FieldValue::String("abc".into())
        ));
        assert!(!passes(
            FieldType::String,
            RestrictionFunction::Eq,
            RestrictionArgument::Int64(-1),
            FieldValue::String("abc".into())
        ));
        assert!(passes(
            FieldType::FlatSet(Box::new(FieldType::Int)),
            RestrictionFunction::Eq,
            RestrictionArgument::Int64(2),
            int_flat_set(&[1, 2])
        ));
    }

    #[test]
    fn every_ordering_operator_on_positive_negative_zero_and_huge_values() {
        let arguments = [i64::MIN, -100, -1, 0, 1, 100, i64::MAX];
        let fields = [
            i128::MIN,
            i64::MIN as i128,
            -1,
            0,
            1,
            i64::MAX as i128,
            u64::MAX as i128,
            i128::MAX,
        ];
        for &argument in &arguments {
            let expected = argument as i128;
            for &field in &fields {
                let check = |function: RestrictionFunction, expected: bool| {
                    assert_eq!(
                        passes(
                            FieldType::Int,
                            function,
                            RestrictionArgument::Int64(argument),
                            FieldValue::Int(field)
                        ),
                        expected,
                        "{field} {function:?} {argument}"
                    );
                };
                check(RestrictionFunction::Eq, field == expected);
                check(RestrictionFunction::Ne, field != expected);
                check(RestrictionFunction::Lt, field < expected);
                check(RestrictionFunction::Le, field <= expected);
                check(RestrictionFunction::Gt, field > expected);
                check(RestrictionFunction::Ge, field >= expected);
            }
        }
    }

    #[test]
    fn string_and_id_orderings_use_their_cpp_order() {
        assert!(passes(
            FieldType::String,
            RestrictionFunction::Lt,
            RestrictionArgument::String("abd".into()),
            FieldValue::String("abc".into())
        ));
        assert!(passes(
            FieldType::String,
            RestrictionFunction::Gt,
            RestrictionArgument::String("abb".into()),
            FieldValue::String("abc".into())
        ));
        let account = |n| FieldValue::ObjectId {
            type_number: AccountKind::TYPE,
            instance: n,
        };
        assert!(passes(
            FieldType::ObjectId(AccountKind::TYPE),
            RestrictionFunction::Lt,
            RestrictionArgument::AccountId(crate::types::ids::AccountId::new(5).unwrap()),
            account(4)
        ));
        assert!(passes(
            FieldType::ObjectId(AccountKind::TYPE),
            RestrictionFunction::Ge,
            RestrictionArgument::AccountId(crate::types::ids::AccountId::new(5).unwrap()),
            account(5)
        ));
    }

    #[test]
    fn optional_quirks_match_the_cpp() {
        let optional_int = FieldType::Optional(Box::new(FieldType::Int));
        let null = FieldValue::Optional(None);
        let five = FieldValue::Optional(Some(Box::new(FieldValue::Int(5))));

        // eq returns a bool: the null_optional reason is lost.
        let result = apply(
            optional_int.clone(),
            RestrictionFunction::Eq,
            RestrictionArgument::Int64(5),
            null.clone(),
        )
        .unwrap();
        assert!(!result.success);
        assert_eq!(reason(&result), Some(RejectionReason::PredicateWasFalse));

        // ne is the negation of that bool, so a null optional succeeds.
        assert!(passes(
            optional_int.clone(),
            RestrictionFunction::Ne,
            RestrictionArgument::Int64(5),
            null.clone()
        ));

        // The comparison functor returns int8_t: null compares as zero.
        for (function, expected) in [
            (RestrictionFunction::Lt, false),
            (RestrictionFunction::Le, true),
            (RestrictionFunction::Gt, false),
            (RestrictionFunction::Ge, true),
        ] {
            assert_eq!(
                passes(
                    optional_int.clone(),
                    function,
                    RestrictionArgument::Int64(5),
                    null.clone()
                ),
                expected,
                "{function:?}"
            );
        }

        // eq against void_t tests nullness.
        assert!(passes(
            optional_int.clone(),
            RestrictionFunction::Eq,
            RestrictionArgument::Void,
            null.clone()
        ));
        assert!(!passes(
            optional_int.clone(),
            RestrictionFunction::Eq,
            RestrictionArgument::Void,
            five.clone()
        ));

        // in fails on null; not_in succeeds.
        assert!(!passes(
            optional_int.clone(),
            RestrictionFunction::In,
            int_set(&[5]),
            null.clone()
        ));
        assert!(passes(
            optional_int.clone(),
            RestrictionFunction::NotIn,
            int_set(&[5]),
            null.clone()
        ));
        // has_all and has_none both fail on null (the inner type must be a
        // container for the predicate to be constructible at all).
        let optional_list =
            FieldType::Optional(Box::new(FieldType::FlatSet(Box::new(FieldType::Int))));
        assert!(!passes(
            optional_list.clone(),
            RestrictionFunction::HasAll,
            int_set(&[5]),
            null.clone()
        ));
        assert!(!passes(
            optional_list,
            RestrictionFunction::HasNone,
            int_set(&[5]),
            null
        ));
    }

    #[test]
    fn has_none_on_an_optional_checks_has_all() {
        // The C++ predicate_has_none<optional<T>, A> inherits
        // predicate_has_all<T, A>. The field {1,2} therefore "has none" of
        // {1,2} (it has all of them), and fails against {1,3}.
        let optional_set =
            FieldType::Optional(Box::new(FieldType::FlatSet(Box::new(FieldType::Int))));
        let value = FieldValue::Optional(Some(Box::new(int_flat_set(&[1, 2]))));
        assert!(passes(
            optional_set.clone(),
            RestrictionFunction::HasNone,
            int_set(&[1, 2]),
            value.clone()
        ));
        assert!(!passes(
            optional_set,
            RestrictionFunction::HasNone,
            int_set(&[1, 3]),
            value
        ));
    }

    #[test]
    fn list_functions() {
        // Scalar membership.
        assert!(passes(
            FieldType::Int,
            RestrictionFunction::In,
            int_set(&[1, 2]),
            FieldValue::Int(2)
        ));
        assert!(!passes(
            FieldType::Int,
            RestrictionFunction::In,
            int_set(&[1, 2]),
            FieldValue::Int(3)
        ));
        assert!(passes(
            FieldType::Int,
            RestrictionFunction::NotIn,
            int_set(&[1, 2]),
            FieldValue::Int(3)
        ));

        // A string is a container of (signed) chars.
        assert!(passes(
            FieldType::String,
            RestrictionFunction::In,
            int_set(&[97, 98]),
            FieldValue::String("ab".into())
        ));
        assert!(!passes(
            FieldType::String,
            RestrictionFunction::In,
            int_set(&[97]),
            FieldValue::String("ab".into())
        ));
        assert!(passes(
            FieldType::String,
            RestrictionFunction::NotIn,
            int_set(&[99]),
            FieldValue::String("ab".into())
        ));

        // A flat_set field is a subset of the argument for in, and must have
        // an empty intersection for not_in.
        let flat = FieldType::FlatSet(Box::new(FieldType::Int));
        assert!(passes(
            flat.clone(),
            RestrictionFunction::In,
            int_set(&[1, 2, 3]),
            int_flat_set(&[1, 2])
        ));
        assert!(!passes(
            flat.clone(),
            RestrictionFunction::In,
            int_set(&[1, 2, 3]),
            int_flat_set(&[1, 4])
        ));
        assert!(!passes(
            flat.clone(),
            RestrictionFunction::NotIn,
            int_set(&[1, 2, 3]),
            int_flat_set(&[1, 4])
        ));
        assert!(passes(
            flat.clone(),
            RestrictionFunction::NotIn,
            int_set(&[1, 2, 3]),
            int_flat_set(&[7])
        ));

        // has_all / has_none, including the size shortcut.
        assert!(passes(
            flat.clone(),
            RestrictionFunction::HasAll,
            int_set(&[2, 3]),
            int_flat_set(&[1, 2, 3])
        ));
        assert!(!passes(
            flat.clone(),
            RestrictionFunction::HasAll,
            int_set(&[2, 4]),
            int_flat_set(&[1, 2, 3])
        ));
        assert!(!passes(
            flat.clone(),
            RestrictionFunction::HasAll,
            int_set(&[1, 2]),
            int_flat_set(&[1])
        ));
        assert!(passes(
            flat.clone(),
            RestrictionFunction::HasNone,
            int_set(&[4, 5]),
            int_flat_set(&[1, 2])
        ));
        assert!(!passes(
            flat,
            RestrictionFunction::HasNone,
            int_set(&[2, 5]),
            int_flat_set(&[1, 2])
        ));
    }

    #[test]
    fn attribute_assertions() {
        // A field with no reflected members cannot be the target of attr.
        assert!(matches!(
            apply(
                FieldType::Int,
                RestrictionFunction::Attr,
                RestrictionArgument::VectorRestriction(Vec::new()),
                FieldValue::Int(0)
            ),
            Err(PredicateError::InvalidRestrictionReferencesMemberOfNonObject { .. })
        ));
        // object_id's only member is an unsigned_int, which cannot be compared
        // to any restriction argument.
        assert!(matches!(
            apply(
                FieldType::ObjectId(AccountKind::TYPE),
                RestrictionFunction::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(1),
                )]),
                FieldValue::ObjectId {
                    type_number: AccountKind::TYPE,
                    instance: crate::types::ids::AccountId::new(1).unwrap().instance,
                },
            ),
            Err(PredicateError::InvalidTypesForPredicate)
        ));
        // attr needs a restriction list.
        assert!(matches!(
            apply(
                FieldType::Int,
                RestrictionFunction::Attr,
                RestrictionArgument::Int64(1),
                FieldValue::Int(0)
            ),
            Err(PredicateError::ArgumentMustBeRestrictionList)
        ));
        // An empty attribute assertion is not allowed.
        assert!(matches!(
            apply(
                FieldType::ObjectId(AccountKind::TYPE),
                RestrictionFunction::Attr,
                RestrictionArgument::VectorRestriction(Vec::new()),
                FieldValue::ObjectId {
                    type_number: AccountKind::TYPE,
                    instance: 0,
                },
            ),
            Err(PredicateError::EmptyRestrictionList)
        ));
    }

    #[test]
    fn variant_assertions() {
        let types = vec![FieldType::ObjectId(AccountKind::TYPE)];
        let variant_field = FieldType::StaticVariant(types.clone());
        let value = FieldValue::StaticVariant {
            which: 0,
            value: Box::new(FieldValue::ObjectId {
                type_number: AccountKind::TYPE,
                instance: 4,
            }),
        };
        // Empty restrictions are allowed inside a variant assertion.
        assert!(passes(
            variant_field.clone(),
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((0, Vec::new())),
            value.clone()
        ));
        // The value's actual tag is checked again.
        let result = apply(
            variant_field.clone(),
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((0, Vec::new())),
            FieldValue::StaticVariant {
                which: 1,
                value: Box::new(FieldValue::Int(1)),
            },
        )
        .unwrap();
        assert!(!result.success);
        assert_eq!(reason(&result), Some(RejectionReason::IncorrectVariantType));
        // Out-of-range tags are rejected while building.
        assert!(matches!(
            apply(
                variant_field.clone(),
                RestrictionFunction::VariantAssert,
                RestrictionArgument::VariantAssert((5, Vec::new())),
                value.clone()
            ),
            Err(PredicateError::InvalidVariantTag { tag: 5, count: 1 })
        ));
        // The argument must be a variant assertion.
        assert!(matches!(
            apply(
                variant_field.clone(),
                RestrictionFunction::VariantAssert,
                RestrictionArgument::Int64(0),
                value
            ),
            Err(PredicateError::ArgumentMustBeVariantAssertion)
        ));
        // A non-variant field is rejected.
        assert!(matches!(
            apply(
                FieldType::Int,
                RestrictionFunction::VariantAssert,
                RestrictionArgument::VariantAssert((0, Vec::new())),
                FieldValue::Int(0)
            ),
            Err(PredicateError::InvalidVariantAssertionOnNonVariant { field: "integral" })
        ));
        // An optional variant keeps null_optional, since it returns a
        // predicate_result directly.
        let optional_variant = FieldType::Optional(Box::new(variant_field));
        let result = apply(
            optional_variant,
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((0, Vec::new())),
            FieldValue::Optional(None),
        )
        .unwrap();
        assert!(!result.success);
        assert_eq!(reason(&result), Some(RejectionReason::NullOptional));
    }

    #[test]
    fn logical_or_collects_branch_rejections() {
        let types = [FieldType::Int];
        let branches = vec![
            vec![Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(1),
            )],
            vec![Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(2),
            )],
        ];
        let restriction = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::LogicalOr,
            RestrictionArgument::VectorVectorRestriction(branches.clone()),
        );
        assert!(
            run_restrictions(
                &types,
                vec![FieldValue::Int(2)],
                vec![restriction.clone()],
                true
            )
            .unwrap()
            .success
        );
        let result =
            run_restrictions(&types, vec![FieldValue::Int(3)], vec![restriction], true).unwrap();
        assert!(!result.success);
        // Built innermost-first: the OR's branch list, then its index.
        assert_eq!(result.rejection_path.len(), 2);
        assert!(matches!(
            result.rejection_path[0],
            RejectionIndicator::Branches(_)
        ));
        assert_eq!(result.rejection_path[1], RejectionIndicator::Index(0));

        // At least two branches, and none may be empty.
        let one = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::LogicalOr,
            RestrictionArgument::VectorVectorRestriction(vec![vec![Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(1),
            )]]),
        );
        assert!(matches!(
            run_restrictions(&types, vec![FieldValue::Int(1)], vec![one], true),
            Err(PredicateError::LogicalOrNeedsTwoBranches)
        ));
        let empty = Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::LogicalOr,
            RestrictionArgument::VectorVectorRestriction(vec![Vec::new(), Vec::new()]),
        );
        assert!(matches!(
            run_restrictions(&types, vec![FieldValue::Int(1)], vec![empty], true),
            Err(PredicateError::EmptyRestrictionList)
        ));
    }

    #[test]
    fn empty_lists_are_allowed_only_where_the_cpp_allows_them() {
        assert!(
            run_restrictions(
                &[FieldType::Int],
                vec![FieldValue::Int(0)],
                Vec::new(),
                true
            )
            .unwrap()
            .success
        );
        assert!(matches!(
            run_restrictions(
                &[FieldType::Int],
                vec![FieldValue::Int(0)],
                Vec::new(),
                false
            ),
            Err(PredicateError::EmptyRestrictionList)
        ));
    }

    #[test]
    fn malformed_restrictions_are_rejected_while_building() {
        let types = [FieldType::Int];
        let values = || vec![FieldValue::Int(0)];
        // Member index out of range.
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction::new(
                    UnsignedInt(5),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(0)
                )],
                true
            ),
            Err(PredicateError::InvalidMemberIndex {
                index: 5,
                member_count: 1
            })
        ));
        // Unknown function tag.
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction {
                    member_index: UnsignedInt(0),
                    restriction_type: UnsignedInt(13),
                    argument: RestrictionArgument::Int64(0),
                    extensions: Default::default(),
                }],
                true
            ),
            Err(PredicateError::InvalidFunctionType(13))
        ));
        // The argument is not in the function's typelist.
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::VectorRestriction(Vec::new())
                )],
                true
            ),
            Err(PredicateError::UnsupportedArgumentType {
                function: "func_eq",
                ..
            })
        ));
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Lt,
                    RestrictionArgument::Bool(true)
                )],
                true
            ),
            Err(PredicateError::UnsupportedArgumentType {
                function: "func_lt",
                ..
            })
        ));
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::In,
                    RestrictionArgument::Int64(1)
                )],
                true
            ),
            Err(PredicateError::UnsupportedArgumentType {
                function: "func_in",
                ..
            })
        ));
        // Field/argument mismatch inside an accepted typelist.
        assert!(matches!(
            run_restrictions(
                &[FieldType::Bool],
                vec![FieldValue::Bool(true)],
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(0)
                )],
                true
            ),
            Err(PredicateError::InvalidTypesForPredicate)
        ));
        // logical_or needs its argument shape.
        assert!(matches!(
            run_restrictions(
                &types,
                values(),
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::LogicalOr,
                    RestrictionArgument::Int64(0)
                )],
                true
            ),
            Err(PredicateError::ArgumentMustBeRestrictionList)
        ));
    }

    #[test]
    fn rejection_paths_reverse_recursively() {
        let mut result = PredicateResult {
            success: false,
            rejection_path: vec![
                RejectionIndicator::Branches(vec![PredicateResult {
                    success: false,
                    rejection_path: vec![
                        RejectionIndicator::Reason(RejectionReason::NullOptional),
                        RejectionIndicator::Index(3),
                    ],
                }]),
                RejectionIndicator::Index(7),
            ],
        };
        result.reverse_path();
        assert_eq!(result.rejection_path[0], RejectionIndicator::Index(7));
        match &result.rejection_path[1] {
            RejectionIndicator::Branches(branches) => {
                assert_eq!(
                    branches[0].rejection_path,
                    vec![
                        RejectionIndicator::Index(3),
                        RejectionIndicator::Reason(RejectionReason::NullOptional),
                    ]
                );
            }
            other => panic!("unexpected indicator: {other:?}"),
        }
        // A success is unchanged.
        let mut success = PredicateResult::success();
        success.reverse_path();
        assert_eq!(success, PredicateResult::success());
    }

    struct PairObject {
        first: i64,
        second: i64,
    }

    impl RestrictionObject for PairObject {
        fn field_types() -> Vec<FieldType> {
            vec![FieldType::Int, FieldType::Int]
        }

        fn field(&self, index: usize) -> FieldValue {
            match index {
                0 => FieldValue::Int(self.first as i128),
                1 => FieldValue::Int(self.second as i128),
                _ => FieldValue::Void,
            }
        }
    }

    #[test]
    fn get_restriction_predicate_reverses_the_path() {
        let restrictions = vec![
            Restriction::new(
                UnsignedInt(0),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(0),
            ),
            Restriction::new(
                UnsignedInt(1),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(5),
            ),
        ];
        let predicate = get_restriction_predicate::<PairObject>(restrictions.clone()).unwrap();
        assert!(
            predicate(&PairObject {
                first: 0,
                second: 5
            })
            .success
        );
        let result = predicate(&PairObject {
            first: 0,
            second: 4,
        });
        assert!(!result.success);
        assert_eq!(
            result.rejection_path,
            vec![
                RejectionIndicator::Index(1),
                RejectionIndicator::Reason(RejectionReason::PredicateWasFalse),
            ]
        );
        // Empty restrictions are allowed at the operation level.
        let predicate = get_restriction_predicate::<PairObject>(Vec::new()).unwrap();
        assert!(
            predicate(&PairObject {
                first: 0,
                second: 0
            })
            .success
        );
        // An out-of-range member is rejected.
        assert!(
            get_restriction_predicate::<PairObject>(vec![Restriction::new(
                UnsignedInt(9),
                RestrictionFunction::Eq,
                RestrictionArgument::Int64(0)
            )])
            .is_err()
        );
    }

    #[test]
    fn flat_set_equality_is_order_insensitive() {
        assert!(passes(
            FieldType::FlatSet(Box::new(FieldType::Int)),
            RestrictionFunction::Eq,
            int_set(&[1, 2]),
            FieldValue::FlatSet(vec![FieldValue::Int(2), FieldValue::Int(1)])
        ));
    }

    #[test]
    fn logical_or_paths_reverse_through_the_public_entry_point() {
        let restrictions = vec![Restriction::new(
            UnsignedInt(0),
            RestrictionFunction::LogicalOr,
            RestrictionArgument::VectorVectorRestriction(vec![
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(1),
                )],
                vec![Restriction::new(
                    UnsignedInt(0),
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(2),
                )],
            ]),
        )];
        let predicate = get_restriction_predicate::<PairObject>(restrictions).unwrap();
        let result = predicate(&PairObject {
            first: 3,
            second: 0,
        });
        assert!(!result.success);
        assert_eq!(result.rejection_path.len(), 2);
        assert_eq!(result.rejection_path[0], RejectionIndicator::Index(0));
        match &result.rejection_path[1] {
            RejectionIndicator::Branches(branches) => {
                assert_eq!(branches.len(), 2);
                for branch in branches {
                    assert!(!branch.success);
                    assert_eq!(
                        branch.rejection_path,
                        vec![
                            RejectionIndicator::Index(0),
                            RejectionIndicator::Reason(RejectionReason::PredicateWasFalse),
                        ]
                    );
                }
            }
            other => panic!("unexpected indicator: {other:?}"),
        }
    }

    #[test]
    fn predicate_result_variant_round_trip() {
        let result = PredicateResult {
            success: false,
            rejection_path: vec![
                RejectionIndicator::Index(0),
                RejectionIndicator::Branches(vec![PredicateResult {
                    success: false,
                    rejection_path: vec![
                        RejectionIndicator::Index(0),
                        RejectionIndicator::Reason(RejectionReason::PredicateWasFalse),
                    ],
                }]),
            ],
        };
        let variant = result.to_variant(16).unwrap();
        let back = PredicateResult::from_variant(&variant, 16).unwrap();
        assert_eq!(back, result);

        // An enum is a string in JSON, as FC_REFLECT_ENUM writes it.
        let indicator = RejectionIndicator::Reason(RejectionReason::NullOptional)
            .to_variant(4)
            .unwrap();
        let array = indicator.get_array().unwrap();
        assert_eq!(array[1].as_string().unwrap(), "null_optional");
        assert_eq!(
            RejectionIndicator::from_variant(&indicator, 4).unwrap(),
            RejectionIndicator::Reason(RejectionReason::NullOptional)
        );
        // from_variant also accepts the numeric enum form.
        assert_eq!(
            RejectionReason::from_variant(&Variant::Int64(2), 4).unwrap(),
            RejectionReason::IncorrectVariantType
        );
        assert!(RejectionReason::from_variant(&Variant::Int64(9), 4).is_err());
        assert!(RejectionReason::from_variant(&Variant::String("nope".into()), 4).is_err());
        // A short array leaves the static_variant's first alternative.
        let short = Variant::Array(vec![Variant::Int64(0)]);
        assert_eq!(
            RejectionIndicator::from_variant(&short, 4).unwrap(),
            RejectionIndicator::Index(0)
        );
        assert_eq!(
            RejectionIndicator::from_variant(&short, 0),
            Err(VariantError::RecursionDepthExceeded)
        );
    }

    #[test]
    fn field_type_properties_match_the_cpp_traits() {
        assert!(FieldType::Int.is_integral());
        assert!(!FieldType::Bool.is_integral());
        assert!(!FieldType::UnsignedInt.is_integral());
        assert!(FieldType::String.is_container());
        assert!(FieldType::FlatSet(Box::new(FieldType::Int)).is_container());
        assert!(FieldType::Vector(Box::new(FieldType::Int)).is_container());
        assert!(!FieldType::Int.is_container());
        assert!(FieldType::FlatSet(Box::new(FieldType::Int)).is_flat_set());
        assert!(!FieldType::Vector(Box::new(FieldType::Int)).is_flat_set());
        assert_eq!(FieldType::String.element_type(), Some(FieldType::Int));
        assert_eq!(
            FieldType::Vector(Box::new(FieldType::Bool)).element_type(),
            Some(FieldType::Bool)
        );
        assert_eq!(FieldType::Int.element_type(), None);
        assert_eq!(
            FieldType::ObjectId(AccountKind::TYPE).subfield_types(),
            Some(vec![FieldType::UnsignedInt])
        );
        assert_eq!(FieldType::Int.subfield_types(), None);
        // comparable_types excludes void_t and bool-vs-int.
        assert!(comparable_types(&FieldType::Int, &FieldType::Int));
        assert!(!comparable_types(&FieldType::Void, &FieldType::Void));
        assert!(!comparable_types(&FieldType::Bool, &FieldType::Int));
        assert!(comparable_types(&FieldType::String, &FieldType::String));
    }
}
