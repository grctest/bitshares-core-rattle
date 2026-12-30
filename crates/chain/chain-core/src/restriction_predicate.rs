//! The operation side of the custom-authority restriction predicate: the
//! reflected members of each operation the C++ supports.
//!
//! The engine itself is in `protocol::custom_auths::restriction_predicate`;
//! it is generic over a [`RestrictionObject`], which chain-core cannot
//! implement for the foreign `Operation` type (the orphan rule). This module
//! therefore keeps its own small recursive type/value description and builds
//! the predicate on top of the engine's leaf predicates
//! ([`protocol::custom_auths::restriction_predicate::create_predicate_function`]),
//! mirroring the C++ `restrictions_to_predicate` / `create_field_predicate` /
//! `attribute_assertion` / `variant_assertion` layers. It then reverses the
//! rejection path like the C++ wrapper.
//!
//! The protocol engine's [`FieldType`] can express a type's *leaf* form, and
//! only `object_id` carries reflected members there. The C++ restriction
//! engine, however, accepts attribute assertions into any reflected struct:
//! `asset` (`amount`, `asset_id`), `price` (`base`, `quote`), `authority`
//! (`weight_threshold`, ...), and the payload of `extension<T>`. [`FieldKind`]
//! adds the missing "reflected object" case locally, so those restrictions are
//! accepted instead of being rejected as restrictions on a non-object type.
//!
//! Which operations are supported, and the member order, is
//! `libraries/protocol/custom_authorities/sliced_lists.hxx` plus each
//! operation's `FC_REFLECT`. Unsupported operations throw
//! "Unsupported operation detected!", as in the C++.

use protocol::custom_auths::predicate::{
    FieldPredicate, FieldType, FieldValue, PredicateResult, RejectionIndicator, RejectionReason,
};
use protocol::custom_auths::restriction::{
    Restriction, RestrictionArgument, RestrictionFunction,
};
use protocol::custom_auths::restriction_predicate::create_predicate_function as protocol_create_predicate_function;
use protocol::core::operations::Operation;

use crate::database::ChainError;
use crate::prelude::ObjectIdKind;

/// The predicate the C++ stores in a custom authority: it takes an operation
/// of the authority's type.
pub type OperationPredicate = Box<dyn Fn(&Operation) -> PredicateResult>;

/// A predicate over one field value of the local model.
type DataPredicate = Box<dyn Fn(FieldData) -> PredicateResult>;

// ---------------------------------------------------------------------------
// A recursive type and value description
// ---------------------------------------------------------------------------

/// The static type of a restricted value.
///
/// [`FieldType`] is the protocol engine's leaf vocabulary; the other variants
/// are the reflected-object structure that the C++ templates see through
/// `FC_REFLECT`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FieldKind {
    /// A type the protocol predicate engine models directly.
    Leaf(FieldType),
    /// A reflected struct: its members in declaration order.
    Object(Vec<FieldKind>),
    /// `fc::optional<T>`.
    Optional(Box<FieldKind>),
    /// `graphene::protocol::extension<T>`.
    Extension(Box<FieldKind>),
    /// `fc::static_variant<Ts...>`.
    Variant(Vec<FieldKind>),
}

/// A runtime value matching a [`FieldKind`].
#[derive(Clone, Debug)]
enum FieldData {
    /// A value of a leaf type.
    Leaf(FieldValue),
    /// The member values of a reflected struct.
    Object(Vec<FieldData>),
    /// `fc::optional<T>`.
    Optional(Option<Box<FieldData>>),
    /// `graphene::protocol::extension<T>`.
    Extension(Box<FieldData>),
    /// `fc::static_variant<Ts...>`: the tag and the active alternative.
    Variant {
        which: usize,
        value: Box<FieldData>,
    },
}

fn leaf(field_type: FieldType) -> FieldKind {
    FieldKind::Leaf(field_type)
}

fn object(fields: Vec<FieldKind>) -> FieldKind {
    FieldKind::Object(fields)
}

fn optional(inner: FieldKind) -> FieldKind {
    FieldKind::Optional(Box::new(inner))
}

fn extension(inner: FieldKind) -> FieldKind {
    FieldKind::Extension(Box::new(inner))
}

fn variant(types: Vec<FieldKind>) -> FieldKind {
    FieldKind::Variant(types)
}

fn flat_set_of(element: FieldType) -> FieldKind {
    leaf(FieldType::FlatSet(Box::new(element)))
}

fn vector_of(element: FieldType) -> FieldKind {
    leaf(FieldType::Vector(Box::new(element)))
}

fn leaf_value(value: FieldValue) -> FieldData {
    FieldData::Leaf(value)
}

/// The protocol leaf value of a local value, when it has one: objects and
/// struct variants do not.
fn to_field_value(data: &FieldData) -> Option<FieldValue> {
    match data {
        FieldData::Leaf(value) => Some(value.clone()),
        // The only predicates that run on an optional whose inner type is
        // not representable are the void_t null checks, which never look at
        // the present value, so void_t stands in for it.
        FieldData::Optional(value) => Some(FieldValue::Optional(match value {
            Some(inner) => Some(Box::new(to_field_value(inner).unwrap_or(FieldValue::Void))),
            None => None,
        })),
        FieldData::Extension(value) => {
            Some(FieldValue::Extension(Box::new(to_field_value(value)?)))
        }
        FieldData::Object(_) | FieldData::Variant { .. } => None,
    }
}

/// Lift a protocol leaf predicate to the local value model.
fn wrap_leaf_predicate(predicate: FieldPredicate) -> DataPredicate {
    Box::new(move |field| match to_field_value(&field) {
        Some(value) => predicate(value),
        None => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
    })
}

fn object_value(values: Vec<FieldData>) -> FieldData {
    FieldData::Object(values)
}

fn optional_value<T>(value: &Option<T>, f: impl FnOnce(&T) -> FieldData) -> FieldData {
    FieldData::Optional(value.as_ref().map(|inner| Box::new(f(inner))))
}

/// The payload of either `Extension<T>` type (protocol-auth's and
/// protocol-asset's).
trait ExtensionPayload {
    type Value;

    fn payload(&self) -> &Self::Value;
}

impl<T: protocol::auth::compat::ExtensionValue> ExtensionPayload
    for protocol::auth::compat::Extension<T>
{
    type Value = T;

    fn payload(&self) -> &T {
        &self.value
    }
}

impl<T: protocol::asset::ext::ExtensionValue> ExtensionPayload
    for protocol::asset::ext::Extension<T>
{
    type Value = T;

    fn payload(&self) -> &T {
        &self.value
    }
}

fn extension_value<E: ExtensionPayload>(
    value: &E,
    f: impl FnOnce(&E::Value) -> FieldData,
) -> FieldData {
    FieldData::Extension(Box::new(f(value.payload())))
}

/// The leaf type of a kind, when the whole kind has one.
fn to_leaf(kind: &FieldKind) -> Option<FieldType> {
    match kind {
        FieldKind::Leaf(field_type) => Some(field_type.clone()),
        FieldKind::Optional(inner) => Some(FieldType::Optional(Box::new(to_leaf(inner)?))),
        FieldKind::Extension(inner) => Some(FieldType::Extension(Box::new(to_leaf(inner)?))),
        FieldKind::Object(_) | FieldKind::Variant(_) => None,
    }
}

