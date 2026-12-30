//! The object database: a table of indices with multi-level rollback.
//!
//! Port of `libraries/db/include/graphene/db/object_database.hpp` and
//! `libraries/db/object_database.cpp`.
//!
//! The index table is the C++ `std::vector<std::vector<std::unique_ptr<index>>>`
//! with 255 spaces. Each cell holds a [`PrimaryIndex`], which is the
//! `primary_index<DerivedIndex>` wrapper: the concrete [`Index`], its
//! observers and its secondary indices.
//!
//! Deliberate differences:
//!
//! - `create`/`insert` return the new [`ObjectIdType`] instead of a
//!   `const object&`; use `get`/`find` afterwards.
//! - `remove` takes an id instead of an object reference.
//! - `flush`/`open` run their per-index tasks sequentially. The C++ runs them
//!   in parallel with `fc::do_parallel`; the on-disk layout and the ordering
//!   guarantees are the same.
//! - `fc::path` is [`std::path::Path`], and I/O errors are
//!   [`IndexError::Io`](crate::index::IndexError::Io).

use std::path::{Path, PathBuf};

use protocol::types::object_id::ObjectIdType;

use crate::index::{Index, IndexError, IndexObserver, IndexTypeInfo, PrimaryIndex, SecondaryIndex};
use crate::object::{Object, ObjectType};
use crate::undo_database::{Session, UndoDatabase, UndoStore};

/// `object_database::_index_size`: the number of spaces and of types per
/// space.
pub const INDEX_SIZE: u8 = 255;

fn index_slot(
    index: &[Vec<Option<PrimaryIndex>>],
    space_id: u8,
    type_id: u8,
) -> Result<&PrimaryIndex, IndexError> {
    let row = index
        .get(space_id as usize)
        .ok_or(IndexError::SpaceOutOfRange {
            space_id,
            index_size: index.len(),
        })?;
    let cell = row.get(type_id as usize).ok_or(IndexError::TypeOutOfRange {
        space_id,
        type_id,
        space_size: row.len(),
    })?;
    cell.as_ref()
        .ok_or(IndexError::NotInitialized { space_id, type_id })
}

fn index_slot_mut(
    index: &mut [Vec<Option<PrimaryIndex>>],
    space_id: u8,
    type_id: u8,
) -> Result<&mut PrimaryIndex, IndexError> {
    let index_size = index.len();
    let row = index
        .get_mut(space_id as usize)
        .ok_or(IndexError::SpaceOutOfRange {
            space_id,
            index_size,
        })?;
    let space_size = row.len();
    let cell = row
        .get_mut(type_id as usize)
        .ok_or(IndexError::TypeOutOfRange {
            space_id,
            type_id,
            space_size,
        })?;
    cell.as_mut()
        .ok_or(IndexError::NotInitialized { space_id, type_id })
}

/// `object_database`: the set of indexed objects with undo support.
pub struct ObjectDatabase {
    data_dir: PathBuf,
    index: Vec<Vec<Option<PrimaryIndex>>>,
    /// `_undo_db`, public as in the C++ (for tests and plugins).
    pub undo_db: UndoDatabase,
}

impl Default for ObjectDatabase {
    fn default() -> Self {
        Self::new()
    }
}

impl ObjectDatabase {
    /// An empty database with undo recording enabled.
    pub fn new() -> Self {
        let mut undo_db = UndoDatabase::new();
        undo_db.enable();
        Self {
            data_dir: PathBuf::new(),
            index: (0..INDEX_SIZE as usize).map(|_| Vec::new()).collect(),
            undo_db,
        }
    }

    /// Drop every registered index.
    pub fn reset_indexes(&mut self) {
        self.index.clear();
        self.index.resize_with(INDEX_SIZE as usize, Vec::new);
    }

    /// The directory used by `open`/`flush`.
    pub fn get_data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `get_index(space_id, type_id)`.
    pub fn get_index(&self, space_id: u8, type_id: u8) -> Result<&dyn Index, IndexError> {
        Ok(index_slot(&self.index, space_id, type_id)?.index())
    }

