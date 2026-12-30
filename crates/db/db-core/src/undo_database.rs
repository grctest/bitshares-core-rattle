//! The undo database: multi-level rollback of object changes.
//!
//! Port of `libraries/db/include/graphene/db/undo_database.hpp` and
//! `libraries/db/undo_database.cpp`.
//!
//! A session is a level on a stack. While it is open, every create, modify and
//! remove records enough information to undo it: the old value of a modified
//! object, the ids of new objects, the previous next-id of every index that
//! allocated one, and the value of removed objects. Committing a session keeps
//! its state on the stack (it can still be popped by `pop_undo`); undoing it
//! replays the state backwards and drops it; merging it folds it into the
//! session below.
//!
//! # Differences from the C++
//!
//! - The C++ `session` holds a `undo_database&` and undoes in its destructor.
//!   A Rust value cannot borrow the database for the whole session and still
//!   let the session's owner mutate the database, so [`Session`] is a token:
//!   pass it back to [`Session::commit`], [`Session::undo`] or
//!   [`Session::merge`]. Dropping an unfinished session does **not** undo.
//! - Undo state containers are `BTreeMap`/`BTreeSet` instead of
//!   `unordered_map`/`unordered_set`. The C++ iteration order is unspecified;
//!   the port is deterministic (ascending ids), which is a refinement, not a
//!   change of what is restored.
//! - The C++ reaches the database through `object_database&`; here the
//!   operations that need it take a [`UndoStore`], implemented by the object
//!   database's index table.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use protocol::types::object_id::ObjectIdType;

use crate::index::IndexError;
use crate::object::Object;

/// `undo_state`: what one session recorded.
#[derive(Default)]
pub struct UndoState {
    /// The value of each object before its first modification in the session.
    pub old_values: BTreeMap<ObjectIdType, Box<dyn Object>>,
    /// The next id of each index before its first allocation in the session.
    pub old_index_next_ids: BTreeMap<ObjectIdType, ObjectIdType>,
    /// Objects created in the session.
    pub new_ids: BTreeSet<ObjectIdType>,
    /// Objects removed in the session, with their value before removal.
    pub removed: BTreeMap<ObjectIdType, Box<dyn Object>>,
}

impl UndoState {
    /// An empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.old_values.is_empty()
            && self.old_index_next_ids.is_empty()
            && self.new_ids.is_empty()
            && self.removed.is_empty()
    }
}

/// What applying an undo state needs from the object database.
pub trait UndoStore {
    /// The object with `id`.
    fn get_object(&self, id: ObjectIdType) -> Option<&dyn Object>;