// ---------------------------------------------------------------------------
// The predicate layers
// ---------------------------------------------------------------------------

fn invalid_types() -> ChainError {
    ChainError::Assert("Invalid types for predicate".to_string())
}

fn non_object(kind: &FieldKind) -> ChainError {
    let name = match kind {
        FieldKind::Leaf(field_type) => field_type.name(),
        FieldKind::Object(_) => "object",
        FieldKind::Optional(_) => "optional",
        FieldKind::Extension(_) => "extension",
        FieldKind::Variant(_) => "static_variant",
    };
    ChainError::Assert(format!(
        "Invalid restriction references member of non-object type {name}"
    ))
}

/// `restrictions_to_predicate<Object>(rs, allow_empty)`.
fn build_object_predicate<T: 'static>(
    restrictions: Vec<Restriction>,
    allow_empty: bool,
    field_types: &[FieldKind],
    get_field: impl Fn(&T, usize) -> FieldData + Clone + 'static,
) -> Result<Box<dyn Fn(&T) -> PredicateResult>, ChainError> {
    if !allow_empty && restrictions.is_empty() {
        return Err(ChainError::Assert(
            "Empty attribute assertions and logical OR branches are not permitted".to_string(),
        ));
    }

    let mut predicates: Vec<Box<dyn Fn(&T) -> PredicateResult>> = Vec::new();
    for restriction in restrictions {
        if restriction.restriction_type.0 == RestrictionFunction::LogicalOr.as_u64() {
            match &restriction.argument {
                RestrictionArgument::VectorVectorRestriction(branches) => {
                    predicates.push(create_logical_or_predicate(
                        branches.clone(),
                        field_types,
                        get_field.clone(),
                    )?);
                }
                _ => {
                    return Err(ChainError::Assert(
                        "Restriction argument for logical OR function type must be list of restriction lists."
                            .to_string(),
                    ))
                }
            }
        } else {
            predicates.push(create_field_predicate(
                restriction,
                field_types,
                get_field.clone(),
            )?);
        }
    }

    Ok(Box::new(move |object: &T| {
        for (index, predicate) in predicates.iter().enumerate() {
            let mut result = predicate(object);
            if !result.success {
                result.rejection_path.push(RejectionIndicator::Index(index));
                return result;
            }
        }
        PredicateResult::success()
    }))
}

/// `create_field_predicate<Object>`.
fn create_field_predicate<T: 'static>(
    restriction: Restriction,
    field_types: &[FieldKind],
    get_field: impl Fn(&T, usize) -> FieldData + Clone + 'static,
) -> Result<Box<dyn Fn(&T) -> PredicateResult>, ChainError> {
    let index = restriction.member_index.0;
    if index >= field_types.len() as u64 {
        return Err(ChainError::Assert(format!(
            "Invalid member index {index} for object with {} members",
            field_types.len()
        )));
    }
    let predicate = create_predicate_function(
        &field_types[index as usize],
        restriction.restriction_type.0,
        restriction.argument,
    )?;
    Ok(Box::new(move |object: &T| {
        predicate(get_field(object, index as usize))
    }))
}

/// `create_logical_or_predicate<Object>`.
fn create_logical_or_predicate<T: 'static>(
    branches: Vec<Vec<Restriction>>,
    field_types: &[FieldKind],
    get_field: impl Fn(&T, usize) -> FieldData + Clone + 'static,
) -> Result<Box<dyn Fn(&T) -> PredicateResult>, ChainError> {
    if branches.len() < 2 {
        return Err(ChainError::Assert(
            "Logical OR must have at least two branches".to_string(),
        ));
    }
    let mut predicates = Vec::with_capacity(branches.len());
    for branch in branches {
        predicates.push(build_object_predicate(
            branch,
            false,
            field_types,
            get_field.clone(),
        )?);
    }
    Ok(Box::new(move |object: &T| {
        let mut rejections = Vec::new();
        for predicate in &predicates {
            let result = predicate(object);
            if result.success {
                return PredicateResult::success();
            }
            rejections.push(result);
        }
        PredicateResult::rejection_branches(rejections)
    }))
}

/// `create_predicate_function<Field>(function, argument)`.
fn create_predicate_function(
    kind: &FieldKind,
    function: u64,
    argument: RestrictionArgument,
) -> Result<DataPredicate, ChainError> {
    let function = RestrictionFunction::from_u64(function).ok_or_else(|| {
        ChainError::Assert(format!("Invalid function type {function}"))
    })?;
    match function {
        RestrictionFunction::Attr => match argument {
            RestrictionArgument::VectorRestriction(restrictions) => {
                attribute_assertion(kind.clone(), restrictions)
            }
            _ => Err(ChainError::Assert(
                "Argument type for attribute assertion must be restriction list".to_string(),
            )),
        },
        RestrictionFunction::VariantAssert => match argument {
            RestrictionArgument::VariantAssert((tag, restrictions)) => {
                variant_assertion(kind.clone(), tag, restrictions)
            }
            _ => Err(ChainError::Assert(
                "Argument type for attribute assertion must be pair of variant tag and restriction list"
                    .to_string(),
            )),
        },
        RestrictionFunction::LogicalOr => Err(ChainError::Assert(
            "Invalid function type on restriction".to_string(),
        )),
        other => create_leaf_predicate(kind, other, argument),
    }
}

/// The predicates selected by the C++ template for a field type: the protocol
/// engine has the leaf specializations, and this module adds the optional
/// delegation around them.
fn create_leaf_predicate(
    kind: &FieldKind,
    function: RestrictionFunction,
    argument: RestrictionArgument,
) -> Result<DataPredicate, ChainError> {
    match kind {
        FieldKind::Leaf(field_type) => {
            let predicate =
                protocol_create_predicate_function(field_type, function.as_u64(), argument)
                    .map_err(|error| ChainError::Assert(error.to_string()))?;
            Ok(wrap_leaf_predicate(predicate))
        }
        FieldKind::Optional(inner) => {
            // predicate_eq<fc::optional<Field>, void_t, void>: a null check
            // that works whatever the inner type is.
            if matches!(function, RestrictionFunction::Eq | RestrictionFunction::Ne)
                && matches!(argument, RestrictionArgument::Void)
            {
                let predicate = protocol_create_predicate_function(
                    &FieldType::Optional(Box::new(FieldType::Void)),
                    function.as_u64(),
                    argument,
                )
                .map_err(|error| ChainError::Assert(error.to_string()))?;
                return Ok(wrap_leaf_predicate(predicate));
            }
            // predicate_<fn><fc::optional<Field>, Argument> delegates to the
            // inner type when it is comparable.
            let inner_leaf = to_leaf(inner).ok_or_else(invalid_types)?;
            let predicate = protocol_create_predicate_function(
                &FieldType::Optional(Box::new(inner_leaf)),
                function.as_u64(),
                argument,
            )
            .map_err(|error| ChainError::Assert(error.to_string()))?;
            Ok(wrap_leaf_predicate(predicate))
        }
        // extension<T> has no comparison predicate: only attribute assertions
        // reach its payload.
        FieldKind::Extension(_) | FieldKind::Object(_) | FieldKind::Variant(_) => {
            Err(invalid_types())
        }
    }
}

