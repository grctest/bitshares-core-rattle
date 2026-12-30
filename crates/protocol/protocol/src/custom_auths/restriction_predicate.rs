//! The object and field layers of the restriction engine, ported from
//! `libraries/protocol/include/graphene/protocol/restriction_predicate.hpp`,
//! `libraries/protocol/custom_authorities/restriction_predicate.cpp` and the
//! per-operation dispatch files.
//!
//! The C++ resolves a restriction against an operation type at compile time:
//! `create_field_predicate<Object>` indexes the operation's reflected members,
//! `create_predicate_function<Field>` picks the predicate for that member's
//! type, and `restrictions_to_predicate<Object>` ties them together. This port
//! keeps the same layers over [`RestrictionObject`], a trait a type implements
//! by listing its fields and returning their current values.
//!
//! ## Operation dispatch
//!
//! `sliced_lists.hxx` and `list_*.cpp` split `operation::list` into chunks and
//! map an operation tag to the predicate for that operation, and
//! `create_predicate_fwd_*.cpp` explicitly instantiate `create_predicate_function`
//! for the field types the operations use. Rust monomorphizes generics, so the
//! explicit instantiations have no counterpart, and the operation union itself
//! lives in `protocol-core`, which does not have its operations yet. The
//! generic entry point [`get_restriction_predicate`] is what those dispatch
//! tables will call once the operations exist.

use crate::custom_auths::predicate::{
    FieldPredicate, FieldType, FieldValue, PredicateError, PredicateResult, RejectionReason,
    SetArgument, is_comparable_argument, is_equality_argument, is_list_argument, predicate_eq,
    predicate_ge, predicate_gt, predicate_has_all, predicate_has_none, predicate_in, predicate_le,
    predicate_lt, predicate_ne, predicate_not_in,
};
use crate::custom_auths::restriction::{Restriction, RestrictionArgument, RestrictionFunction};

/// A type whose values can be restricted: an operation, or any reflected
/// object a restriction can point at.
pub trait RestrictionObject {
    /// The reflected members, in declaration order.
    fn field_types() -> Vec<FieldType>;

    /// The value of member `index`.
    fn field(&self, index: usize) -> FieldValue;
}

/// A predicate over an object.
pub type ObjectPredicate<T> = Box<dyn Fn(&T) -> PredicateResult>;

/// `restrictions_to_predicate<Object>(vector<restriction>, bool allow_empty)`.
///
/// Every restriction becomes a predicate on `Object`, and the result succeeds
/// only if all of them do. The first failure records its index in the
/// rejection path, in the order the C++ builds it (innermost first; the public
/// entry point reverses it).
pub fn build_object_predicate<T: 'static, G>(
    restrictions: Vec<Restriction>,
    allow_empty: bool,
    field_types: &[FieldType],
    get_field: G,
) -> Result<ObjectPredicate<T>, PredicateError>
where
    G: Fn(&T, usize) -> FieldValue + Clone + 'static,
{
    if !allow_empty && restrictions.is_empty() {
        return Err(PredicateError::EmptyRestrictionList);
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
                _ => return Err(PredicateError::ArgumentMustBeRestrictionList),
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
                result
                    .rejection_path
                    .push(crate::custom_auths::predicate::RejectionIndicator::Index(index));
                return result;
            }
        }
        PredicateResult::success()
    }))
}

/// `create_field_predicate<Object>`.
fn create_field_predicate<T: 'static, G>(
    restriction: Restriction,
    field_types: &[FieldType],
    get_field: G,
) -> Result<Box<dyn Fn(&T) -> PredicateResult>, PredicateError>
where
    G: Fn(&T, usize) -> FieldValue + Clone + 'static,
{
    let index = restriction.member_index.0;
    if index >= field_types.len() as u64 {
        return Err(PredicateError::InvalidMemberIndex {
            index,
            member_count: field_types.len(),
        });
    }
    let field_type = field_types[index as usize].clone();
    let predicate = create_predicate_function(
        &field_type,
        restriction.restriction_type.0,
        restriction.argument,
    )?;
    Ok(Box::new(move |object: &T| {
        predicate(get_field(object, index as usize))
    }))
}

