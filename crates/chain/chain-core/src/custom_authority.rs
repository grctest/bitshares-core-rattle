//! `custom_authority_object`: an account's custom authority.
//!
//! Ported from `custom_authority_object.hpp`.

use protocol::auth::authority::Authority;
use protocol::auth::custom_authority::Restriction;
use protocol::types::ids::{AccountId, CustomAuthorityKind};
use protocol::types::object_id::ObjectIdType;

use crate::database::ChainError;
use crate::helpers::TimePointSec;
use crate::prelude::*;
use crate::restriction_predicate::{get_operation_predicate, OperationPredicate};

/// The C++ `mutable optional<restriction_predicate_function>`
/// `predicate_cache`: a lazily built predicate, shared by clones of the
/// object through interior mutability.
///
/// It is not reflected or serialized. A clone gets its own cell (holding the
/// same predicate), so an undo snapshot is not changed when the live object
/// rebuilds its predicate.
#[derive(Default)]
pub struct PredicateCache {
    cached: std::rc::Rc<std::cell::RefCell<Option<std::rc::Rc<OperationPredicate>>>>,
}

impl PredicateCache {
    /// `get_predicate()`: the cached predicate, built from the restrictions
    /// and operation type on the first use.
    pub fn get_or_build(
        &self,
        restrictions: Vec<protocol::custom_auths::restriction::Restriction>,
        operation_type: u64,
    ) -> Result<std::rc::Rc<OperationPredicate>, ChainError> {
        if let Some(predicate) = self.cached.borrow().as_ref() {
            return Ok(std::rc::Rc::clone(predicate));
        }
        let predicate = std::rc::Rc::new(get_operation_predicate(restrictions, operation_type)?);
        *self.cached.borrow_mut() = Some(std::rc::Rc::clone(&predicate));
        Ok(predicate)
    }

    /// `clear_predicate_cache()`.
    pub fn clear(&self) {
        *self.cached.borrow_mut() = None;
    }
}

impl Clone for PredicateCache {
    fn clone(&self) -> Self {
        PredicateCache {
            cached: std::rc::Rc::new(std::cell::RefCell::new(self.cached.borrow().clone())),
        }
    }
}

impl std::fmt::Debug for PredicateCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PredicateCache(..)")
    }
}

impl PartialEq for PredicateCache {
    /// The cache is not part of an object's value.
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

crate::chain_object! {
    /// `custom_authority_object`.
    pub struct CustomAuthorityObject: CustomAuthorityKind {
        account: AccountId,
        enabled: bool,
        valid_from: TimePointSec,
        valid_to: TimePointSec,
        operation_type: crate::helpers::UnsignedIntValue,
        auth: Authority,
        restrictions: FlatMap<u16, Restriction>,
        restriction_counter: u16 = 0,
    }
    cache {
        /// The C++ unreflected `predicate_cache`.
        predicate_cache: PredicateCache,
    }
}

impl CustomAuthorityObject {
    /// `is_valid(now)`.
    pub fn is_valid(&self, now: TimePointSec) -> bool {
        self.enabled && now >= self.valid_from && now < self.valid_to
    }

    /// `get_restrictions()`: the map's values in key order.
    pub fn get_restrictions(&self) -> Vec<Restriction> {
        self.restrictions.values().cloned().collect()
    }

    /// `get_predicate()`: the cached restriction predicate.
    pub fn get_predicate(&self) -> &PredicateCache {
        &self.predicate_cache
    }
}

/// The key of `by_account_custom`.
pub type CustomAuthorityAccountKey =
    (AccountId, crate::helpers::UnsignedIntValue, bool, ObjectIdType);

crate::index_spec!(
    ByCustomAuthorityAccount for CustomAuthorityObject: CustomAuthorityAccountKey,
    OrderedUnique,
    "by_account_custom",
    |o| (o.account, o.operation_type, o.enabled, o.base.id)
);

crate::index_spec!(
    ByCustomAuthorityExpiration for CustomAuthorityObject: (TimePointSec, ObjectIdType),
    OrderedUnique,
    "by_expiration",
    |o| (o.valid_to, o.base.id)
);

crate::prelude::multi_index! {
    /// `custom_authority_multi_index_type`.
    pub struct CustomAuthorityIndices for CustomAuthorityObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account_custom: ordered_unique<CustomAuthorityAccountKey> = ByCustomAuthorityAccount,
        by_expiration: ordered_unique<(TimePointSec, ObjectIdType)> = ByCustomAuthorityExpiration,
    }
}