/// `attribute_assertion<Field>::create`.
fn attribute_assertion(
    kind: FieldKind,
    restrictions: Vec<Restriction>,
) -> Result<DataPredicate, ChainError> {
    match kind {
        // attribute_assertion<fc::optional<Field>>
        FieldKind::Optional(inner) => {
            let inner_predicate = attribute_assertion(*inner, restrictions)?;
            Ok(Box::new(move |field| match field {
                FieldData::Optional(Some(value)) => inner_predicate(*value),
                FieldData::Optional(None) => {
                    PredicateResult::rejection(RejectionReason::NullOptional)
                }
                _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
            }))
        }
        // attribute_assertion<extension<Extension>>
        FieldKind::Extension(inner) => {
            let inner_predicate = attribute_assertion(*inner, restrictions)?;
            Ok(Box::new(move |field| match field {
                FieldData::Extension(value) => inner_predicate(*value),
                _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
            }))
        }
        // attribute_assertion<Field>: a reflected struct.
        FieldKind::Object(fields) => {
            let predicate = build_object_predicate(
                restrictions,
                false,
                &fields,
                |value: &FieldData, index: usize| match value {
                    FieldData::Object(members) => members[index].clone(),
                    _ => FieldData::Leaf(FieldValue::Void),
                },
            )?;
            Ok(Box::new(move |value| predicate(&value)))
        }
        leaf_or_variant => Err(non_object(&leaf_or_variant)),
    }
}

/// `variant_assertion<Variant>::create`.
fn variant_assertion(
    kind: FieldKind,
    tag: i64,
    restrictions: Vec<Restriction>,
) -> Result<DataPredicate, ChainError> {
    match kind {
        FieldKind::Variant(types) => {
            let predicate = variant_value_predicate(&types, tag, restrictions)?;
            Ok(Box::new(move |field| match field {
                FieldData::Variant { which, value } => predicate(which, *value),
                _ => PredicateResult::rejection(RejectionReason::IncorrectVariantType),
            }))
        }
        FieldKind::Optional(inner) => match *inner {
            FieldKind::Variant(types) => {
                let predicate = variant_value_predicate(&types, tag, restrictions)?;
                Ok(Box::new(move |field| match field {
                    FieldData::Optional(Some(value)) => match *value {
                        FieldData::Variant { which, value } => predicate(which, *value),
                        _ => PredicateResult::rejection(RejectionReason::IncorrectVariantType),
                    },
                    FieldData::Optional(None) => {
                        PredicateResult::rejection(RejectionReason::NullOptional)
                    }
                    _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
                }))
            }
            _ => Err(ChainError::Assert(
                "Invalid variant assertion on non-variant field optional".to_string(),
            )),
        },
        other => Err(ChainError::Assert(format!(
            "Invalid variant assertion on non-variant field {}",
            match &other {
                FieldKind::Leaf(field_type) => field_type.name(),
                FieldKind::Object(_) => "object",
                FieldKind::Optional(_) => "optional",
                FieldKind::Extension(_) => "extension",
                FieldKind::Variant(_) => "static_variant",
            }
        ))),
    }
}

/// The per-tag part of a variant assertion: check the tag, then apply the
/// restrictions to the alternative.
fn variant_value_predicate(
    types: &[FieldKind],
    tag: i64,
    restrictions: Vec<Restriction>,
) -> Result<Box<dyn Fn(usize, FieldData) -> PredicateResult>, ChainError> {
    if tag < 0 || tag as usize >= types.len() {
        return Err(ChainError::Assert(format!(
            "Invalid variant tag {tag} for variant with {} types",
            types.len()
        )));
    }
    let expected = tag as usize;
    // `restrictions_to_predicate<Value>(rs, true)`: a reflected alternative
    // gets its member predicate, anything else can only take an empty list
    // (the C++ throws on the first member access).
    let predicate = match &types[expected] {
        FieldKind::Object(fields) => {
            build_object_predicate(
                restrictions,
                true,
                fields,
                |value: &FieldData, index: usize| match value {
                    FieldData::Object(members) => members[index].clone(),
                    _ => FieldData::Leaf(FieldValue::Void),
                },
            )?
        }
        _ => {
            if restrictions.is_empty() {
                Box::new(|_: &FieldData| PredicateResult::success())
            } else {
                return Err(non_object(&types[expected]));
            }
        }
    };
    Ok(Box::new(move |which, value| {
        if which == expected {
            predicate(&value)
        } else {
            PredicateResult::rejection(RejectionReason::IncorrectVariantType)
        }
    }))
}

// ---------------------------------------------------------------------------
// The protocol types the supported operations use
// ---------------------------------------------------------------------------

fn account_kind() -> FieldKind {
    leaf(FieldType::ObjectId(protocol::types::ids::AccountKind::TYPE))
}

fn account_value(id: protocol::types::ids::AccountId) -> FieldData {
    leaf_value(FieldValue::ObjectId {
        type_number: protocol::types::ids::AccountKind::TYPE,
        instance: id.instance,
    })
}

fn asset_id_kind() -> FieldKind {
    leaf(FieldType::ObjectId(protocol::types::ids::AssetKind::TYPE))
}

fn asset_id_field_value(id: protocol::types::ids::AssetId) -> FieldValue {
    FieldValue::ObjectId {
        type_number: protocol::types::ids::AssetKind::TYPE,
        instance: id.instance,
    }
}

fn asset_id_value(id: protocol::types::ids::AssetId) -> FieldData {
    leaf_value(asset_id_field_value(id))
}

fn limit_order_kind() -> FieldKind {
    leaf(FieldType::ObjectId(protocol::types::ids::LimitOrderKind::TYPE))
}

fn limit_order_value(id: protocol::types::ids::LimitOrderId) -> FieldData {
    leaf_value(id_value(id))
}

fn witness_kind() -> FieldKind {
    leaf(FieldType::ObjectId(protocol::types::ids::WitnessKind::TYPE))
}

fn witness_value(id: protocol::types::ids::WitnessId) -> FieldData {
    leaf_value(id_value(id))
}

fn vesting_balance_kind() -> FieldKind {
    leaf(FieldType::ObjectId(
        protocol::types::ids::VestingBalanceKind::TYPE,
    ))
}

fn vesting_balance_value(id: protocol::types::ids::VestingBalanceId) -> FieldData {
    leaf_value(id_value(id))
}

fn htlc_kind() -> FieldKind {
    leaf(FieldType::ObjectId(protocol::types::ids::HtlcKind::TYPE))
}

fn htlc_value(id: protocol::types::ids::HtlcId) -> FieldData {
    leaf_value(id_value(id))
}

fn id_value<T: protocol::types::object_id::ObjectIdKind>(
    id: protocol::types::object_id::TypedObjectId<T>,
) -> FieldValue {
    FieldValue::ObjectId {
        type_number: T::TYPE,
        instance: id.instance,
    }
}

fn int_value(value: impl Into<i128>) -> FieldData {
    leaf_value(FieldValue::Int(value.into()))
}

fn bool_value(value: bool) -> FieldData {
    leaf_value(FieldValue::Bool(value))
}

fn time_value(seconds: u32) -> FieldData {
    leaf_value(FieldValue::TimePointSec(seconds))
}

fn string_value(value: &str) -> FieldData {
    leaf_value(FieldValue::String(value.to_string()))
}