    /// `get_index(space_id, type_id)`, mutably.
    pub fn get_index_mut(
        &mut self,
        space_id: u8,
        type_id: u8,
    ) -> Result<&mut dyn Index, IndexError> {
        Ok(index_slot_mut(&mut self.index, space_id, type_id)?.index_mut())
    }

    /// `get_index(const object_id_type&)`.
    pub fn get_index_of(&self, id: ObjectIdType) -> Result<&dyn Index, IndexError> {
        self.get_index(id.space(), id.type_())
    }

    /// Register an index (`add_index<IndexType>`).
    pub fn add_index<I>(&mut self) -> Result<&mut I, IndexError>
    where
        I: Index + IndexTypeInfo + Default + 'static + ::std::any::Any,
    {
        self.add_index_instance(I::default())
    }

    /// Register an already built index, such as
    /// `GenericIndex::with_direct(bits)` for a C++ `primary_index<Index,
    /// DirectBits>`.
    pub fn add_index_instance<I>(&mut self, index: I) -> Result<&mut I, IndexError>
    where
        I: Index + IndexTypeInfo + 'static + ::std::any::Any,
    {
        let space_id = I::space_id();
        let type_id = <I as IndexTypeInfo>::type_id();
        if space_id as usize >= self.index.len() {
            return Err(IndexError::SpaceOverflow {
                space_id,
                index_size: self.index.len(),
            });
        }
        if self.index[space_id as usize].len() <= type_id as usize {
            self.index[space_id as usize].resize_with(INDEX_SIZE as usize, || None);
        }
        if type_id as usize >= self.index[space_id as usize].len() {
            return Err(IndexError::TypeOverflow {
                space_id,
                type_id,
                space_size: self.index[space_id as usize].len(),
            });
        }
        if self.index[space_id as usize][type_id as usize].is_some() {
            return Err(IndexError::AlreadyExists { space_id, type_id });
        }
        self.index[space_id as usize][type_id as usize] = Some(PrimaryIndex::new(index));
        self.index[space_id as usize][type_id as usize]
            .as_mut()
            .expect("just assigned")
            .index_typed_mut::<I>()
    }

    /// The registered index of a type (`get_index_type<IndexType>`).
    pub fn get_index_type<I>(&self) -> Result<&I, IndexError>
    where
        I: Index + IndexTypeInfo + 'static + ::std::any::Any,
    {
        self.get_index(I::space_id(), <I as IndexTypeInfo>::type_id())?
            .as_any()
            .downcast_ref::<I>()
            .ok_or(IndexError::InvalidIndexType)
    }

    /// The registered index of a type, mutably.
    pub fn get_index_type_mut<I>(&mut self) -> Result<&mut I, IndexError>
    where
        I: Index + IndexTypeInfo + 'static + ::std::any::Any,
    {
        self.get_index_mut(I::space_id(), <I as IndexTypeInfo>::type_id())?
            .as_any_mut()
            .downcast_mut::<I>()
            .ok_or(IndexError::InvalidIndexType)
    }

    /// Add a secondary index to the primary index of `I`
    /// (`add_secondary_index<IndexType, SecondaryIndexType>`).
    pub fn add_secondary_index<I, S>(&mut self) -> Result<&mut S, IndexError>
    where
        I: Index + IndexTypeInfo,
        S: SecondaryIndex + Default,
    {
        let slot = index_slot_mut(&mut self.index, I::space_id(), <I as IndexTypeInfo>::type_id())?;
        Ok(slot.add_secondary_index(S::default()))
    }

    /// Find a secondary index by type.
    pub fn get_secondary_index<S: SecondaryIndex>(&self) -> Result<&S, IndexError> {
        for row in &self.index {
            for cell in row.iter().flatten() {
                if let Ok(found) = cell.get_secondary_index::<S>() {
                    return Ok(found);
                }
            }
        }
        Err(IndexError::InvalidIndexType)
    }

    /// Find a secondary index of a primary index by type.
    pub fn get_secondary_index_for<I, S>(&self) -> Result<&S, IndexError>
    where
        I: Index + IndexTypeInfo,
        S: SecondaryIndex,
    {
        index_slot(&self.index, I::space_id(), <I as IndexTypeInfo>::type_id())?.get_secondary_index::<S>()
    }