/// `custom_authority_index`.
db_core::concrete_generic_index!(CustomAuthorityIndex, CustomAuthorityObject, CustomAuthorityIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::UnsignedIntValue;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn validity_window() {
        let mut object = CustomAuthorityObject::default();
        object.enabled = true;
        object.valid_from = TimePointSec::new(10);
        object.valid_to = TimePointSec::new(20);
        assert!(!object.is_valid(TimePointSec::new(9)));
        assert!(object.is_valid(TimePointSec::new(10)));
        assert!(object.is_valid(TimePointSec::new(19)));
        assert!(!object.is_valid(TimePointSec::new(20)));
        object.enabled = false;
        assert!(!object.is_valid(TimePointSec::new(15)));
    }

    #[test]
    fn indices_and_round_trip() {
        let mut object = CustomAuthorityObject::default();
        object.base.id = ObjectIdType::new(1, 17, 2).unwrap();
        object.account = AccountId::new(1).unwrap();
        object.operation_type = UnsignedIntValue::new(5);
        object.valid_to = TimePointSec::new(30);

        let mut indices = CustomAuthorityIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(
            indices.by_account_custom.find(&(
                AccountId::new(1).unwrap(),
                UnsignedIntValue::new(5),
                false,
                id
            )),
            Some(&id)
        );
        assert_eq!(
            indices.by_expiration.find(&(TimePointSec::new(30), id)),
            Some(&id)
        );

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<CustomAuthorityObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(20).unwrap();
        assert_eq!(
            <CustomAuthorityObject as FromVariant>::from_variant(&variant, 20).unwrap(),
            object
        );
    }

    #[test]
    fn predicate_cache_builds_once_and_clears() {
        use protocol::custom_auths::restriction::{
            Restriction as PredicateRestriction, RestrictionArgument, RestrictionFunction,
        };

        let cache = PredicateCache::default();
        let restrictions = vec![PredicateRestriction::new(
            fc_io::varint::UnsignedInt(2),
            RestrictionFunction::Eq,
            RestrictionArgument::AccountId(AccountId::new(1).unwrap()),
        )];
        let first = cache.get_or_build(restrictions, 0).unwrap();
        // Operation 4 has no predicate, so this only succeeds from the cache.
        let second = cache.get_or_build(Vec::new(), 4).unwrap();
        assert!(std::rc::Rc::ptr_eq(&first, &second));

        // A clone keeps the cached predicate but has its own cell.
        let clone = cache.clone();
        assert!(std::rc::Rc::ptr_eq(
            &clone.get_or_build(Vec::new(), 4).unwrap(),
            &first
        ));
        cache.clear();
        assert!(cache.get_or_build(Vec::new(), 4).is_err());
        // The clone is unaffected by the clear.
        assert!(clone.get_or_build(Vec::new(), 4).is_ok());
        // The cache is not part of an object's value.
        assert_eq!(cache, clone);
    }

    #[test]
    fn the_predicate_cache_is_not_serialized() {
        let mut object = CustomAuthorityObject::default();
        let before = pack(&object).unwrap();
        let _ = object
            .get_predicate()
            .get_or_build(Vec::new(), 0)
            .unwrap();
        assert_eq!(pack(&object).unwrap(), before);

        let variant = object.to_variant(20).unwrap();
        assert!(variant.get_object().unwrap().get("predicate_cache").is_none());
    }
}