fn public_key_value(
    key: &protocol::auth::compat::PublicKey,
) -> FieldData {
    leaf_value(FieldValue::PublicKey(
        protocol::custom_auths::restriction::PublicKey::from_bytes(&key.key_data),
    ))
}

/// `asset`: the amount and the asset id.
fn asset_kind() -> FieldKind {
    object(vec![leaf(FieldType::Int), asset_id_kind()])
}

fn asset_value(asset: &protocol::asset::asset::Asset) -> FieldData {
    object_value(vec![
        int_value(asset.amount.get()),
        asset_id_value(asset.asset_id),
    ])
}

/// `asset` in protocol-auth's compatibility module, whose amount is a plain
/// `int64_t`.
fn compat_asset_value(asset: &protocol::auth::compat::Asset) -> FieldData {
    object_value(vec![
        int_value(asset.amount),
        asset_id_value(asset.asset_id),
    ])
}

/// `price`: the base and quote assets.
fn price_kind() -> FieldKind {
    object(vec![asset_kind(), asset_kind()])
}

fn price_value(price: &protocol::asset::asset::Price) -> FieldData {
    object_value(vec![asset_value(&price.base), asset_value(&price.quote)])
}

/// `authority`: the threshold and the three auth maps.
///
/// A `flat_map`'s element is a `std::pair`, which is not reflected, so a
/// restriction on an auth map can only compare the container size; the maps
/// are described as vectors of `void_t` to preserve that outcome.
fn authority_kind() -> FieldKind {
    object(vec![
        leaf(FieldType::Int),
        vector_of(FieldType::Void),
        vector_of(FieldType::Void),
        vector_of(FieldType::Void),
    ])
}

fn authority_value(authority: &protocol::auth::authority::Authority) -> FieldData {
    let map_value = |len: usize| leaf_value(FieldValue::Vector(vec![FieldValue::Void; len]));
    object_value(vec![
        int_value(authority.weight_threshold),
        map_value(authority.account_auths.len()),
        map_value(authority.key_auths.len()),
        map_value(authority.address_auths.len()),
    ])
}

/// `memo_data`: two keys, a nonce and the encrypted message.
fn memo_kind() -> FieldKind {
    object(vec![
        leaf(FieldType::PublicKey),
        leaf(FieldType::PublicKey),
        leaf(FieldType::Int),
        vector_of(FieldType::Int),
    ])
}

fn memo_value(memo: &protocol::ops::memo::MemoData) -> FieldData {
    object_value(vec![
        public_key_value(&memo.from),
        public_key_value(&memo.to),
        int_value(memo.nonce),
        leaf_value(FieldValue::Vector(
            memo.message
                .as_slice()
                .iter()
                .map(|byte| FieldValue::Int(*byte as i8 as i128))
                .collect(),
        )),
    ])
}

/// `future_extensions`, a `static_variant<void_t>` in this workspace.
fn future_extensions_leaf() -> FieldType {
    FieldType::StaticVariant(vec![FieldType::Void])
}

fn future_extensions_value(extension: &protocol::asset::ext::FutureExtension) -> FieldValue {
    FieldValue::StaticVariant {
        which: extension.which() as usize,
        value: Box::new(FieldValue::Void),
    }
}

/// `extensions_type`: the flat set of future extensions.
fn extensions_kind() -> FieldKind {
    flat_set_of(future_extensions_leaf())
}

fn extensions_value(extensions: &protocol::asset::ext::Extensions) -> FieldData {
    leaf_value(FieldValue::FlatSet(
        extensions.0.iter().map(future_extensions_value).collect(),
    ))
}

/// The same flat set in protocol-auth's compatibility module (the account
/// options use it).
fn compat_extensions_value(extensions: &protocol::auth::compat::Extensions) -> FieldData {
    leaf_value(FieldValue::FlatSet(
        extensions
            .iter()
            .map(|extension| FieldValue::StaticVariant {
                which: extension.which() as usize,
                value: Box::new(FieldValue::Void),
            })
            .collect(),
    ))
}

/// A `flat_set<T>` value from ids.
fn flat_set_value<T: protocol::types::object_id::ObjectIdKind>(
    ids: impl Iterator<Item = protocol::types::object_id::TypedObjectId<T>>,
) -> FieldData {
    leaf_value(FieldValue::flat_set(ids.map(id_value)))
}

fn account_options_kind() -> FieldKind {
    object(vec![
        leaf(FieldType::PublicKey),
        account_kind(),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        // votes: flat_set<vote_id_type>, whose elements are structs
        flat_set_of(FieldType::Void),
        extensions_kind(),
    ])
}

fn account_options_value(options: &protocol::auth::account::AccountOptions) -> FieldData {
    object_value(vec![
        public_key_value(&options.memo_key),
        account_value(options.voting_account),
        int_value(options.num_witness),
        int_value(options.num_committee),
        leaf_value(FieldValue::FlatSet(vec![
            FieldValue::Void;
            options.votes.len()
        ])),
        compat_extensions_value(&options.extensions),
    ])
}

fn asset_options_kind() -> FieldKind {
    object(vec![
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        price_kind(),
        flat_set_of(FieldType::ObjectId(protocol::types::ids::AccountKind::TYPE)),
        flat_set_of(FieldType::ObjectId(protocol::types::ids::AccountKind::TYPE)),
        flat_set_of(FieldType::ObjectId(protocol::types::ids::AssetKind::TYPE)),
        flat_set_of(FieldType::ObjectId(protocol::types::ids::AssetKind::TYPE)),
        leaf(FieldType::String),
        extension(object(vec![
            optional(leaf(FieldType::Int)),
            optional(flat_set_of(FieldType::ObjectId(
                protocol::types::ids::AccountKind::TYPE,
            ))),
            optional(leaf(FieldType::Int)),
        ])),
    ])
}

fn asset_options_value(options: &protocol::asset::asset_ops::AssetOptions) -> FieldData {
    object_value(vec![
        int_value(options.max_supply.get()),
        int_value(options.market_fee_percent),
        int_value(options.max_market_fee.get()),
        int_value(options.issuer_permissions),
        int_value(options.flags),
        price_value(&options.core_exchange_rate),
        flat_set_value(options.whitelist_authorities.iter().copied()),
        flat_set_value(options.blacklist_authorities.iter().copied()),
        flat_set_value(options.whitelist_markets.iter().copied()),
        flat_set_value(options.blacklist_markets.iter().copied()),
        string_value(&options.description),
        extension_value(&options.extensions, |extensions| {
            object_value(vec![
                optional_value(&extensions.reward_percent, |value| int_value(*value)),
                optional_value(&extensions.whitelist_market_fee_sharing, |ids| {
                    flat_set_value(ids.iter().copied())
                }),
                optional_value(&extensions.taker_fee_percent, |value| int_value(*value)),
            ])
        }),
    ])
}

fn bitasset_options_kind() -> FieldKind {
    object(vec![
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
        asset_id_kind(),
        extension(object(vec![
            optional(leaf(FieldType::Int)),
            optional(leaf(FieldType::Int)),
            optional(leaf(FieldType::Int)),
            optional(leaf(FieldType::Int)),
            optional(leaf(FieldType::Int)),
            optional(leaf(FieldType::Int)),
        ])),
    ])
}