    /// Register an observer on the primary index of `I`.
    pub fn add_observer<I>(
        &mut self,
        observer: Box<dyn IndexObserver>,
    ) -> Result<(), IndexError>
    where
        I: Index + IndexTypeInfo,
    {
        index_slot_mut(&mut self.index, I::space_id(), <I as IndexTypeInfo>::type_id())?.add_observer(observer);
        Ok(())
    }

    /// `find_object`: the object with `id`, if the index exists.
    pub fn find_object(&self, id: ObjectIdType) -> Result<Option<&dyn Object>, IndexError> {
        Ok(self.get_index_of(id)?.find(id))
    }

    /// `get_object`: the object with `id`, asserting it exists.
    pub fn get_object(&self, id: ObjectIdType) -> Result<&dyn Object, IndexError> {
        self.get_index_of(id)?.get(id)
    }

    /// The object with `id` as its concrete type.
    pub fn get<T: Object>(&self, id: ObjectIdType) -> Result<&T, IndexError> {
        Ok(Self::cast(self.get_object(id)?))
    }

    /// The object with `id`, if present, as its concrete type.
    pub fn find<T: Object>(&self, id: ObjectIdType) -> Result<Option<&T>, IndexError> {
        Ok(self
            .find_object(id)?
            .and_then(|obj| obj.as_any().downcast_ref::<T>()))
    }

    /// `object_database::cast`: downcast an object reference.
    pub fn cast<T: Object>(obj: &dyn Object) -> &T {
        obj.as_any().downcast_ref::<T>().expect("wrong object type")
    }

    /// `object_database::cast`, mutably.
    pub fn cast_mut<T: Object>(obj: &mut dyn Object) -> &mut T {
        obj.as_any_mut()
            .downcast_mut::<T>()
            .expect("wrong object type")
    }

    /// Insert an object.
    pub fn insert(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
        let id = obj.id();
        let slot = index_slot_mut(&mut self.index, id.space(), id.type_())?;
        slot.insert(obj, &mut self.undo_db)
    }

    /// Create an object with the next id and fill it with `constructor`.
    pub fn create<T, F>(&mut self, constructor: F) -> Result<ObjectIdType, IndexError>
    where
        T: Object + ObjectType + Default,
        F: FnOnce(&mut T),
    {
        let mut constructor = Some(constructor);
        let slot = index_slot_mut(
            &mut self.index,
            T::object_space_id(),
            T::object_type_id(),
        )?;
        slot.create(
            &mut |obj: &mut dyn Object| {
                let typed = obj
                    .as_any_mut()
                    .downcast_mut::<T>()
                    .expect("the index stores T");
                let constructor = constructor.take().expect("called once");
                constructor(typed);
            },
            &mut self.undo_db,
        )
    }

    /// Modify an object through its concrete type.
    pub fn modify<T, F>(&mut self, id: ObjectIdType, modify: F) -> Result<(), IndexError>
    where
        T: Object,
        F: FnOnce(&mut T),
    {
        let mut modify = Some(modify);
        let slot = index_slot_mut(&mut self.index, id.space(), id.type_())?;
        slot.modify(
            id,
            &mut |obj: &mut dyn Object| {
                let typed = obj
                    .as_any_mut()
                    .downcast_mut::<T>()
                    .expect("the object has type T");
                let modify = modify.take().expect("called once");
                modify(typed);
            },
            &mut self.undo_db,
        )
    }

    /// Modify an object with a functor that can fail: on `Err` the object is
    /// restored, so it stays as it was.
    ///
    /// This is the Rattle counterpart of a C++ modify functor that throws:
    /// Rattle has no unwinding, so the functor returns the error instead.
    pub fn try_modify<T, F, E>(
        &mut self,
        id: ObjectIdType,
        modify: F,
    ) -> Result<Result<(), E>, IndexError>
    where
        T: Object + Clone,
        F: FnOnce(&mut T) -> Result<(), E>,
    {
        let original = match self.find::<T>(id)? {
            Some(object) => object.clone(),
            None => return Ok(Ok(())),
        };
        let mut outcome = None;
        self.modify::<T, _>(id, |object| match modify(object) {
            Ok(()) => outcome = Some(Ok(())),
            Err(error) => {
                *object = original.clone();
                outcome = Some(Err(error));
            }
        })?;
        Ok(outcome.expect("the modify functor runs once"))
    }

