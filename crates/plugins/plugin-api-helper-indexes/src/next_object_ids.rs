//! `next_object_ids_index`: the next id of every registered object index.
//!
//! Port of `next_object_ids_index` from
//! `libraries/plugins/api_helper_indexes`.
//!
//! The C++ index is a `flat_map<std::pair<uint8_t,uint8_t>, object_id_type>`
//! that the plugin fills in `refresh_next_ids()`, and that
//! `database_api::get_next_object_id` reads. The plugin reaches the map through
//! `friend class api_helper_indexes`, mutating it in place.
//!
//! Rust cannot keep a `&mut` into a secondary index registered in the
//! database, so the map lives behind `Rc<RefCell<..>>`: the plugin keeps a
//! handle from [`Self::handle`] and updates it, while the API reads it through
//! the registered index. This is the same single-threaded ownership the C++
//! has, made explicit.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use db_core::index::SecondaryIndex;
use protocol::types::object_id::ObjectIdType;

use crate::error::ApiHelperIndexesError;

/// The key of the map: `std::pair<uint8_t, uint8_t>`, `(space, type)`.
pub type ObjectTypeKey = (u8, u8);

/// `next_object_ids_index`.
#[derive(Clone, Debug, Default)]
pub struct NextObjectIdsIndex {
    /// `flat_map< std::pair<uint8_t,uint8_t>, object_id_type > _next_ids`.
    next_ids: Rc<RefCell<BTreeMap<ObjectTypeKey, ObjectIdType>>>,
}

impl NextObjectIdsIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// The shared map, for the plugin that fills it (the C++ `friend`).
    pub fn handle(&self) -> Rc<RefCell<BTreeMap<ObjectTypeKey, ObjectIdType>>> {
        Rc::clone(&self.next_ids)
    }

    /// `get_next_id(space_id, type_id)`.
    ///
    /// The C++ uses `_next_ids.at(..)`, which throws when the key is absent;
    /// here that is [`ApiHelperIndexesError::ObjectTypeNotFound`].
    pub fn get_next_id(
        &self,
        space_id: u8,
        type_id: u8,
    ) -> Result<ObjectIdType, ApiHelperIndexesError> {
        self.next_ids
            .borrow()
            .get(&(space_id, type_id))
            .copied()
            .ok_or(ApiHelperIndexesError::ObjectTypeNotFound { space_id, type_id })
    }

    /// Whether the map has an entry for this object type.
    pub fn contains(&self, space_id: u8, type_id: u8) -> bool {
        self.next_ids.borrow().contains_key(&(space_id, type_id))
    }

    /// Set one entry, as the C++ assignment `item.second = ..` does.
    pub fn set(&self, space_id: u8, type_id: u8, next_id: ObjectIdType) {
        self.next_ids
            .borrow_mut()
            .insert((space_id, type_id), next_id);
    }

    /// Every entry, sorted by `(space, type)` like the C++ `flat_map`.
    pub fn entries(&self) -> Vec<(ObjectTypeKey, ObjectIdType)> {
        self.next_ids
            .borrow()
            .iter()
            .map(|(key, value)| (*key, *value))
            .collect()
    }

    /// The keys currently tracked.
    pub fn keys(&self) -> Vec<ObjectTypeKey> {
        self.next_ids.borrow().keys().copied().collect()
    }

    /// A copy of the map.
    pub fn snapshot(&self) -> BTreeMap<ObjectTypeKey, ObjectIdType> {
        self.next_ids.borrow().clone()
    }

    /// The number of tracked object types.
    pub fn len(&self) -> usize {
        self.next_ids.borrow().len()
    }

    /// Whether nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.next_ids.borrow().is_empty()
    }
}

/// The C++ `next_object_ids_index` has no object callbacks of its own, only
/// the inherited no-ops; the plugin fills the map.
impl SecondaryIndex for NextObjectIdsIndex {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_sorted_and_shared_with_clones() {
        let index = NextObjectIdsIndex::new();
        assert!(index.is_empty());
        index.set(2, 0, ObjectIdType::new(2, 0, 7).unwrap());
        index.set(1, 2, ObjectIdType::new(1, 2, 3).unwrap());

        assert_eq!(
            index.entries(),
            vec![
                ((1, 2), ObjectIdType::new(1, 2, 3).unwrap()),
                ((2, 0), ObjectIdType::new(2, 0, 7).unwrap()),
            ]
        );

        // The handle is the same map, the C++ friend access.
        let handle = index.handle();
        handle.borrow_mut().insert((1, 4), ObjectIdType::new(1, 4, 9).unwrap());
        assert_eq!(index.get_next_id(1, 4).unwrap().to_string(), "1.4.9");
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn a_missing_key_is_an_error() {
        let index = NextObjectIdsIndex::new();
        assert!(matches!(
            index.get_next_id(3, 3),
            Err(ApiHelperIndexesError::ObjectTypeNotFound {
                space_id: 3,
                type_id: 3
            })
        ));
        assert!(!index.contains(3, 3));
    }

    #[test]
    fn snapshot_is_a_copy() {
        let index = NextObjectIdsIndex::new();
        index.set(1, 0, ObjectIdType::new(1, 0, 0).unwrap());
        let mut snapshot = index.snapshot();
        snapshot.insert((9, 9), ObjectIdType::new(9, 9, 1).unwrap());
        assert_eq!(index.len(), 1);
    }
}