fn bitasset_options_value(options: &protocol::asset::asset_ops::BitassetOptions) -> FieldData {
    let ext = &options.extensions.value;
    object_value(vec![
        int_value(options.feed_lifetime_sec),
        int_value(options.minimum_feeds),
        int_value(options.force_settlement_delay_sec),
        int_value(options.force_settlement_offset_percent),
        int_value(options.maximum_force_settlement_volume),
        asset_id_value(options.short_backing_asset),
        extension_value(&options.extensions, |_| {
            object_value(vec![
                optional_value(&ext.initial_collateral_ratio, |value| int_value(*value)),
                optional_value(&ext.maintenance_collateral_ratio, |value| int_value(*value)),
                optional_value(&ext.maximum_short_squeeze_ratio, |value| int_value(*value)),
                optional_value(&ext.margin_call_fee_ratio, |value| int_value(*value)),
                optional_value(&ext.force_settle_fee_percent, |value| int_value(*value)),
                optional_value(&ext.black_swan_response_method, |value| int_value(*value)),
            ])
        }),
    ])
}

fn price_feed_kind() -> FieldKind {
    object(vec![
        price_kind(),
        price_kind(),
        leaf(FieldType::Int),
        leaf(FieldType::Int),
    ])
}

fn price_feed_value(feed: &protocol::asset::asset::PriceFeed) -> FieldData {
    object_value(vec![
        price_value(&feed.settlement_price),
        price_value(&feed.core_exchange_rate),
        int_value(feed.maintenance_collateral_ratio),
        int_value(feed.maximum_short_squeeze_ratio),
    ])
}

fn special_authority_kind() -> FieldKind {
    variant(vec![
        object(Vec::new()),
        object(vec![asset_id_kind(), leaf(FieldType::Int)]),
    ])
}

fn special_authority_value(
    authority: &protocol::auth::special_authority::SpecialAuthority,
) -> FieldData {
    use protocol::auth::special_authority::SpecialAuthority;
    match authority {
        SpecialAuthority::NoSpecialAuthority(_) => FieldData::Variant {
            which: 0,
            value: Box::new(object_value(Vec::new())),
        },
        SpecialAuthority::TopHolders(top) => FieldData::Variant {
            which: 1,
            value: Box::new(object_value(vec![
                asset_id_value(top.asset),
                int_value(top.num_top_holders),
            ])),
        },
    }
}

fn buyback_options_kind() -> FieldKind {
    object(vec![
        asset_id_kind(),
        account_kind(),
        flat_set_of(FieldType::ObjectId(protocol::types::ids::AssetKind::TYPE)),
    ])
}

fn buyback_options_value(
    options: &protocol::auth::account::BuybackAccountOptions,
) -> FieldData {
    object_value(vec![
        asset_id_value(options.asset_to_buy),
        account_value(options.asset_to_buy_issuer),
        flat_set_value(options.markets.iter().copied()),
    ])
}

fn account_create_ext_kind() -> FieldKind {
    object(vec![
        optional(leaf(FieldType::Void)),
        optional(special_authority_kind()),
        optional(special_authority_kind()),
        optional(buyback_options_kind()),
    ])
}

fn account_create_ext_value(ext: &protocol::auth::account::AccountCreateExt) -> FieldData {
    object_value(vec![
        optional_value(&ext.null_ext, |_| leaf_value(FieldValue::Void)),
        optional_value(&ext.owner_special_authority, special_authority_value),
        optional_value(&ext.active_special_authority, special_authority_value),
        optional_value(&ext.buyback_options, buyback_options_value),
    ])
}

fn account_update_ext_kind() -> FieldKind {
    object(vec![
        optional(leaf(FieldType::Void)),
        optional(special_authority_kind()),
        optional(special_authority_kind()),
    ])
}

fn account_update_ext_value(ext: &protocol::auth::account::AccountUpdateExt) -> FieldData {
    object_value(vec![
        optional_value(&ext.null_ext, |_| leaf_value(FieldValue::Void)),
        optional_value(&ext.owner_special_authority, special_authority_value),
        optional_value(&ext.active_special_authority, special_authority_value),
    ])
}

fn vesting_policy_kind() -> FieldKind {
    variant(vec![
        object(vec![
            leaf(FieldType::TimePointSec),
            leaf(FieldType::Int),
            leaf(FieldType::Int),
        ]),
        object(vec![leaf(FieldType::TimePointSec), leaf(FieldType::Int)]),
        object(Vec::new()),
    ])
}

fn vesting_policy_value(
    policy: &protocol::ops::vesting::VestingPolicyInitializer,
) -> FieldData {
    use protocol::ops::vesting::VestingPolicyInitializer;
    match policy {
        VestingPolicyInitializer::Linear(linear) => FieldData::Variant {
            which: 0,
            value: Box::new(object_value(vec![
                time_value(linear.begin_timestamp.sec_since_epoch()),
                int_value(linear.vesting_cliff_seconds),
                int_value(linear.vesting_duration_seconds),
            ])),
        },
        VestingPolicyInitializer::Cdd(cdd) => FieldData::Variant {
            which: 1,
            value: Box::new(object_value(vec![
                time_value(cdd.start_claim.sec_since_epoch()),
                int_value(cdd.vesting_seconds),
            ])),
        },
        VestingPolicyInitializer::Instant(_) => FieldData::Variant {
            which: 2,
            value: Box::new(object_value(Vec::new())),
        },
    }
}

fn htlc_hash_kind() -> FieldKind {
    variant(vec![
        leaf(FieldType::Void),
        leaf(FieldType::Void),
        leaf(FieldType::Void),
        leaf(FieldType::Void),
    ])
}

fn htlc_hash_value(hash: &protocol::ops::htlc::HtlcHash) -> FieldData {
    use protocol::ops::htlc::HtlcHash;
    let which = match hash {
        HtlcHash::Ripemd160(_) => 0,
        HtlcHash::Sha1(_) => 1,
        HtlcHash::Sha256(_) => 2,
        HtlcHash::Hash160(_) => 3,
    };
    FieldData::Variant {
        which,
        value: Box::new(leaf_value(FieldValue::Void)),
    }
}

/// `limit_order_create_operation::options_type`.
fn limit_order_create_options_kind() -> FieldKind {
    object(vec![optional(vector_of(FieldType::Void))])
}

fn limit_order_create_options_value(
    options: &protocol::asset::market::LimitOrderCreateOptions,
) -> FieldData {
    object_value(vec![optional_value(&options.on_fill, |actions| {
        leaf_value(FieldValue::Vector(vec![
            FieldValue::Void;
            actions.len()
        ]))
    })])
}

fn call_order_update_options_kind() -> FieldKind {
    object(vec![optional(leaf(FieldType::Int))])
}

fn call_order_update_options_value(
    options: &protocol::asset::market::CallOrderUpdateOptions,
) -> FieldData {
    object_value(vec![optional_value(
        &options.target_collateral_ratio,
        |value| int_value(*value),
    )])
}

fn asset_publish_feed_ext_kind() -> FieldKind {
    object(vec![optional(leaf(FieldType::Int))])
}

fn asset_publish_feed_ext_value(
    ext: &protocol::asset::asset_ops::AssetPublishFeedExt,
) -> FieldData {
    object_value(vec![optional_value(
        &ext.initial_collateral_ratio,
        |value| int_value(*value),
    )])
}