    /// Modify an object with an untyped callback.
    pub fn modify_object(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError> {
        let slot = index_slot_mut(&mut self.index, id.space(), id.type_())?;
        slot.modify(id, modify, &mut self.undo_db)
    }

    /// Remove an object.
    pub fn remove(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
        let slot = index_slot_mut(&mut self.index, id.space(), id.type_())?;
        slot.remove(id, &mut self.undo_db)
    }

    /// `save_undo`: called before an object is modified.
    pub fn save_undo(&mut self, obj: &dyn Object) {
        self.undo_db.on_modify(obj);
    }

    /// `save_undo_add`: called after an object is added.
    pub fn save_undo_add(&mut self, obj: &dyn Object) {
        self.undo_db.on_create(obj);
    }

    /// `save_undo_remove`: called before an object is removed.
    pub fn save_undo_remove(&mut self, obj: &dyn Object) {
        self.undo_db.on_remove(obj);
    }

    /// `pop_undo`: drop a committed undo state, restoring it backwards.
    pub fn pop_undo(&mut self) -> Result<(), IndexError> {
        self.undo_db.pop_commit(&mut self.index)
    }

    /// Open a session on the undo database.
    pub fn start_undo_session(&mut self, force_enable: bool) -> Session {
        self.undo_db.start_undo_session(force_enable)
    }

    /// Commit a session.
    pub fn commit_session(&mut self, session: Session) -> Result<(), IndexError> {
        session.commit(&mut self.undo_db)
    }

    /// Undo a session.
    pub fn undo_session(&mut self, session: Session) -> Result<(), IndexError> {
        session.undo(&mut self.undo_db, &mut self.index)
    }

    /// Merge a session into the one below it.
    pub fn merge_session(&mut self, session: Session) -> Result<(), IndexError> {
        session.merge(&mut self.undo_db)
    }

    /// Open every registered index from `data_dir`.
    pub fn open(&mut self, data_dir: &Path) -> Result<(), IndexError> {
        self.data_dir = data_dir.to_path_buf();
        let database_dir = self.data_dir.join("object_database");
        if database_dir.join("lock").exists() {
            // The C++ logs "Ignoring locked object_database" and returns.
            return Ok(());
        }
        for (space, row) in self.index.iter_mut().enumerate() {
            for (type_id, cell) in row.iter_mut().enumerate() {
                if let Some(slot) = cell {
                    slot.open(&database_dir.join(space.to_string()).join(type_id.to_string()))?;
                }
            }
        }
        Ok(())
    }

    /// Save every registered index under `data_dir`.
    pub fn flush(&mut self) -> Result<(), IndexError> {
        let data_dir = self.data_dir.clone();
        let tmp_dir = data_dir.join("object_database.tmp");
        let old_dir = data_dir.join("object_database.old");
        let target_dir = data_dir.join("object_database");

        if tmp_dir.exists() {
            std::fs::remove_dir_all(&tmp_dir)?;
        }
        std::fs::create_dir_all(tmp_dir.join("lock"))?;
        for (space, row) in self.index.iter().enumerate() {
            std::fs::create_dir_all(tmp_dir.join(space.to_string()))?;
            for (type_id, cell) in row.iter().enumerate() {
                if let Some(slot) = cell {
                    slot.save(&tmp_dir.join(space.to_string()).join(type_id.to_string()))?;
                }
            }
        }
        std::fs::remove_dir_all(tmp_dir.join("lock"))?;
        if target_dir.exists() {
            if old_dir.exists() {
                std::fs::remove_dir_all(&old_dir)?;
            }
            std::fs::rename(&target_dir, &old_dir)?;
        }
        std::fs::rename(&tmp_dir, &target_dir)?;
        if old_dir.exists() {
            std::fs::remove_dir_all(&old_dir)?;
        }
        Ok(())
    }

    /// Remove the on-disk database.
    pub fn wipe(&mut self, data_dir: &Path) -> Result<(), IndexError> {
        self.close();
        let database_dir = data_dir.join("object_database");
        if database_dir.exists() {
            std::fs::remove_dir_all(database_dir)?;
        }
        Ok(())
    }

    /// `close`: the C++ has an empty body.
    pub fn close(&mut self) {}
}

impl UndoStore for Vec<Vec<Option<PrimaryIndex>>> {
    fn get_object(&self, id: ObjectIdType) -> Option<&dyn Object> {
        index_slot(self, id.space(), id.type_())
            .ok()?
            .index()
            .find(id)
    }