/// `create_logical_or_predicate<Object>`.
fn create_logical_or_predicate<T: 'static, G>(
    branches: Vec<Vec<Restriction>>,
    field_types: &[FieldType],
    get_field: G,
) -> Result<Box<dyn Fn(&T) -> PredicateResult>, PredicateError>
where
    G: Fn(&T, usize) -> FieldValue + Clone + 'static,
{
    if branches.len() < 2 {
        return Err(PredicateError::LogicalOrNeedsTwoBranches);
    }
    let mut predicates: Vec<Box<dyn Fn(&T) -> PredicateResult>> = Vec::new();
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

fn check_argument(
    argument: &RestrictionArgument,
    allowed: bool,
    function: RestrictionFunction,
) -> Result<(), PredicateError> {
    if allowed {
        Ok(())
    } else {
        Err(PredicateError::UnsupportedArgumentType {
            function: function.name(),
            argument: argument.type_name(),
        })
    }
}

fn set_argument(argument: &RestrictionArgument) -> Result<SetArgument, PredicateError> {
    SetArgument::from_argument(argument).ok_or(PredicateError::InvalidTypesForPredicate)
}

/// `create_predicate_function<Field>(restriction_function, restriction_argument)`.
///
/// It first imports the argument into the function's typelist (an argument
/// type the function does not accept is an error), then selects the predicate
/// functor for the field and argument types.
pub fn create_predicate_function(
    field_type: &FieldType,
    function: u64,
    argument: RestrictionArgument,
) -> Result<FieldPredicate, PredicateError> {
    let function = RestrictionFunction::from_u64(function)
        .ok_or(PredicateError::InvalidFunctionType(function))?;
    match function {
        RestrictionFunction::Eq => {
            check_argument(&argument, is_equality_argument(&argument), function)?;
            predicate_eq(field_type, &argument)
        }
        RestrictionFunction::Ne => {
            check_argument(&argument, is_equality_argument(&argument), function)?;
            predicate_ne(field_type, &argument)
        }
        RestrictionFunction::Lt => {
            check_argument(&argument, is_comparable_argument(&argument), function)?;
            predicate_lt(field_type, &argument)
        }
        RestrictionFunction::Le => {
            check_argument(&argument, is_comparable_argument(&argument), function)?;
            predicate_le(field_type, &argument)
        }
        RestrictionFunction::Gt => {
            check_argument(&argument, is_comparable_argument(&argument), function)?;
            predicate_gt(field_type, &argument)
        }
        RestrictionFunction::Ge => {
            check_argument(&argument, is_comparable_argument(&argument), function)?;
            predicate_ge(field_type, &argument)
        }
        RestrictionFunction::In => {
            check_argument(&argument, is_list_argument(&argument), function)?;
            predicate_in(field_type, &set_argument(&argument)?)
        }
        RestrictionFunction::NotIn => {
            check_argument(&argument, is_list_argument(&argument), function)?;
            predicate_not_in(field_type, &set_argument(&argument)?)
        }
        RestrictionFunction::HasAll => {
            check_argument(&argument, is_list_argument(&argument), function)?;
            predicate_has_all(field_type, &set_argument(&argument)?)
        }
        RestrictionFunction::HasNone => {
            check_argument(&argument, is_list_argument(&argument), function)?;
            predicate_has_none(field_type, &set_argument(&argument)?)
        }
        RestrictionFunction::Attr => match argument {
            RestrictionArgument::VectorRestriction(restrictions) => {
                attribute_assertion(field_type.clone(), restrictions)
            }
            _ => Err(PredicateError::ArgumentMustBeRestrictionList),
        },
        RestrictionFunction::LogicalOr => {
            // The C++ switch has no case for logical_or: it is intercepted by
            // restrictions_to_predicate and is invalid anywhere else.
            Err(PredicateError::InvalidFunctionType(
                RestrictionFunction::LogicalOr.as_u64(),
            ))
        }
        RestrictionFunction::VariantAssert => match argument {
            RestrictionArgument::VariantAssert((tag, restrictions)) => {
                variant_assertion(field_type.clone(), tag, restrictions)
            }
            _ => Err(PredicateError::ArgumentMustBeVariantAssertion),
        },
    }
}

/// `attribute_assertion<Field>::create`.
fn attribute_assertion(
    field_type: FieldType,
    restrictions: Vec<Restriction>,
) -> Result<FieldPredicate, PredicateError> {
    match field_type {
        // attribute_assertion<fc::optional<Field>>
        FieldType::Optional(inner) => {
            let inner_predicate = object_value_predicate(*inner, restrictions, false)?;
            Ok(Box::new(move |field| match field {
                FieldValue::Optional(Some(value)) => inner_predicate(*value),
                FieldValue::Optional(None) => {
                    PredicateResult::rejection(RejectionReason::NullOptional)
                }
                _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
            }))
        }
        // attribute_assertion<extension<Extension>>
        FieldType::Extension(inner) => {
            let inner_predicate = object_value_predicate(*inner, restrictions, false)?;
            Ok(Box::new(move |field| match field {
                FieldValue::Extension(value) => inner_predicate(*value),
                _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
            }))
        }
        // attribute_assertion<Field>
        other => object_value_predicate(other, restrictions, false),
    }
}

/// A predicate over an object-typed [`FieldValue`], with the field list known
/// statically.
fn object_value_predicate(
    field_type: FieldType,
    restrictions: Vec<Restriction>,
    allow_empty: bool,
) -> Result<FieldPredicate, PredicateError> {
    let subfields = field_type.subfield_types().ok_or(
        PredicateError::InvalidRestrictionReferencesMemberOfNonObject {
            field: field_type.name(),
        },
    )?;
    let predicate = build_object_predicate(
        restrictions,
        allow_empty,
        &subfields,
        |value: &FieldValue, index: usize| subfield_value(value, index),
    )?;
    Ok(Box::new(move |value: FieldValue| predicate(&value)))
}

/// `FieldReflection::get(o)` for the types modeled here.
fn subfield_value(value: &FieldValue, index: usize) -> FieldValue {
    match (value, index) {
        // object_id<T>::instance, an fc::unsigned_int
        (FieldValue::ObjectId { instance, .. }, 0) => FieldValue::UnsignedInt(*instance),
        _ => FieldValue::Void,
    }
}

/// `variant_assertion<Variant>::create`.
fn variant_assertion(
    field_type: FieldType,
    tag: i64,
    restrictions: Vec<Restriction>,
) -> Result<FieldPredicate, PredicateError> {
    match field_type {
        // variant_assertion<static_variant<Types...>>
        FieldType::StaticVariant(types) => {
            let predicate = variant_value_predicate(&types, tag, restrictions)?;
            Ok(Box::new(move |field| match field {
                FieldValue::StaticVariant { which, value } => predicate(which, *value),
                _ => PredicateResult::rejection(RejectionReason::IncorrectVariantType),
            }))
        }
        // variant_assertion<fc::optional<static_variant<Types...>>>
        FieldType::Optional(inner) => match *inner {
            FieldType::StaticVariant(types) => {
                let predicate = variant_value_predicate(&types, tag, restrictions)?;
                Ok(Box::new(move |field| match field {
                    FieldValue::Optional(Some(value)) => match *value {
                        FieldValue::StaticVariant { which, value } => predicate(which, *value),
                        _ => PredicateResult::rejection(RejectionReason::IncorrectVariantType),
                    },
                    FieldValue::Optional(None) => {
                        PredicateResult::rejection(RejectionReason::NullOptional)
                    }
                    _ => PredicateResult::rejection(RejectionReason::PredicateWasFalse),
                }))
            }
            _ => Err(PredicateError::InvalidVariantAssertionOnNonVariant { field: "optional" }),
        },
        other => Err(PredicateError::InvalidVariantAssertionOnNonVariant {
            field: other.name(),
        }),
    }
}

/// The per-tag part of a variant assertion: check the tag, then apply the
/// restrictions to the alternative.
fn variant_value_predicate(
    types: &[FieldType],
    tag: i64,
    restrictions: Vec<Restriction>,
) -> Result<Box<dyn Fn(usize, FieldValue) -> PredicateResult>, PredicateError> {
    if tag < 0 || tag as usize >= types.len() {
        return Err(PredicateError::InvalidVariantTag {
            tag,
            count: types.len(),
        });
    }
    let expected = tag as usize;
    let predicate = object_value_predicate(types[expected].clone(), restrictions, true)?;
    Ok(Box::new(move |which, value| {
        if which == expected {
            predicate(value)
        } else {
            PredicateResult::rejection(RejectionReason::IncorrectVariantType)
        }
    }))
}

/// `get_restriction_predicate(rs, op_type)` for one concrete object type.
///
/// The C++ dispatches the operation tag to a chunk list first; Rust
/// monomorphizes this function for the operation type instead. Like the C++
/// wrapper, the returned predicate reverses the rejection path.
pub fn get_restriction_predicate<T: RestrictionObject + 'static>(
    restrictions: Vec<Restriction>,
) -> Result<ObjectPredicate<T>, PredicateError> {
    let field_types = T::field_types();
    let predicate = build_object_predicate(
        restrictions,
        true,
        &field_types,
        |object: &T, index: usize| object.field(index),
    )?;
    Ok(Box::new(move |object: &T| {
        let mut result = predicate(object);
        result.reverse_path();
        result
    }))
}