fn htlc_options_kind() -> FieldKind {
    object(vec![optional(memo_kind())])
}

fn htlc_options_value(options: &protocol::ops::htlc::HtlcAdditionalOptions) -> FieldData {
    object_value(vec![optional_value(&options.memo, memo_value)])
}

// ---------------------------------------------------------------------------
// Operation dispatch
// ---------------------------------------------------------------------------

/// The reflected member types and values of an operation, when the C++
/// restriction implementation supports it.
fn operation_fields(op: &Operation) -> Option<(Vec<FieldKind>, Vec<FieldData>)> {
    use protocol::asset::{asset_ops, market};
    use protocol::auth::account;
    use protocol::core::operations::*;
    use protocol::ops::{governance, htlc, misc, transfer, vesting};

    Some(match op {
        Operation::Transfer(op) => (
            vec![
                asset_kind(),
                account_kind(),
                account_kind(),
                asset_kind(),
                optional(memo_kind()),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.from),
                account_value(op.to),
                asset_value(&op.amount),
                optional_value(&op.memo, memo_value),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::LimitOrderCreate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_kind(),
                asset_kind(),
                leaf(FieldType::TimePointSec),
                leaf(FieldType::Bool),
                extension(limit_order_create_options_kind()),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.seller),
                asset_value(&op.amount_to_sell),
                asset_value(&op.min_to_receive),
                time_value(op.expiration.sec_since_epoch()),
                bool_value(op.fill_or_kill),
                extension_value(&op.extensions, limit_order_create_options_value),
            ],
        ),
        Operation::LimitOrderCancel(op) => (
            vec![
                asset_kind(),
                limit_order_kind(),
                account_kind(),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                limit_order_value(op.order),
                account_value(op.fee_paying_account),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::CallOrderUpdate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_kind(),
                asset_kind(),
                extension(call_order_update_options_kind()),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.funding_account),
                asset_value(&op.delta_collateral),
                asset_value(&op.delta_debt),
                extension_value(&op.extensions, call_order_update_options_value),
            ],
        ),
        Operation::AccountCreate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                account_kind(),
                leaf(FieldType::Int),
                leaf(FieldType::String),
                authority_kind(),
                authority_kind(),
                account_options_kind(),
                extension(account_create_ext_kind()),
            ],
            vec![
                compat_asset_value(&op.fee),
                account_value(op.registrar),
                account_value(op.referrer),
                int_value(op.referrer_percent),
                string_value(&op.name),
                authority_value(&op.owner),
                authority_value(&op.active),
                account_options_value(&op.options),
                extension_value(&op.extensions, account_create_ext_value),
            ],
        ),
        Operation::AccountUpdate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                optional(authority_kind()),
                optional(authority_kind()),
                optional(account_options_kind()),
                extension(account_update_ext_kind()),
            ],
            vec![
                compat_asset_value(&op.fee),
                account_value(op.account),
                optional_value(&op.owner, authority_value),
                optional_value(&op.active, authority_value),
                optional_value(&op.new_options, account_options_value),
                extension_value(&op.extensions, account_update_ext_value),
            ],
        ),
        Operation::AssetCreate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                leaf(FieldType::String),
                leaf(FieldType::Int),
                asset_options_kind(),
                optional(bitasset_options_kind()),
                leaf(FieldType::Bool),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.issuer),
                string_value(&op.symbol),
                int_value(op.precision),
                asset_options_value(&op.common_options),
                optional_value(&op.bitasset_opts, bitasset_options_value),
                bool_value(op.is_prediction_market),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::AssetUpdateFeedProducers(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_id_kind(),
                flat_set_of(FieldType::ObjectId(
                    protocol::types::ids::AccountKind::TYPE,
                )),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.issuer),
                asset_id_value(op.asset_to_update),
                flat_set_value(op.new_feed_producers.iter().copied()),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::AssetIssue(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_kind(),
                account_kind(),
                optional(memo_kind()),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.issuer),
                asset_value(&op.asset_to_issue),
                account_value(op.issue_to_account),
                optional_value(&op.memo, memo_value),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::AssetReserve(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_kind(),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.payer),
                asset_value(&op.amount_to_reserve),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::AssetPublishFeed(op) => (
            vec![
                asset_kind(),
                account_kind(),
                asset_id_kind(),
                price_feed_kind(),
                extension(asset_publish_feed_ext_kind()),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.publisher),
                asset_id_value(op.asset_id),
                price_feed_value(&op.feed),
                extension_value(&op.extensions, asset_publish_feed_ext_value),
            ],
        ),
        Operation::WitnessUpdate(op) => (
            vec![
                asset_kind(),
                witness_kind(),
                account_kind(),
                optional(leaf(FieldType::String)),
                optional(leaf(FieldType::PublicKey)),
            ],
            vec![
                asset_value(&op.fee),
                witness_value(op.witness),
                account_value(op.witness_account),
                optional_value(&op.new_url, |url| string_value(url)),
                optional_value(&op.new_signing_key, public_key_value),
            ],
        ),
        Operation::VestingBalanceCreate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                account_kind(),
                asset_kind(),
                vesting_policy_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.creator),
                account_value(op.owner),
                asset_value(&op.amount),
                vesting_policy_value(&op.policy),
            ],
        ),
        Operation::VestingBalanceWithdraw(op) => (
            vec![
                asset_kind(),
                vesting_balance_kind(),
                account_kind(),
                asset_kind(),
            ],
            vec![
                asset_value(&op.fee),
                vesting_balance_value(op.vesting_balance),
                account_value(op.owner),
                asset_value(&op.amount),
            ],
        ),
        Operation::OverrideTransfer(op) => (
            vec![
                asset_kind(),
                account_kind(),
                account_kind(),
                account_kind(),
                asset_kind(),
                optional(memo_kind()),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.issuer),
                account_value(op.from),
                account_value(op.to),
                asset_value(&op.amount),
                optional_value(&op.memo, memo_value),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::HtlcCreate(op) => (
            vec![
                asset_kind(),
                account_kind(),
                account_kind(),
                asset_kind(),
                htlc_hash_kind(),
                leaf(FieldType::Int),
                leaf(FieldType::Int),
                extension(htlc_options_kind()),
            ],
            vec![
                asset_value(&op.fee),
                account_value(op.from),
                account_value(op.to),
                asset_value(&op.amount),
                htlc_hash_value(&op.preimage_hash),
                int_value(op.preimage_size),
                int_value(op.claim_period_seconds),
                extension_value(&op.extensions, htlc_options_value),
            ],
        ),
        Operation::HtlcRedeem(op) => (
            vec![
                asset_kind(),
                htlc_kind(),
                account_kind(),
                vector_of(FieldType::Int),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                htlc_value(op.htlc_id),
                account_value(op.redeemer),
                leaf_value(FieldValue::Vector(
                    op.preimage
                        .as_slice()
                        .iter()
                        .map(|byte| FieldValue::Int(*byte as i8 as i128))
                        .collect(),
                )),
                extensions_value(&op.extensions),
            ],
        ),
        Operation::HtlcExtend(op) => (
            vec![
                asset_kind(),
                htlc_kind(),
                account_kind(),
                leaf(FieldType::Int),
                extensions_kind(),
            ],
            vec![
                asset_value(&op.fee),
                htlc_value(op.htlc_id),
                account_value(op.update_issuer),
                int_value(op.seconds_to_add),
                extensions_value(&op.extensions),
            ],
        ),
        _ => return None,
    })
}