    fn insert_object(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
        let id = obj.id();
        index_slot_mut(self, id.space(), id.type_())?.insert_without_undo(obj)
    }

    fn remove_object(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
        index_slot_mut(self, id.space(), id.type_())?.remove_without_undo(id)
    }

    fn modify_object(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError> {
        index_slot_mut(self, id.space(), id.type_())?.modify_without_undo(id, modify)
    }

    fn set_next_id(
        &mut self,
        space_id: u8,
        type_id: u8,
        id: ObjectIdType,
    ) -> Result<(), IndexError> {
        index_slot_mut(self, space_id, type_id)?
            .index_mut()
            .set_next_id(id);
        Ok(())
    }
}

/// A deterministic pseudo-random generator for the tests (the crate has no
/// external dependencies).
#[cfg(test)]
struct Lcg(u64);

#[cfg(test)]
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generic_index::test_support::TestIndex;
    use crate::object::test_support::TestObject;
    use std::collections::BTreeMap;

    fn object_id(instance: u64) -> ObjectIdType {
        ObjectIdType::new(1, 2, instance).unwrap()
    }

    fn new_db() -> ObjectDatabase {
        let mut db = ObjectDatabase::new();
        db.add_index::<TestIndex>().unwrap();
        db
    }

    fn state(db: &ObjectDatabase, instance: u64) -> (u64, u64, u64) {
        let object = db.get::<TestObject>(object_id(instance)).unwrap();
        (object.value, object.owner, object.tag)
    }

    #[test]
    fn index_registration_and_lookup_errors() {
        let mut db = ObjectDatabase::new();
        assert!(matches!(
            db.get_index(1, 2),
            Err(IndexError::TypeOutOfRange { .. })
        ));
        assert!(matches!(
            db.get_index(255, 0),
            Err(IndexError::SpaceOutOfRange { .. })
        ));

        db.add_index::<TestIndex>().unwrap();
        assert!(db.get_index(1, 2).is_ok());
        assert!(matches!(
            db.get_index(1, 3),
            Err(IndexError::NotInitialized { .. })
        ));
        assert!(matches!(
            db.add_index::<TestIndex>(),
            Err(IndexError::AlreadyExists { .. })
        ));
        assert!(db.get_index_type::<TestIndex>().is_ok());
    }

    #[test]
    fn create_find_modify_remove() {
        let mut db = new_db();
        let id = db
            .create::<TestObject, _>(|obj| {
                obj.value = 10;
                obj.owner = 1;
                obj.tag = 100;
            })
            .unwrap();
        assert_eq!(id.to_string(), "1.2.0");
        assert_eq!(db.get_index_type::<TestIndex>().unwrap().get_next_id().to_string(), "1.2.1");
        assert_eq!(state(&db, 0), (10, 1, 100));
        assert!(db.find_object(id).unwrap().is_some());
        assert!(db.find_object(object_id(5)).unwrap().is_none());
        assert!(matches!(
            db.get_object(object_id(5)),
            Err(IndexError::NotFound(_))
        ));

        db.modify::<TestObject, _>(id, |obj| {
            obj.value = 20;
            obj.tag = 200;
        })
        .unwrap();
        assert_eq!(state(&db, 0), (20, 1, 200));

        db.remove(id).unwrap();
        assert!(db.find_object(id).unwrap().is_none());
        assert_eq!(db.get_index_type::<TestIndex>().unwrap().indices().len(), 0);
    }