    /// Insert an object, keeping its id.
    fn insert_object(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError>;

    /// Remove the object with `id`.
    fn remove_object(&mut self, id: ObjectIdType) -> Result<(), IndexError>;

    /// Modify the object with `id`.
    fn modify_object(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError>;

    /// Set an index's next id.
    fn set_next_id(&mut self, space_id: u8, type_id: u8, id: ObjectIdType)
    -> Result<(), IndexError>;
}

/// The undo session token, the port of `undo_database::session`.
///
/// It is finished exactly once, with [`Session::commit`], [`Session::undo`] or
/// [`Session::merge`].
#[must_use = "a C++ session undoes on destruction; here call commit, undo or merge"]
pub struct Session {
    apply_undo: bool,
    disable_on_exit: bool,
}

impl Session {
    /// Whether an unfinished session would undo or merge.
    pub fn apply_undo(&self) -> bool {
        self.apply_undo
    }

    /// Whether the database was force-enabled for this session and will be
    /// disabled when it ends.
    pub fn disables_on_exit(&self) -> bool {
        self.disable_on_exit
    }

    /// `session::commit`: keep the recorded state on the stack.
    pub fn commit(mut self, db: &mut UndoDatabase) -> Result<(), IndexError> {
        self.apply_undo = false;
        let result = db.commit();
        if self.disable_on_exit {
            db.disable();
        }
        result
    }

    /// `session::undo`: apply the recorded state backwards and drop it.
    pub fn undo(
        mut self,
        db: &mut UndoDatabase,
        store: &mut dyn UndoStore,
    ) -> Result<(), IndexError> {
        let result = if self.apply_undo {
            db.undo(store)
        } else {
            Ok(())
        };
        self.apply_undo = false;
        if self.disable_on_exit {
            db.disable();
        }
        result
    }

    /// `session::merge`: fold the session into the one below.
    pub fn merge(mut self, db: &mut UndoDatabase) -> Result<(), IndexError> {
        let result = if self.apply_undo { db.merge() } else { Ok(()) };
        self.apply_undo = false;
        if self.disable_on_exit {
            db.disable();
        }
        result
    }
}

/// `undo_database`.
pub struct UndoDatabase {
    active_sessions: u32,
    disabled: bool,
    stack: VecDeque<UndoState>,
    max_size: usize,
}

impl Default for UndoDatabase {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoDatabase {
    /// A disabled database with a maximum of 256 states, as the C++
    /// constructor's defaults (the object database enables it).
    pub fn new() -> Self {
        Self {
            active_sessions: 0,
            disabled: true,
            stack: VecDeque::new(),
            max_size: 256,
        }
    }

    /// Enable undo recording.
    pub fn enable(&mut self) {
        self.disabled = false;
    }

    /// Disable undo recording.
    pub fn disable(&mut self) {
        self.disabled = true;
    }

    /// Whether recording is enabled.
    pub fn enabled(&self) -> bool {
        !self.disabled
    }

    /// `start_undo_session`: open a session.
    ///
    /// When the database is disabled and `force_enable` is false, the returned
    /// session is a no-op (the C++ still hands out an undo-on-exit session; a
    /// token has nothing to undo).
    pub fn start_undo_session(&mut self, force_enable: bool) -> Session {
        if self.disabled && !force_enable {
            return Session {
                apply_undo: true,
                disable_on_exit: false,
            };
        }
        let disable_on_exit = self.disabled && force_enable;
        if force_enable {
            self.disabled = false;
        }
        while self.size() > self.max_size() {
            self.stack.pop_front();
        }
        self.stack.push_back(UndoState::new());
        self.active_sessions += 1;
        Session {
            apply_undo: true,
            disable_on_exit,
        }
    }

    /// `on_create`: record a new object and the index's previous next-id.
    pub fn on_create(&mut self, obj: &dyn Object) {
        if self.disabled {
            return;
        }
        if self.stack.is_empty() {
            self.stack.push_back(UndoState::new());
        }
        let state = self.stack.back_mut().expect("just ensured");
        let index_id = ObjectIdType::new(obj.id().space(), obj.id().type_(), 0)
            .expect("index id always fits");
        state
            .old_index_next_ids
            .entry(index_id)
            .or_insert_with(|| obj.id());
        state.new_ids.insert(obj.id());
    }

    /// `on_modify`: save the object's value before its first modification in
    /// the session. Objects that are new in the session are skipped.
    pub fn on_modify(&mut self, obj: &dyn Object) {
        if self.disabled {
            return;
        }
        if self.stack.is_empty() {
            self.stack.push_back(UndoState::new());
        }
        let state = self.stack.back_mut().expect("just ensured");
        if state.new_ids.contains(&obj.id()) {
            return;
        }
        if state.old_values.contains_key(&obj.id()) {
            return;
        }
        state.old_values.insert(obj.id(), obj.clone_object());
    }

    /// `on_remove`: record a removal, or cancel a creation that happened in
    /// this session (the object never existed before the session, and does not
    /// exist now).
    pub fn on_remove(&mut self, obj: &dyn Object) {
        if self.disabled {
            return;
        }
        if self.stack.is_empty() {
            self.stack.push_back(UndoState::new());
        }
        let state = self.stack.back_mut().expect("just ensured");
        if state.new_ids.remove(&obj.id()) {
            return;
        }
        if let Some(old) = state.old_values.remove(&obj.id()) {
            state.removed.insert(obj.id(), old);
            return;
        }
        if state.removed.contains_key(&obj.id()) {
            return;
        }
        state.removed.insert(obj.id(), obj.clone_object());
    }

    /// `session::commit` on the database side.
    fn commit(&mut self) -> Result<(), IndexError> {
        if self.active_sessions == 0 {
            return Err(IndexError::NoActiveUndoSession);
        }
        self.active_sessions -= 1;
        Ok(())
    }

    /// Apply the top state backwards and drop it.
    fn undo(&mut self, store: &mut dyn UndoStore) -> Result<(), IndexError> {
        if self.disabled {
            return Err(IndexError::UndoDisabled);
        }
        if self.active_sessions == 0 {
            return Err(IndexError::NoActiveUndoSession);
        }
        self.disable();
        // As the C++, a failure here leaves the database disabled and the
        // state on the stack.
        self.apply_top(store)?;
        self.stack.pop_back();
        self.enable();
        self.active_sessions -= 1;
        Ok(())
    }

    /// `undo_database::merge`: fold the top state into the one below it.
    fn merge(&mut self) -> Result<(), IndexError> {
        if self.active_sessions == 0 {
            return Err(IndexError::NoActiveUndoSession);
        }
        if self.active_sessions == 1 && self.stack.len() == 1 {
            self.stack.pop_back();
            self.active_sessions -= 1;
            return Ok(());
        }
        if self.stack.len() < 2 {
            return Err(IndexError::EmptyUndoStack);
        }
        let state = self.stack.pop_back().expect("checked");
        let previous = self.stack.back_mut().expect("checked");

        // The composition matrix of undo_database.cpp. Type A is a no-op,
        // type B copies from `state`, type C is handled explicitly.
        for (id, obj) in state.old_values {
            if previous.new_ids.contains(&id) {
                // new + upd -> new (A)
                continue;
            }
            if previous.old_values.contains_key(&id) {
                // upd(was=X) + upd(was=Y) -> upd(was=X) (A)
                continue;
            }
            // del + upd is impossible.
            debug_assert!(!previous.removed.contains_key(&id));
            // nop + upd(was=Y) -> upd(was=Y) (B)
            previous.old_values.insert(id, obj);
        }
        for id in state.new_ids {
            previous.new_ids.insert(id);
        }
        for (index_id, next_id) in state.old_index_next_ids {
            previous.old_index_next_ids.entry(index_id).or_insert(next_id);
        }
        for (id, obj) in state.removed {
            if previous.new_ids.remove(&id) {
                // new + del -> nop (C)
                continue;
            }
            if let Some(old) = previous.old_values.remove(&id) {
                // upd(was=X) + del(was=Y) -> del(was=X) (C)
                previous.removed.insert(id, old);
                continue;
            }
            // del + del is impossible.
            debug_assert!(!previous.removed.contains_key(&id));
            // nop + del(was=Y) -> del(was=Y) (B)
            previous.removed.insert(id, obj);
        }
        self.active_sessions -= 1;
        Ok(())
    }

    /// `pop_commit`: apply and drop the top committed state, even with no
    /// active session (the C++ `object_database::pop_undo`).
    pub fn pop_commit(&mut self, store: &mut dyn UndoStore) -> Result<(), IndexError> {
        if self.active_sessions != 0 {
            return Err(IndexError::ActiveUndoSession);
        }
        if self.stack.is_empty() {
            return Err(IndexError::EmptyUndoStack);
        }
        self.disable();
        match self.apply_top(store) {
            Ok(()) => {
                self.stack.pop_back();
                self.enable();
                Ok(())
            }
            Err(error) => {
                self.enable();
                Err(error)
            }
        }
    }

    /// Replay the top state backwards: restore modified values, delete new
    /// objects, restore next ids and reinsert removed objects.
    fn apply_top(&mut self, store: &mut dyn UndoStore) -> Result<(), IndexError> {
        let state = self.stack.back_mut().ok_or(IndexError::EmptyUndoStack)?;
        for (_, obj) in state.old_values.iter_mut() {
            let id = obj.id();
            store.modify_object(id, &mut |target| target.move_from(obj.as_mut()))?;
        }
        for id in &state.new_ids {
            store.remove_object(*id)?;
        }
        for (index_id, next_id) in &state.old_index_next_ids {
            store.set_next_id(index_id.space(), index_id.type_(), *next_id)?;
        }
        for (_, obj) in std::mem::take(&mut state.removed) {
            store.insert_object(obj)?;
        }
        Ok(())
    }

    /// The top state (`head()`), with the C++ assertion that there is one.
    pub fn head(&self) -> Result<&UndoState, IndexError> {
        self.stack.back().ok_or(IndexError::EmptyUndoStack)
    }

    /// The number of states on the stack.
    pub fn size(&self) -> usize {
        self.stack.len()
    }

    /// Set the maximum number of states.
    pub fn set_max_size(&mut self, new_max_size: usize) {
        self.max_size = new_max_size;
    }

    /// The maximum number of states.
    pub fn max_size(&self) -> usize {
        self.max_size
    }

    /// The number of open sessions.
    pub fn active_sessions(&self) -> u32 {
        self.active_sessions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::test_support::TestObject;
    use std::collections::BTreeMap;

    fn object(instance: u64, value: u64) -> TestObject {
        let mut object = TestObject::default();
        object.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        object.value = value;
        object
    }

    /// The smallest object database that can apply undo states.
    #[derive(Default)]
    struct MemoryStore {
        objects: BTreeMap<ObjectIdType, TestObject>,
        next_ids: BTreeMap<(u8, u8), ObjectIdType>,
    }

    impl UndoStore for MemoryStore {
        fn get_object(&self, id: ObjectIdType) -> Option<&dyn Object> {
            self.objects.get(&id).map(|obj| obj as &dyn Object)
        }

        fn insert_object(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
            let id = obj.id();
            let obj = obj
                .into_any()
                .downcast::<TestObject>()
                .map_err(|_| IndexError::WrongObjectType)?;
            self.objects.insert(id, *obj);
            Ok(id)
        }

        fn remove_object(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
            self.objects.remove(&id).map(|_| ()).ok_or(IndexError::NotFound(id))
        }

        fn modify_object(
            &mut self,
            id: ObjectIdType,
            modify: &mut dyn FnMut(&mut dyn Object),
        ) -> Result<(), IndexError> {
            let object = self.objects.get_mut(&id).ok_or(IndexError::NotFound(id))?;
            modify(object);
            Ok(())
        }

        fn set_next_id(
            &mut self,
            space_id: u8,
            type_id: u8,
            id: ObjectIdType,
        ) -> Result<(), IndexError> {
            self.next_ids.insert((space_id, type_id), id);
            Ok(())
        }
    }

    fn store_with(objects: &[TestObject]) -> MemoryStore {
        let mut store = MemoryStore::default();
        for obj in objects {
            store.objects.insert(obj.id(), obj.clone());
        }
        store
    }

    #[test]
    fn recording_respects_new_modified_and_removed() {
        let mut undo = UndoDatabase::new();
        undo.enable();

        undo.on_create(&object(0, 1));
        let head = undo.head().unwrap();
        assert_eq!(head.new_ids.len(), 1);
        assert_eq!(
            head.old_index_next_ids[&ObjectIdType::new(1, 2, 0).unwrap()].instance(),
            0
        );

        // A new object's modification is not saved.
        undo.on_modify(&object(0, 2));
        assert!(undo.head().unwrap().old_values.is_empty());

        // An existing object's first modification is saved, later ones are not.
        undo.on_modify(&object(1, 5));
        undo.on_modify(&object(1, 6));
        assert_eq!(undo.head().unwrap().old_values.len(), 1);
        assert_eq!(
            undo.head().unwrap().old_values[&ObjectIdType::new(1, 2, 1).unwrap()]
                .as_any()
                .downcast_ref::<TestObject>()
                .unwrap()
                .value,
            5
        );

        // Removing a modified object moves its saved value to `removed`.
        undo.on_remove(&object(1, 6));
        let head = undo.head().unwrap();
        assert!(head.old_values.is_empty());
        assert_eq!(head.removed.len(), 1);

        // Removing a new object cancels its creation.
        undo.on_remove(&object(0, 2));
        assert!(undo.head().unwrap().new_ids.is_empty());
    }

    #[test]
    fn undo_restores_modified_new_and_removed_objects() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        let mut store = store_with(&[object(1, 10)]);

        let session = undo.start_undo_session(false);
        undo.on_modify(&object(1, 10));
        store.objects.insert(ObjectIdType::new(1, 2, 1).unwrap(), object(1, 11));
        undo.on_create(&object(2, 20));
        store.objects.insert(ObjectIdType::new(1, 2, 2).unwrap(), object(2, 20));
        undo.on_remove(&object(1, 11));
        store.objects.remove(&ObjectIdType::new(1, 2, 1).unwrap());

        session.undo(&mut undo, &mut store).unwrap();

        assert_eq!(store.objects[&ObjectIdType::new(1, 2, 1).unwrap()].value, 10);
        assert!(!store.objects.contains_key(&ObjectIdType::new(1, 2, 2).unwrap()));
        assert_eq!(undo.active_sessions(), 0);
        assert_eq!(undo.size(), 0);
        assert!(undo.enabled());
    }

    #[test]
    fn commit_keeps_the_state_for_pop_undo() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        let mut store = store_with(&[object(1, 10)]);

        let session = undo.start_undo_session(false);
        undo.on_modify(&object(1, 10));
        store.objects.insert(ObjectIdType::new(1, 2, 1).unwrap(), object(1, 11));
        session.commit(&mut undo).unwrap();

        assert_eq!(undo.size(), 1);
        assert_eq!(undo.active_sessions(), 0);
        undo.pop_commit(&mut store).unwrap();
        assert_eq!(store.objects[&ObjectIdType::new(1, 2, 1).unwrap()].value, 10);
        assert_eq!(undo.size(), 0);
    }

    #[test]
    fn merge_folds_into_the_previous_state() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        let mut store = store_with(&[object(1, 10)]);

        // Outer session modifies 1 -> 11.
        let outer = undo.start_undo_session(false);
        undo.on_modify(&object(1, 10));
        store.objects.insert(ObjectIdType::new(1, 2, 1).unwrap(), object(1, 11));

        // Inner session creates 2, then merges.
        let inner = undo.start_undo_session(false);
        undo.on_create(&object(2, 20));
        store.objects.insert(ObjectIdType::new(1, 2, 2).unwrap(), object(2, 20));
        inner.merge(&mut undo).unwrap();

        assert_eq!(undo.size(), 1);
        assert_eq!(undo.active_sessions(), 1);
        assert_eq!(undo.head().unwrap().new_ids.len(), 1);

        outer.undo(&mut undo, &mut store).unwrap();
        assert_eq!(store.objects[&ObjectIdType::new(1, 2, 1).unwrap()].value, 10);
        assert!(!store.objects.contains_key(&ObjectIdType::new(1, 2, 2).unwrap()));
    }

    #[test]
    fn merge_cancels_a_create_then_remove_pair() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        let mut store = MemoryStore::default();

        let outer = undo.start_undo_session(false);
        undo.on_create(&object(0, 1));
        store.objects.insert(ObjectIdType::new(1, 2, 0).unwrap(), object(0, 1));

        let inner = undo.start_undo_session(false);
        undo.on_remove(&object(0, 1));
        store.objects.remove(&ObjectIdType::new(1, 2, 0).unwrap());
        inner.merge(&mut undo).unwrap();

        // The creation and removal cancel: undo has nothing to restore.
        outer.undo(&mut undo, &mut store).unwrap();
        assert!(store.objects.is_empty());
    }