/// The reflected member types of an operation tag, or `None` when the C++
/// restriction implementation does not support it.
fn operation_field_types(operation_type: u64) -> Option<Vec<FieldKind>> {
    let sample = Operation::all_variants()
        .into_iter()
        .find(|op| op.which() == operation_type)?;
    operation_fields(&sample).map(|(types, _)| types)
}

/// Convert the restrictions stored in a custom authority object
/// (`protocol::auth::custom_authority`) to the predicate engine's type
/// (`protocol::custom_auths::restriction`).
///
/// The two are separate ports of the same C++ `restriction` struct with the
/// same static-variant tag order, so the wire form round-trips.
pub fn convert_restrictions(
    restrictions: &[protocol::auth::custom_authority::Restriction],
) -> Result<Vec<Restriction>, ChainError> {
    let mut converted = Vec::with_capacity(restrictions.len());
    for restriction in restrictions {
        let bytes = fc_io::raw::pack(restriction)?;
        converted.push(fc_io::raw::unpack(&bytes)?);
    }
    Ok(converted)
}

/// The value of member `index` of an operation.
///
/// # Panics
///
/// If the operation is not one the predicate supports or the index is out of
/// range; the engine checks the index when it builds the predicate.
fn operation_field_value(op: &Operation, index: usize) -> FieldData {
    let (_, values) =
        operation_fields(op).expect("the predicate only runs on a supported operation");
    values[index].clone()
}