    #[test]
    fn create_and_modify_reject_duplicate_keys() {
        let mut db = new_db();
        db.create::<TestObject, _>(|obj| {
            obj.value = 1;
            obj.owner = 1;
        })
        .unwrap();
        assert!(matches!(
            db.create::<TestObject, _>(|obj| {
                obj.value = 2;
                obj.owner = 1;
            }),
            Err(IndexError::CreateUniqueness)
        ));
        let second = db.create::<TestObject, _>(|obj| {
            obj.value = 2;
            obj.owner = 2;
        })
        .unwrap();
        assert!(matches!(
            db.modify::<TestObject, _>(second, |obj| obj.owner = 1),
            Err(IndexError::ModifyUniqueness)
        ));
        assert_eq!(db.get::<TestObject>(second).unwrap().owner, 2);
    }

    #[test]
    fn observers_and_secondary_indices_are_notified() {
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Events(Rc<RefCell<Vec<String>>>);
        impl IndexObserver for Events {
            fn on_add(&mut self, obj: &dyn Object) {
                self.0.borrow_mut().push(format!("add {}", obj.id()));
            }
            fn on_remove(&mut self, obj: &dyn Object) {
                self.0.borrow_mut().push(format!("remove {}", obj.id()));
            }
            fn on_modify(&mut self, obj: &dyn Object) {
                self.0.borrow_mut().push(format!("modify {}", obj.id()));
            }
        }

        #[derive(Default)]
        struct Counter {
            inserted: u32,
            removed: u32,
            modified: u32,
        }
        impl SecondaryIndex for Counter {
            fn object_inserted(&mut self, _obj: &dyn Object) -> Result<(), IndexError> {
                self.inserted += 1;
                Ok(())
            }
            fn object_removed(&mut self, _obj: &dyn Object) -> Result<(), IndexError> {
                self.removed += 1;
                Ok(())
            }
            fn object_modified(&mut self, _obj: &dyn Object) -> Result<(), IndexError> {
                self.modified += 1;
                Ok(())
            }
        }

        let events = Rc::new(RefCell::new(Vec::new()));
        let mut db = new_db();
        db.add_observer::<TestIndex>(Box::new(Events(Rc::clone(&events))))
            .unwrap();
        db.add_secondary_index::<TestIndex, Counter>().unwrap();

        let id = db.create::<TestObject, _>(|_| {}).unwrap();
        db.modify::<TestObject, _>(id, |_| {}).unwrap();
        db.remove(id).unwrap();

        assert_eq!(
            *events.borrow(),
            vec![
                "add 1.2.0".to_string(),
                "modify 1.2.0".to_string(),
                "remove 1.2.0".to_string()
            ]
        );
        let counter = db.get_secondary_index::<Counter>().unwrap();
        assert_eq!((counter.inserted, counter.modified, counter.removed), (1, 1, 1));
    }

    #[test]
    fn undo_restores_the_object_and_the_next_id() {
        // tests/tests/database_tests.cpp, undo_test.
        let mut db = new_db();
        let session = db.start_undo_session(false);
        let first = db.create::<TestObject, _>(|_| {}).unwrap();
        assert_eq!(first.instance(), 0);
        db.undo_session(session).unwrap();

        let session = db.start_undo_session(false);
        let second = db.create::<TestObject, _>(|_| {}).unwrap();
        assert_eq!(first, second);
        assert_eq!(db.get_index_type::<TestIndex>().unwrap().get_next_id().instance(), 1);
        // The C++ test lets the session's destructor undo this creation.
        db.undo_session(session).unwrap();
        assert_eq!(db.get_index_type::<TestIndex>().unwrap().get_next_id().instance(), 0);
    }

    #[test]
    fn merge_keeps_the_changes() {
        // tests/tests/database_tests.cpp, merge_test.
        let mut db = new_db();
        let session = db.start_undo_session(false);
        let id = db.create::<TestObject, _>(|obj| obj.value = 42).unwrap();
        db.merge_session(session).unwrap();

        assert_eq!(db.get::<TestObject>(id).unwrap().value, 42);
        // The merge of the only state pops it (the C++ special case).
        assert_eq!(db.undo_db.size(), 0);
    }