    #[test]
    fn max_size_drops_the_oldest_states() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        undo.set_max_size(2);
        for _ in 0..4 {
            let session = undo.start_undo_session(false);
            session.commit(&mut undo).unwrap();
        }
        // The C++ trims while size() > max_size() *before* pushing, so it
        // keeps max_size + 1 states.
        assert_eq!(undo.size(), 3);
    }

    #[test]
    fn force_enable_disables_again_on_exit() {
        let mut undo = UndoDatabase::new();
        assert!(!undo.enabled());
        let session = undo.start_undo_session(true);
        assert!(undo.enabled());
        assert!(session.disables_on_exit());
        session.commit(&mut undo).unwrap();
        assert!(!undo.enabled());
    }

    #[test]
    fn session_errors() {
        let mut undo = UndoDatabase::new();
        undo.enable();
        let session = undo.start_undo_session(false);
        let mut store = MemoryStore::default();
        // No state was pushed with content, but undo of an empty state works.
        session.undo(&mut undo, &mut store).unwrap();

        let mut undo = UndoDatabase::new();
        undo.enable();
        let session = undo.start_undo_session(false);
        let mut store = MemoryStore::default();
        session.commit(&mut undo).unwrap();
        undo.pop_commit(&mut store).unwrap();
        assert!(matches!(
            undo.pop_commit(&mut store),
            Err(IndexError::EmptyUndoStack)
        ));
    }
}