/// `get_restriction_predicate(rs, op_type)` for the operation union.
///
/// An unsupported operation type is an assert failure, as in the C++.
pub fn get_operation_predicate(
    restrictions: Vec<Restriction>,
    operation_type: u64,
) -> Result<OperationPredicate, ChainError> {
    let field_types = operation_field_types(operation_type)
        .ok_or_else(|| ChainError::assert("Unsupported operation detected!"))?;
    let predicate = build_object_predicate::<Operation>(
        restrictions,
        true,
        &field_types,
        |op: &Operation, index: usize| operation_field_value(op, index),
    )?;
    Ok(Box::new(move |op: &Operation| {
        debug_assert_eq!(op.which(), operation_type);
        let mut result = predicate(op);
        result.reverse_path();
        result
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::custom_auths::restriction::{
        Restriction, RestrictionArgument, RestrictionFunction,
    };
    use protocol::types::ids::AccountId;

    fn restriction(index: u64, function: RestrictionFunction, argument: RestrictionArgument) -> Restriction {
        Restriction::new(
            fc_io::varint::UnsignedInt(index),
            function,
            argument,
        )
    }

    fn transfer(to: AccountId) -> Operation {
        Operation::Transfer(protocol::ops::transfer::TransferOperation {
            to,
            ..Default::default()
        })
    }

    #[test]
    fn a_transfer_recipient_restriction_is_enforced() {
        let allowed = AccountId::new(12).unwrap();
        let restrictions = vec![restriction(
            2,
            RestrictionFunction::Eq,
            RestrictionArgument::AccountId(allowed),
        )];
        let predicate = get_operation_predicate(restrictions, 0).unwrap();
        assert!(predicate(&transfer(allowed)).success);
        let rejected = predicate(&transfer(AccountId::new(1).unwrap()));
        assert!(!rejected.success);
        // The path is reversed: the outermost restriction index first.
        assert_eq!(
            rejected.rejection_path.first(),
            Some(&RejectionIndicator::Index(0))
        );
    }

    #[test]
    fn an_invalid_member_index_is_rejected() {
        let restrictions = vec![restriction(
            6,
            RestrictionFunction::Eq,
            RestrictionArgument::AccountId(AccountId::new(12).unwrap()),
        )];
        // transfer has six members (0..=5).
        assert!(get_operation_predicate(restrictions, 0).is_err());
    }

    #[test]
    fn an_unsupported_operation_is_rejected() {
        assert!(get_operation_predicate(Vec::new(), 4).is_err());
    }

    #[test]
    fn every_supported_operation_has_field_types() {
        for tag in [0u64, 1, 2, 3, 5, 6, 10, 13, 14, 15, 19, 21, 32, 33, 38, 49, 50, 52] {
            assert!(operation_field_types(tag).is_some(), "{tag} is supported");
        }
    }

    /// Restrict member `outer` of the operation, then member `inner` of that
    /// struct to equal `argument`.
    fn nested_eq(
        outer: u64,
        inner: u64,
        argument: RestrictionArgument,
    ) -> Vec<Restriction> {
        vec![restriction(
            outer,
            RestrictionFunction::Attr,
            RestrictionArgument::VectorRestriction(vec![restriction(
                inner,
                RestrictionFunction::Eq,
                argument,
            )]),
        )]
    }

    #[test]
    fn asset_fields_are_attribute_restrictable() {
        use protocol::asset::asset::Asset;
        use protocol::types::ids::AssetId;

        // transfer.fee (member 0) -> asset.asset_id (member 1) must be 1.3.0.
        let restrictions = nested_eq(
            0,
            1,
            RestrictionArgument::AssetId(AssetId::default()),
        );
        let predicate = get_operation_predicate(restrictions, 0).unwrap();
        let mut op = match transfer(AccountId::new(1).unwrap()) {
            Operation::Transfer(op) => op,
            _ => unreachable!(),
        };
        assert!(predicate(&Operation::Transfer(op.clone())).success);
        op.fee = Asset::new(1, AssetId::new(1).unwrap());
        assert!(!predicate(&Operation::Transfer(op)).success);

        // transfer.fee.amount (member 0) is the integral share type.
        let restrictions = nested_eq(0, 0, RestrictionArgument::Int64(7));
        let predicate = get_operation_predicate(restrictions, 0).unwrap();
        let mut op = match transfer(AccountId::new(1).unwrap()) {
            Operation::Transfer(op) => op,
            _ => unreachable!(),
        };
        op.fee = Asset::new(7, AssetId::default());
        assert!(predicate(&Operation::Transfer(op.clone())).success);
        op.fee = Asset::new(8, AssetId::default());
        assert!(!predicate(&Operation::Transfer(op)).success);
    }

    #[test]
    fn price_fields_are_attribute_restrictable() {
        use protocol::asset::asset::{Asset, Price};
        use protocol::types::ids::AssetId;

        // asset_publish_feed.feed (3) -> settlement_price (0) -> base (0)
        // -> asset_id (1).
        let restrictions = vec![restriction(
            3,
            RestrictionFunction::Attr,
            RestrictionArgument::VectorRestriction(vec![restriction(
                0,
                RestrictionFunction::Attr,
                RestrictionArgument::VectorRestriction(vec![restriction(
                    0,
                    RestrictionFunction::Attr,
                    RestrictionArgument::VectorRestriction(vec![restriction(
                        1,
                        RestrictionFunction::Eq,
                        RestrictionArgument::AssetId(AssetId::new(7).unwrap()),
                    )]),
                )]),
            )]),
        )];
        let predicate = get_operation_predicate(restrictions, 19).unwrap();
        let mut op = protocol::asset::asset_ops::AssetPublishFeedOperation::default();
        op.feed.settlement_price = Price::new(
            Asset::new(1, AssetId::new(7).unwrap()),
            Asset::new(1, AssetId::default()),
        );
        assert!(predicate(&Operation::AssetPublishFeed(op.clone())).success);
        op.feed.settlement_price.base.asset_id = AssetId::new(8).unwrap();
        assert!(!predicate(&Operation::AssetPublishFeed(op)).success);
    }

    #[test]
    fn authority_fields_are_attribute_restrictable() {
        use protocol::auth::authority::Authority;

        // account_create.owner (5) -> weight_threshold (0).
        let restrictions = nested_eq(5, 0, RestrictionArgument::Int64(2));
        let predicate = get_operation_predicate(restrictions, 5).unwrap();
        let mut op = protocol::auth::account::AccountCreateOperation::default();
        op.owner = Authority::with_threshold(2);
        assert!(predicate(&Operation::AccountCreate(op.clone())).success);
        op.owner = Authority::with_threshold(3);
        assert!(!predicate(&Operation::AccountCreate(op)).success);

        // account_update.owner (2) is an optional authority: a null owner is
        // rejected by an attribute assertion, and a present one is checked.
        let restrictions = nested_eq(2, 0, RestrictionArgument::Int64(4));
        let predicate = get_operation_predicate(restrictions, 6).unwrap();
        let mut update = protocol::auth::account::AccountUpdateOperation::default();
        assert!(!predicate(&Operation::AccountUpdate(update.clone())).success);
        update.owner = Some(Authority::with_threshold(4));
        assert!(predicate(&Operation::AccountUpdate(update.clone())).success);
        update.owner = Some(Authority::with_threshold(5));
        assert!(!predicate(&Operation::AccountUpdate(update)).success);
    }

    #[test]
    fn extension_payloads_are_attribute_restrictable() {
        use protocol::auth::special_authority::{
            SpecialAuthority, TopHoldersSpecialAuthority,
        };

        // account_update.extensions (5) -> owner_special_authority (1) is
        // null, the restriction the C++ test uses.
        let restrictions = nested_eq(5, 1, RestrictionArgument::Void);
        let predicate = get_operation_predicate(restrictions, 6).unwrap();
        let mut update = protocol::auth::account::AccountUpdateOperation::default();
        assert!(predicate(&Operation::AccountUpdate(update.clone())).success);
        update.extensions.value.owner_special_authority =
            Some(SpecialAuthority::TopHolders(TopHoldersSpecialAuthority::default()));
        assert!(!predicate(&Operation::AccountUpdate(update)).success);

        // The opposite restriction: the field must be set (ne void_t).
        let restrictions = vec![restriction(
            5,
            RestrictionFunction::Attr,
            RestrictionArgument::VectorRestriction(vec![restriction(
                1,
                RestrictionFunction::Ne,
                RestrictionArgument::Void,
            )]),
        )];
        let predicate = get_operation_predicate(restrictions, 6).unwrap();
        let mut update = protocol::auth::account::AccountUpdateOperation::default();
        assert!(!predicate(&Operation::AccountUpdate(update.clone())).success);
        update.extensions.value.owner_special_authority =
            Some(SpecialAuthority::TopHolders(TopHoldersSpecialAuthority::default()));
        assert!(predicate(&Operation::AccountUpdate(update)).success);
    }

    #[test]
    fn container_in_and_not_in() {
        use protocol::asset::asset_ops::AssetUpdateFeedProducersOperation;

        let five = AccountId::new(5).unwrap();
        let six = AccountId::new(6).unwrap();
        let seven = AccountId::new(7).unwrap();
        let restrictions = vec![restriction(
            3, // new_feed_producers
            RestrictionFunction::In,
            RestrictionArgument::FlatSetAccountId(vec![five, six, seven]),
        )];
        let predicate = get_operation_predicate(restrictions, 13).unwrap();
        let mut op = AssetUpdateFeedProducersOperation::default();
        op.new_feed_producers.insert(five);
        assert!(predicate(&Operation::AssetUpdateFeedProducers(op.clone())).success);
        op.new_feed_producers.insert(six);
        assert!(predicate(&Operation::AssetUpdateFeedProducers(op.clone())).success);
        op.new_feed_producers
            .insert(AccountId::new(8).unwrap());
        assert!(!predicate(&Operation::AssetUpdateFeedProducers(op)).success);

        // not_in is the negation for a flat set: any element in the argument
        // rejects.
        let restrictions = vec![restriction(
            3,
            RestrictionFunction::NotIn,
            RestrictionArgument::FlatSetAccountId(vec![five]),
        )];
        let predicate = get_operation_predicate(restrictions, 13).unwrap();
        let mut op = AssetUpdateFeedProducersOperation::default();
        assert!(predicate(&Operation::AssetUpdateFeedProducers(op.clone())).success);
        op.new_feed_producers.insert(six);
        assert!(predicate(&Operation::AssetUpdateFeedProducers(op.clone())).success);
        op.new_feed_producers.insert(five);
        assert!(!predicate(&Operation::AssetUpdateFeedProducers(op)).success);
    }

    #[test]
    fn variant_assertions_reach_struct_alternatives() {
        use protocol::ops::vesting::{InstantVestingPolicyInitializer, VestingPolicyInitializer};

        // vesting_balance_create.policy (4) -> alternative 2 (instant), an
        // empty struct, accepts an empty restriction list.
        let restrictions = vec![restriction(
            4,
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((2, Vec::new())),
        )];
        let predicate = get_operation_predicate(restrictions, 32).unwrap();
        let mut op = protocol::ops::vesting::VestingBalanceCreateOperation::default();
        op.policy = VestingPolicyInitializer::Instant(InstantVestingPolicyInitializer {});
        assert!(predicate(&Operation::VestingBalanceCreate(op.clone())).success);
        op.policy = VestingPolicyInitializer::Linear(Default::default());
        assert!(!predicate(&Operation::VestingBalanceCreate(op)).success);

        // Alternative 0 (linear) has members: begin_timestamp is member 0.
        let restrictions = vec![restriction(
            4,
            RestrictionFunction::VariantAssert,
            RestrictionArgument::VariantAssert((
                0,
                vec![restriction(
                    1,
                    RestrictionFunction::Eq,
                    RestrictionArgument::Int64(60),
                )],
            )),
        )];
        let predicate = get_operation_predicate(restrictions, 32).unwrap();
        let mut op = protocol::ops::vesting::VestingBalanceCreateOperation::default();
        op.policy = VestingPolicyInitializer::Linear(Default::default());
        assert!(!predicate(&Operation::VestingBalanceCreate(op.clone())).success);
        op.policy = VestingPolicyInitializer::Linear(
            protocol::ops::vesting::LinearVestingPolicyInitializer {
                vesting_cliff_seconds: 60,
                ..Default::default()
            },
        );
        assert!(predicate(&Operation::VestingBalanceCreate(op.clone())).success);
        op.policy = VestingPolicyInitializer::Linear(
            protocol::ops::vesting::LinearVestingPolicyInitializer {
                vesting_cliff_seconds: 61,
                ..Default::default()
            },
        );
        assert!(!predicate(&Operation::VestingBalanceCreate(op)).success);
    }
}