    #[test]
    fn pop_undo_restores_a_committed_state() {
        let mut db = new_db();
        let session = db.start_undo_session(false);
        db.create::<TestObject, _>(|obj| obj.value = 1).unwrap();
        db.commit_session(session).unwrap();
        assert_eq!(db.get::<TestObject>(object_id(0)).unwrap().value, 1);

        db.pop_undo().unwrap();
        assert!(db.find_object(object_id(0)).unwrap().is_none());
        assert_eq!(db.get_index_type::<TestIndex>().unwrap().get_next_id().instance(), 0);
        assert_eq!(db.undo_db.size(), 0);
    }

    #[test]
    fn removing_a_new_object_cancels_the_undo_of_its_creation() {
        let mut db = new_db();
        let session = db.start_undo_session(false);
        let id = db.create::<TestObject, _>(|_| {}).unwrap();
        db.remove(id).unwrap();
        db.undo_session(session).unwrap();

        // It was created and removed in the same session: undo must not try
        // to remove it again, and the id is free again.
        assert!(db.find_object(id).unwrap().is_none());
        assert!(db.undo_db.head().is_err());
        let next = db.create::<TestObject, _>(|_| {}).unwrap();
        assert_eq!(next, id);
    }

    #[test]
    fn flush_and_open_round_trip() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "db-core-object-database-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let mut db = new_db();
        db.create::<TestObject, _>(|obj| {
            obj.value = 1;
            obj.owner = 10;
            obj.tag = 100;
        })
        .unwrap();
        db.create::<TestObject, _>(|obj| {
            obj.value = 2;
            obj.owner = 20;
            obj.tag = 200;
        })
        .unwrap();
        let next = db.get_index_type::<TestIndex>().unwrap().get_next_id();
        db.open(&dir).unwrap();
        db.flush().unwrap();

        let mut reopened = new_db();
        reopened.open(&dir).unwrap();
        assert_eq!(
            reopened.get_index_type::<TestIndex>().unwrap().get_next_id(),
            next
        );
        assert_eq!(state(&reopened, 0), (1, 10, 100));
        assert_eq!(state(&reopened, 1), (2, 20, 200));
        assert_eq!(
            reopened
                .get_index_type::<TestIndex>()
                .unwrap()
                .indices()
                .len(),
            2
        );

        reopened.wipe(&dir).unwrap();
        assert!(!dir.join("object_database").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn direct_index_is_notified_on_every_mutation() {
        let mut db = ObjectDatabase::new();
        db.add_index_instance(TestIndex::with_direct(8).unwrap())
            .unwrap();
        let id = db.create::<TestObject, _>(|_| {}).unwrap();
        assert_eq!(
            db.get_index_type::<TestIndex>()
                .unwrap()
                .direct_index()
                .unwrap()
                .get(id)
                .unwrap(),
            id
        );
        db.modify::<TestObject, _>(id, |obj| obj.value = 3).unwrap();
        db.remove(id).unwrap();
        assert!(
            db.get_index_type::<TestIndex>()
                .unwrap()
                .direct_index()
                .unwrap()
                .find(id)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn randomized_undo_redo_round_trips() {
        let mut db = new_db();
        let mut rng = Lcg(0x5eed_1234_abcd_9876);
        // instance -> (value, owner, tag)
        let mut model: BTreeMap<u64, (u64, u64, u64)> = BTreeMap::new();
        let mut next_instance = 0u64;
        // Every live object gets a distinct value, so the unique composite
        // index (value based) never collides by accident.
        let mut next_value = 0u64;
        // The pre-state of every committed session, in stack order.
        let mut committed: Vec<(BTreeMap<u64, (u64, u64, u64)>, u64)> = Vec::new();
        let (mut undos, mut commits, mut merges, mut pops) = (0u32, 0u32, 0u32, 0u32);

        let snapshot = |model: &BTreeMap<u64, (u64, u64, u64)>, next: u64| (model.clone(), next);

        for _round in 0..120 {
            let (model_at_start, next_at_start) = snapshot(&model, next_instance);
            let session = db.start_undo_session(false);

            let operations = 1 + rng.below(5);
            for _ in 0..operations {
                match rng.below(10) {
                    0..=3 => {
                        // Create with a unique owner.
                        let instance = next_instance;
                        let value = next_value;
                        next_value += 1;
                        let tag = rng.below(3);
                        let id = db
                            .create::<TestObject, _>(|obj| {
                                obj.value = value;
                                obj.owner = instance;
                                obj.tag = tag;
                            })
                            .unwrap();
                        assert_eq!(id, object_id(instance));
                        model.insert(instance, (value, instance, tag));
                        next_instance += 1;
                    }
                    4..=6 if !model.is_empty() => {
                        // Modify.
                        let keys: Vec<u64> = model.keys().copied().collect();
                        let instance = keys[rng.below(keys.len() as u64) as usize];
                        let value = next_value;
                        next_value += 1;
                        let tag = rng.below(3);
                        db.modify::<TestObject, _>(object_id(instance), |obj| {
                            obj.value = value;
                            obj.tag = tag;
                        })
                        .unwrap();
                        let entry = model.get_mut(&instance).unwrap();
                        entry.0 = value;
                        entry.2 = tag;
                    }
                    7 if !model.is_empty() => {
                        // Remove.
                        let keys: Vec<u64> = model.keys().copied().collect();
                        let instance = keys[rng.below(keys.len() as u64) as usize];
                        db.remove(object_id(instance)).unwrap();
                        model.remove(&instance);
                    }
                    8 => {
                        // Create and remove in the same session.
                        let instance = next_instance;
                        let value = next_value;
                        next_value += 1;
                        let id = db
                            .create::<TestObject, _>(|obj| {
                                obj.value = value;
                                obj.owner = instance;
                            })
                            .unwrap();
                        db.remove(id).unwrap();
                        next_instance += 1;
                        // The id is not in the model: the object is gone, but
                        // the next-id advanced inside the session.
                        let _ = instance;
                    }
                    _ => {
                        // Modify a value to a duplicate owner (must fail and
                        // change nothing) when there are two objects.
                        if model.len() >= 2 {
                            let keys: Vec<u64> = model.keys().copied().collect();
                            let a = keys[rng.below(keys.len() as u64) as usize];
                            let b = keys[(rng.below(keys.len() as u64)) as usize];
                            if a != b {
                                let owner = model[&b].1;
                                let result = db.modify::<TestObject, _>(object_id(a), |obj| {
                                    obj.owner = owner;
                                });
                                assert!(matches!(result, Err(IndexError::ModifyUniqueness)));
                            }
                        }
                    }
                }
            }

            match rng.below(3) {
                0 => {
                    // Commit: the state stays on the undo stack.
                    db.commit_session(session).unwrap();
                    committed.push(snapshot(&model_at_start, next_at_start));
                    commits += 1;
                }
                1 => {
                    // Undo: the model goes back to the start of the session.
                    db.undo_session(session).unwrap();
                    model = model_at_start;
                    next_instance = next_at_start;
                    undos += 1;
                }
                _ => {
                    // Merge: the state folds into the previous one, so a later
                    // pop_undo still restores the oldest pre-state.
                    db.merge_session(session).unwrap();
                    merges += 1;
                }
            }

            // Occasionally pop a committed state.
            if rng.below(4) == 0 && db.undo_db.active_sessions() == 0 && !committed.is_empty() {
                let (expected_model, expected_next) = committed.pop().unwrap();
                db.pop_undo().unwrap();
                model = expected_model;
                next_instance = expected_next;
                pops += 1;
            }

            // The database and the model agree.
            let index = db.get_index_type::<TestIndex>().unwrap();
            assert_eq!(index.indices().len() as u64, model.len() as u64);
            assert_eq!(index.get_next_id().instance(), next_instance);
            for (instance, expected) in &model {
                let object = db.get::<TestObject>(object_id(*instance)).unwrap();
                assert_eq!(
                    (object.value, object.owner, object.tag),
                    *expected,
                    "object {instance}"
                );
            }
            // No extra objects in any index.
            let mut seen = BTreeMap::new();
            index.indices().for_each_in_order(&mut |object| {
                seen.insert(object.id().instance(), object.owner);
            });
            assert_eq!(seen.len(), model.len());
        }

        // Every path was exercised.
        assert!(undos > 0, "no undo");
        assert!(commits > 0, "no commit");
        assert!(merges > 0, "no merge");
        assert!(pops > 0, "no pop_undo");
    }
}
