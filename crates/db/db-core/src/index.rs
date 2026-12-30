//! The index interface, observers, secondary indices and the primary-index
//! wrapper.
//!
//! Port of `libraries/db/include/graphene/db/index.hpp` and
//! `libraries/db/index.cpp`.
//!
//! The C++ code has three layers:
//!
//! - `index`: the type-erased interface of one object table (`insert`,
//!   `create`, `modify`, `remove`, id allocation, persistence).
//! - `secondary_index`: a structure that is told about every change
//!   (`object_inserted`, `about_to_modify`, ...). [`DirectIndex`] is the one
//!   defined in `index.hpp`.
//! - `base_primary_index` + `primary_index<DerivedIndex>`: the wrapper that
//!   keeps the observers and secondary indices and saves undo state around
//!   the calls. In this port that is [`PrimaryIndex`].
//!
//! Deliberate differences:
//!
//! - The C++ `base_primary_index` keeps a `object_database&`, which Rust
//!   cannot store inside an object that the database owns. The undo
//!   operations therefore take `&mut UndoDatabase` as an argument, and the
//!   database passes it in from the outside.
//! - C++ `assert`s and `FC_ASSERT`s that abort or throw become
//!   [`IndexError`] values; the messages are kept where the C++ has one.
//! - `insert`/`create` return the new [`ObjectIdType`] instead of a
//!   `const object&`; the caller looks the object up with `get`.
//! - The direct index stores ids, not raw pointers. Its chunked layout and
//!   every bound assertion are kept.

use std::any::Any;
use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::path::Path;

use fc_base::variant::VariantError;
use fc_io::raw_fwd::Error as PackError;
use protocol::types::object_id::{ObjectIdKind, ObjectIdType, TypedObjectId};

use crate::object::{Object, ObjectType};
use crate::undo_database::UndoDatabase;

/// `sha256("1.0")`, the `get_object_version()` value of C++.
///
/// The C++ hashes the string `"1.0"`; the digest is written here as a
/// constant so this crate needs no crypto dependency. It is the version tag
/// of the on-disk index format.
pub const OBJECT_VERSION: [u8; 32] = [
    208, 255, 89, 116, 182, 170, 82, 207, 86, 43, 234, 89, 33, 132, 12, 3, 42, 134, 10, 145, 163, 81,
    47, 127, 232, 247, 104, 246, 187, 224, 5, 246,
];

/// The errors of this crate, carrying the C++ assertion text where there is
/// one.
#[derive(Debug)]
pub enum IndexError {
    /// `FC_ASSERT(maybe_found != nullptr, "Unable to find Object ${id}")`.
    NotFound(ObjectIdType),
    /// `"Database index ${space_id}.${type_id} does not exist, index size is ${index.size}"`.
    SpaceOutOfRange { space_id: u8, index_size: usize },
    /// `"Database index ${space_id}.${type_id} does not exist, space size is ${space_size}"`.
    TypeOutOfRange {
        space_id: u8,
        type_id: u8,
        space_size: usize,
    },
    /// `"Database index ${space_id}.${type_id} has not been initialized"`.
    NotInitialized { space_id: u8, type_id: u8 },
    /// `"Index ${s}.${t} already exists"`.
    AlreadyExists { space_id: u8, type_id: u8 },
    /// `"Space ID ${s} overflow"`.
    SpaceOverflow { space_id: u8, index_size: usize },
    /// `"Type ID ${t} overflow"`.
    TypeOverflow { space_id: u8, type_id: u8, space_size: usize },
    /// `"invalid index type"` from `get_secondary_index`.
    InvalidIndexType,
    /// `"Could not insert object, most likely a uniqueness constraint was violated"`.
    InsertUniqueness,
    /// `"Could not create object! Most likely a uniqueness constraint is violated."`.
    CreateUniqueness,
    /// `"Could not modify object, most likely an index constraint was violated"`.
    ModifyUniqueness,
    /// A key already exists in a unique index.
    DuplicateKey,
    /// The object id already has an entry in this index.
    DuplicateObject(ObjectIdType),
    /// A non-unique index already has this object under this key.
    DuplicateEntry,
    /// The index entry for a key belongs to another object.
    KeyMismatch,
    /// `dynamic_cast` would have failed: the object is not of the index type.
    WrongObjectType,
    /// A modify callback changed the object id, which the database forbids.
    IdChanged { expected: ObjectIdType, found: ObjectIdType },
    /// `"Do you really want arrays with more than 2^63 elements???"`.
    InvalidChunkBits(u8),
    /// `"Small chunkbits is inefficient."`.
    SmallChunkBits(u8),
    /// `"Overwriting insert at {id}!"`.
    DirectIndexOverwrite(ObjectIdType),
    /// `"Out-of-order insert: {id} > {next}!"`.
    DirectIndexOutOfOrder { id: ObjectIdType, next: u64 },
    /// `"Removing out-of-range object: {id} > {next}!"`.
    DirectIndexOutOfRange { id: ObjectIdType, next: u64 },
    /// `"Removing non-existent object {id}!"`.
    DirectIndexNotPresent(ObjectIdType),
    /// A typed id of the wrong space or type was given to a direct index.
    DirectIndexWrongType { expected: u16, found: u16 },
    /// `"Modification of ID is not supported!"`.
    DirectIndexModificationMismatch {
        expected: ObjectIdType,
        found: ObjectIdType,
    },
    /// The on-disk version tag differs from [`OBJECT_VERSION`].
    IncompatibleVersion,
    /// `FC_ASSERT( !_disabled )` in `undo_database::undo`.
    UndoDisabled,
    /// `FC_ASSERT( _active_sessions > 0 )`.
    NoActiveUndoSession,
    /// `FC_ASSERT( _active_sessions == 0 )` in `pop_commit`.
    ActiveUndoSession,
    /// `FC_ASSERT( !_stack.empty() )`.
    EmptyUndoStack,
    /// The object callback failed.
    Callback(String),
    /// An `fc::raw` error.
    Pack(PackError),
    /// An `fc::variant` error.
    Variant(VariantError),
    /// An I/O error.
    Io(io::Error),
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexError::NotFound(id) => write!(f, "Unable to find Object {id}"),
            IndexError::SpaceOutOfRange {
                space_id,
                index_size,
            } => write!(
                f,
                "Database index {space_id}.? does not exist, index size is {index_size}"
            ),
            IndexError::TypeOutOfRange {
                space_id,
                type_id,
                space_size,
            } => write!(
                f,
                "Database index {space_id}.{type_id} does not exist, space size is {space_size}"
            ),
            IndexError::NotInitialized { space_id, type_id } => write!(
                f,
                "Database index {space_id}.{type_id} has not been initialized"
            ),
            IndexError::AlreadyExists { space_id, type_id } => {
                write!(f, "Index {space_id}.{type_id} already exists")
            }
            IndexError::SpaceOverflow {
                space_id,
                index_size,
            } => write!(f, "Space ID {space_id} overflow (index size {index_size})"),
            IndexError::TypeOverflow {
                space_id,
                type_id,
                space_size,
            } => write!(
                f,
                "Type ID {type_id} overflow (space {space_id} size {space_size})"
            ),
            IndexError::InvalidIndexType => f.write_str("invalid index type"),
            IndexError::InsertUniqueness => {
                f.write_str("Could not insert object, most likely a uniqueness constraint was violated")
            }
            IndexError::CreateUniqueness => {
                f.write_str("Could not create object! Most likely a uniqueness constraint is violated.")
            }
            IndexError::ModifyUniqueness => {
                f.write_str("Could not modify object, most likely an index constraint was violated")
            }
            IndexError::DuplicateKey => f.write_str("duplicate key"),
            IndexError::DuplicateObject(id) => write!(f, "object {id} is already indexed"),
            IndexError::DuplicateEntry => f.write_str("the index already has this entry"),
            IndexError::KeyMismatch => f.write_str("index key does not belong to the object"),
            IndexError::WrongObjectType => f.write_str("wrong object type"),
            IndexError::IdChanged { expected, found } => {
                write!(f, "Modification of ID is not supported! ({expected} -> {found})")
            }
            IndexError::InvalidChunkBits(bits) => {
                write!(f, "invalid chunkbits {bits}: more than 2^63 elements")
            }
            IndexError::SmallChunkBits(bits) => write!(
                f,
                "Small chunkbits is inefficient ({bits} bits gives at most {} slots)",
                1u64.checked_shl(u32::from(*bits)).unwrap_or(u64::MAX)
            ),
            IndexError::DirectIndexOverwrite(id) => write!(f, "Overwriting insert at {id}!"),
            IndexError::DirectIndexOutOfOrder { id, next } => {
                write!(f, "Out-of-order insert: {id} > {next}!")
            }
            IndexError::DirectIndexOutOfRange { id, next } => {
                write!(f, "Removing out-of-range object: {id} > {next}!")
            }
            IndexError::DirectIndexNotPresent(id) => {
                write!(f, "Removing non-existent object {id}!")
            }
            IndexError::DirectIndexWrongType { expected, found } => write!(
                f,
                "object id space/type mismatch: expected {expected:#06x}, found {found:#06x}"
            ),
            IndexError::DirectIndexModificationMismatch { expected, found } => write!(
                f,
                "Modification of ID is not supported! (modifying {expected}, got {found})"
            ),
            IndexError::IncompatibleVersion => f.write_str(
                "Incompatible Version, the serialization of objects in this index has changed",
            ),
            IndexError::UndoDisabled => f.write_str("the undo database is disabled"),
            IndexError::NoActiveUndoSession => f.write_str("no active undo session"),
            IndexError::ActiveUndoSession => f.write_str("an undo session is still active"),
            IndexError::EmptyUndoStack => f.write_str("the undo stack is empty"),
            IndexError::Callback(message) => f.write_str(message),
            IndexError::Pack(error) => write!(f, "{error}"),
            IndexError::Variant(error) => write!(f, "{error}"),
            IndexError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IndexError::Pack(error) => Some(error),
            IndexError::Variant(error) => Some(error),
            IndexError::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PackError> for IndexError {
    fn from(error: PackError) -> Self {
        IndexError::Pack(error)
    }
}

impl From<VariantError> for IndexError {
    fn from(error: VariantError) -> Self {
        IndexError::Variant(error)
    }
}

impl From<io::Error> for IndexError {
    fn from(error: io::Error) -> Self {
        IndexError::Io(error)
    }
}

/// `index_observer`: callbacks when objects change.
pub trait IndexObserver: Any {
    /// Called just after the object is added.
    fn on_add(&mut self, _obj: &dyn Object) {}

    /// Called just before the object is removed.
    fn on_remove(&mut self, _obj: &dyn Object) {}

    /// Called just after the object is modified, with the new value.
    fn on_modify(&mut self, _obj: &dyn Object) {}
}

/// `secondary_index`: a structure kept in sync with an index.
///
/// The C++ methods are `void` and assert on failure; here they return
/// [`IndexError`] so the database can propagate the failure.
pub trait SecondaryIndex: Any {
    /// Called after the object is inserted.
    fn object_inserted(&mut self, _obj: &dyn Object) -> Result<(), IndexError> {
        Ok(())
    }

    /// Called before the object is removed.
    fn object_removed(&mut self, _obj: &dyn Object) -> Result<(), IndexError> {
        Ok(())
    }

    /// Called before the object is modified.
    fn about_to_modify(&mut self, _before: &dyn Object) -> Result<(), IndexError> {
        Ok(())
    }

    /// Called after the object is modified.
    fn object_modified(&mut self, _after: &dyn Object) -> Result<(), IndexError> {
        Ok(())
    }
}

/// Static space/type ids of an index type.
///
/// This is the Rust port of reading `IndexType::object_type::space_id` from a
/// type rather than a value. It is separate from [`Index`] because associated
/// constants would make the trait unusable as a trait object.
pub trait IndexTypeInfo {
    /// The object space id.
    fn space_id() -> u8;

    /// The object type id.
    fn type_id() -> u8;
}

/// The type-erased interface of one object table, the port of `index` plus
/// the `primary_index` methods that C++ exposes through it.
pub trait Index {
    /// `object_space_id`.
    fn object_space_id(&self) -> u8;

    /// `object_type_id`.
    fn object_type_id(&self) -> u8;

    /// The next id this index will hand out.
    fn get_next_id(&self) -> ObjectIdType;

    /// `++_next_id.number`.
    fn use_next_id(&mut self);

    /// Replace the next id (used by undo).
    fn set_next_id(&mut self, id: ObjectIdType);

    /// Insert a serialized object; returns its id.
    fn load(&mut self, data: &[u8]) -> Result<ObjectIdType, IndexError>;

    /// Insert a polymorphic object.
    fn insert(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError>;

    /// Build a default object with the next id, fill it with `constructor`,
    /// and insert it. The id is consumed only when the insert succeeds.
    fn create(&mut self, constructor: &mut dyn FnMut(&mut dyn Object))
    -> Result<ObjectIdType, IndexError>;

    /// Open this index from a file, reporting every loaded object.
    fn open(
        &mut self,
        path: &Path,
        on_load: &mut dyn FnMut(&dyn Object) -> Result<(), IndexError>,
    ) -> Result<(), IndexError>;

    /// Save this index to a file.
    fn save(&self, path: &Path) -> Result<(), IndexError>;

    /// Find an object by id.
    fn find(&self, id: ObjectIdType) -> Option<&dyn Object>;

    /// Find an object by id, with the C++ assertion when it is missing.
    fn get(&self, id: ObjectIdType) -> Result<&dyn Object, IndexError> {
        self.find(id).ok_or(IndexError::NotFound(id))
    }

    /// Modify the object with `id` in place through the index.
    fn modify(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError>;

    /// Remove the object with `id`.
    fn remove(&mut self, id: ObjectIdType) -> Result<(), IndexError>;

    /// Visit every object in primary-index order.
    fn inspect_all_objects(&self, inspector: &mut dyn FnMut(&dyn Object));

    /// Replace an object's payload from a variant, keeping its id.
    fn object_from_variant(
        &mut self,
        var: &fc_base::variant::Variant,
        obj: &mut dyn Object,
        max_depth: u32,
    ) -> Result<(), IndexError>;

    /// Reset an object's payload to its default, keeping its id.
    fn object_default(&mut self, obj: &mut dyn Object) -> Result<(), IndexError>;

    /// Downcast support for `get_index_type`.
    fn as_any(&self) -> &dyn Any;

    /// Downcast support for `get_index_type`.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// `direct_index<Object, chunkbits>`: a secondary index that maps an object
/// instance number to its id in a chunked array.
///
/// It is meant for fully (or almost fully) populated indexes. The C++ warns
/// that if one of the notification methods throws, later behaviour is
/// undefined; here they return [`IndexError`] and the caller decides.
///
/// `chunkbits` is a runtime parameter instead of a template argument, since
/// the assertions (`chunkbits < 64`, `2^chunkbits > MAX_HOLE`) are the same.
pub struct DirectIndex<T: ObjectType> {
    chunkbits: u8,
    mask: u64,
    next: u64,
    content: Vec<Vec<Option<ObjectIdType>>>,
    ids_being_modified: Vec<ObjectIdType>,
    _object: PhantomData<fn() -> T>,
}

/// `direct_index::MAX_HOLE`: how far past `next` an insert may jump.
pub const MAX_HOLE: usize = 100;

impl<T: ObjectType + 'static + ::std::any::Any> DirectIndex<T> {
    /// The `direct_index` constructor.
    pub fn new(chunkbits: u8) -> Result<Self, IndexError> {
        if chunkbits >= 64 {
            return Err(IndexError::InvalidChunkBits(chunkbits));
        }
        if (1u64 << chunkbits) <= MAX_HOLE as u64 {
            return Err(IndexError::SmallChunkBits(chunkbits));
        }
        Ok(Self {
            chunkbits,
            mask: (1u64 << chunkbits) - 1,
            next: 0,
            content: Vec::new(),
            ids_being_modified: Vec::new(),
            _object: PhantomData,
        })
    }

    /// How many instances have been seen (the C++ `next`).
    pub fn next(&self) -> u64 {
        self.next
    }

    /// How many chunk rows are allocated.
    pub fn chunks(&self) -> usize {
        self.content.len()
    }

    fn ensure_chunk(&mut self, chunk: u64) {
        let chunk = chunk as usize;
        while self.content.len() <= chunk {
            self.content.push(Vec::new());
        }
        let width = 1usize << self.chunkbits;
        if self.content[chunk].is_empty() {
            self.content[chunk].resize(width, None);
        }
    }

    fn slot(&self, instance: u64) -> Option<ObjectIdType> {
        let chunk = (instance >> self.chunkbits) as usize;
        let offset = (instance & self.mask) as usize;
        self.content
            .get(chunk)
            .and_then(|row| row.get(offset))
            .copied()
            .flatten()
    }

    fn set_slot(&mut self, instance: u64, value: Option<ObjectIdType>) {
        self.ensure_chunk(instance >> self.chunkbits);
        let chunk = (instance >> self.chunkbits) as usize;
        let offset = (instance & self.mask) as usize;
        self.content[chunk][offset] = value;
    }

    fn check_space_type(id: ObjectIdType) -> Result<(), IndexError> {
        if id.space() != T::object_space_id() || id.type_() != T::object_type_id() {
            return Err(IndexError::DirectIndexWrongType {
                expected: ((T::object_space_id() as u16) << 8) | T::object_type_id() as u16,
                found: id.space_type(),
            });
        }
        Ok(())
    }

    /// `direct_index::find(const object_id_type&)`, with the space/type
    /// assertions.
    pub fn find(&self, id: ObjectIdType) -> Result<Option<ObjectIdType>, IndexError> {
        Self::check_space_type(id)?;
        if id.instance() >= self.next {
            return Ok(None);
        }
        Ok(self.slot(id.instance()))
    }

    /// `direct_index::get(const object_id_type&)`.
    pub fn get(&self, id: ObjectIdType) -> Result<ObjectIdType, IndexError> {
        self.find(id)?.ok_or(IndexError::NotFound(id))
    }

    /// The typed `find`, where C++ has a `static_assert`. The check is at
    /// run time here, since the port cannot compare associated constants of
    /// an unconstrained marker type at compile time.
    pub fn find_typed<K: ObjectIdKind>(
        &self,
        id: TypedObjectId<K>,
    ) -> Result<Option<ObjectIdType>, IndexError> {
        if K::SPACE != T::object_space_id() || K::TYPE != T::object_type_id() {
            return Err(IndexError::DirectIndexWrongType {
                expected: ((T::object_space_id() as u16) << 8) | T::object_type_id() as u16,
                found: K::space_type(),
            });
        }
        self.find(id.to_object_id())
    }

    /// The typed `get`.
    pub fn get_typed<K: ObjectIdKind>(
        &self,
        id: TypedObjectId<K>,
    ) -> Result<ObjectIdType, IndexError> {
        let object_id = id.to_object_id();
        self.find_typed(id)?.ok_or(IndexError::NotFound(object_id))
    }

    /// The C++ `object_inserted`.
    pub fn insert_object(&mut self, obj: &dyn Object) -> Result<(), IndexError> {
        let id = obj.id();
        let instance = id.instance();
        if instance == self.next {
            if self.next & self.mask == 0 {
                self.ensure_chunk(self.next >> self.chunkbits);
            }
            self.next += 1;
        } else if instance < self.next {
            if self.slot(instance).is_some() {
                return Err(IndexError::DirectIndexOverwrite(id));
            }
        } else {
            if instance > self.next.saturating_add(MAX_HOLE as u64) {
                return Err(IndexError::DirectIndexOutOfOrder {
                    id,
                    next: self.next,
                });
            }
            if self.next & self.mask == 0
                || (self.next & !self.mask) != (instance & !self.mask)
            {
                self.ensure_chunk(instance >> self.chunkbits);
            }
            while self.next <= instance {
                self.set_slot(self.next, None);
                self.next += 1;
            }
        }
        // The C++ checks the dynamic type last, after the bounds logic.
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        self.set_slot(instance, Some(id));
        Ok(())
    }

    /// The C++ `object_removed`.
    pub fn remove_object(&mut self, obj: &dyn Object) -> Result<(), IndexError> {
        if !obj.as_any().is::<T>() {
            return Err(IndexError::WrongObjectType);
        }
        let id = obj.id();
        let instance = id.instance();
        if instance >= self.next {
            return Err(IndexError::DirectIndexOutOfRange {
                id,
                next: self.next,
            });
        }
        if self.slot(instance).is_none() {
            return Err(IndexError::DirectIndexNotPresent(id));
        }
        self.set_slot(instance, None);
        Ok(())
    }
}

impl<T: ObjectType + 'static + ::std::any::Any> SecondaryIndex for DirectIndex<T> {
    fn object_inserted(&mut self, obj: &dyn Object) -> Result<(), IndexError> {
        self.insert_object(obj)
    }

    fn object_removed(&mut self, obj: &dyn Object) -> Result<(), IndexError> {
        self.remove_object(obj)
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        self.ids_being_modified.push(before.id());
        Ok(())
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        let expected = self
            .ids_being_modified
            .pop()
            .expect("object_modified without about_to_modify");
        if expected != after.id() {
            return Err(IndexError::DirectIndexModificationMismatch {
                expected,
                found: after.id(),
            });
        }
        Ok(())
    }
}

/// The port of `primary_index<DerivedIndex, DirectBits>` together with
/// `base_primary_index`.
///
/// It owns one [`Index`] and the observers and secondary indices that C++
/// keeps in `base_primary_index`. The undo hooks that C++ reaches through
/// `object_database&` take an [`UndoDatabase`] argument.
pub struct PrimaryIndex {
    index: Box<dyn Index>,
    observers: Vec<Box<dyn IndexObserver>>,
    secondaries: Vec<Box<dyn SecondaryIndex>>,
}

impl PrimaryIndex {
    /// Wrap a concrete index.
    pub fn new<I: Index + 'static + ::std::any::Any>(index: I) -> Self {
        Self {
            index: Box::new(index),
            observers: Vec::new(),
            secondaries: Vec::new(),
        }
    }

    /// The wrapped index.
    pub fn index(&self) -> &dyn Index {
        &*self.index
    }

    /// The wrapped index, mutably.
    pub fn index_mut(&mut self) -> &mut dyn Index {
        &mut *self.index
    }

    /// The wrapped index as its concrete type.
    pub fn index_typed<I: Index + 'static + ::std::any::Any>(&self) -> Result<&I, IndexError> {
        self.index
            .as_any()
            .downcast_ref::<I>()
            .ok_or(IndexError::InvalidIndexType)
    }

    /// The wrapped index as its concrete type, mutably.
    pub fn index_typed_mut<I: Index + 'static + ::std::any::Any>(&mut self) -> Result<&mut I, IndexError> {
        self.index
            .as_any_mut()
            .downcast_mut::<I>()
            .ok_or(IndexError::InvalidIndexType)
    }

    /// Register an observer (`add_observer`).
    pub fn add_observer(&mut self, observer: Box<dyn IndexObserver>) {
        self.observers.push(observer);
    }

    /// Register a secondary index (`add_secondary_index`).
    pub fn add_secondary_index<S: SecondaryIndex + 'static>(&mut self, secondary: S) -> &mut S {
        self.secondaries.push(Box::new(secondary));
        let last = self.secondaries.len() - 1;
        self.secondaries[last]
            .as_mut()
            .downcast_mut::<S>()
            .expect("just inserted")
    }

    /// Find a secondary index by type (`get_secondary_index`).
    pub fn get_secondary_index<S: SecondaryIndex>(&self) -> Result<&S, IndexError> {
        self.secondaries
            .iter()
            .find_map(|item| (item.as_ref() as &dyn Any).downcast_ref::<S>())
            .ok_or(IndexError::InvalidIndexType)
    }

    /// Find a secondary index by type, mutably.
    pub fn get_secondary_index_mut<S: SecondaryIndex>(&mut self) -> Result<&mut S, IndexError> {
        self.secondaries
            .iter_mut()
            .find_map(|item| (item.as_mut() as &mut dyn Any).downcast_mut::<S>())
            .ok_or(IndexError::InvalidIndexType)
    }

    fn notify_inserted(&mut self, id: ObjectIdType, undo: Option<&mut UndoDatabase>) -> Result<(), IndexError> {
        let Self {
            index,
            observers,
            secondaries,
        } = self;
        let obj = index.get(id)?;
        for secondary in secondaries.iter_mut() {
            secondary.object_inserted(obj)?;
        }
        if let Some(undo) = undo {
            undo.on_create(obj);
        }
        for observer in observers.iter_mut() {
            observer.on_add(obj);
        }
        Ok(())
    }

    /// `primary_index::insert`: insert, then secondaries, undo state and
    /// observers.
    pub fn insert(
        &mut self,
        obj: Box<dyn Object>,
        undo: &mut UndoDatabase,
    ) -> Result<ObjectIdType, IndexError> {
        let id = self.index.insert(obj)?;
        self.notify_inserted(id, Some(undo))?;
        Ok(id)
    }

    /// `primary_index::create`.
    pub fn create(
        &mut self,
        constructor: &mut dyn FnMut(&mut dyn Object),
        undo: &mut UndoDatabase,
    ) -> Result<ObjectIdType, IndexError> {
        let id = self.index.create(constructor)?;
        self.notify_inserted(id, Some(undo))?;
        Ok(id)
    }

    /// `primary_index::load`: insert without undo or observers, but notify
    /// secondary indices.
    pub fn load(&mut self, data: &[u8]) -> Result<ObjectIdType, IndexError> {
        let id = self.index.load(data)?;
        let Self {
            index,
            secondaries,
            ..
        } = self;
        let obj = index.get(id)?;
        for secondary in secondaries.iter_mut() {
            secondary.object_inserted(obj)?;
        }
        Ok(id)
    }

    /// `primary_index::open`.
    pub fn open(&mut self, path: &Path) -> Result<(), IndexError> {
        let Self {
            index,
            secondaries,
            ..
        } = self;
        index.open(
            path,
            &mut |obj| {
                for secondary in secondaries.iter_mut() {
                    secondary.object_inserted(obj)?;
                }
                Ok(())
            },
        )
    }

    /// `primary_index::save`.
    pub fn save(&self, path: &Path) -> Result<(), IndexError> {
        self.index.save(path)
    }

    /// `primary_index::modify`.
    pub fn modify(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
        undo: &mut UndoDatabase,
    ) -> Result<(), IndexError> {
        {
            let before = self.index.get(id)?;
            undo.on_modify(before);
        }
        let Self {
            index,
            observers,
            secondaries,
        } = self;
        {
            let before = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.about_to_modify(before)?;
            }
        }
        index.modify(id, modify)?;
        {
            let after = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.object_modified(after)?;
            }
            for observer in observers.iter_mut() {
                observer.on_modify(after);
            }
        }
        Ok(())
    }

    /// `primary_index::remove`.
    pub fn remove(&mut self, id: ObjectIdType, undo: &mut UndoDatabase) -> Result<(), IndexError> {
        {
            let Self {
                index,
                observers,
                secondaries,
            } = self;
            let obj = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.object_removed(obj)?;
            }
            undo.on_remove(obj);
            for observer in observers.iter_mut() {
                observer.on_remove(obj);
            }
        }
        self.index.remove(id)
    }

    /// Insert without undo tracking or observer callbacks, but with
    /// secondary notifications. Used while applying an undo state (where the
    /// C++ database is disabled).
    pub fn insert_without_undo(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
        let id = self.index.insert(obj)?;
        self.notify_inserted(id, None)?;
        Ok(id)
    }

    /// Modify without undo tracking, but with secondary and observer
    /// notifications. Used while applying an undo state.
    pub fn modify_without_undo(
        &mut self,
        id: ObjectIdType,
        modify: &mut dyn FnMut(&mut dyn Object),
    ) -> Result<(), IndexError> {
        let Self {
            index,
            observers,
            secondaries,
        } = self;
        {
            let before = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.about_to_modify(before)?;
            }
        }
        index.modify(id, modify)?;
        {
            let after = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.object_modified(after)?;
            }
            for observer in observers.iter_mut() {
                observer.on_modify(after);
            }
        }
        Ok(())
    }

    /// Remove without undo tracking, but with secondary and observer
    /// notifications. Used while applying an undo state.
    pub fn remove_without_undo(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
        {
            let Self {
                index,
                observers,
                secondaries,
            } = self;
            let obj = index.get(id)?;
            for secondary in secondaries.iter_mut() {
                secondary.object_removed(obj)?;
            }
            for observer in observers.iter_mut() {
                observer.on_remove(obj);
            }
        }
        self.index.remove(id)
    }
}

/// Downcasting for `dyn SecondaryIndex`, through its `Any` supertrait.
impl dyn SecondaryIndex {
    /// Downcast a secondary index reference.
    pub fn downcast_ref<S: SecondaryIndex>(&self) -> Option<&S> {
        (self as &dyn Any).downcast_ref::<S>()
    }

    /// Downcast a secondary index reference, mutably.
    pub fn downcast_mut<S: SecondaryIndex>(&mut self) -> Option<&mut S> {
        (self as &mut dyn Any).downcast_mut::<S>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::test_support::TestObject;

    fn object(instance: u64) -> TestObject {
        let mut obj = TestObject::default();
        obj.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        obj
    }

    #[test]
    fn chunkbits_must_be_large_enough() {
        // database_tests.cpp: primary_index<account_index, 6> must assert.
        assert!(matches!(
            DirectIndex::<TestObject>::new(6),
            Err(IndexError::SmallChunkBits(6))
        ));
        assert!(DirectIndex::<TestObject>::new(7).is_ok());
        assert!(matches!(
            DirectIndex::<TestObject>::new(64),
            Err(IndexError::InvalidChunkBits(64))
        ));
    }

    #[test]
    fn direct_index_accepts_holes_and_rejects_far_inserts() {
        let mut direct = DirectIndex::<TestObject>::new(8).unwrap();
        assert!(direct.find(ObjectIdType::new(1, 2, 1).unwrap()).unwrap().is_none());

        // First insert at 1: a hole of one is allowed.
        direct.insert_object(&object(1)).unwrap();
        assert_eq!(direct.next(), 2);
        assert!(direct.find(ObjectIdType::new(1, 2, 0).unwrap()).unwrap().is_none());
        assert!(direct.find(ObjectIdType::new(1, 2, 1).unwrap()).unwrap().is_some());

        // 102 is the highest allowed with next = 2 (MAX_HOLE = 100).
        direct.insert_object(&object(102)).unwrap();
        assert_eq!(direct.next(), 103);

        // Filling a hole is allowed.
        direct.insert_object(&object(0)).unwrap();
        direct.insert_object(&object(50)).unwrap();
        assert!(direct.get(ObjectIdType::new(1, 2, 50).unwrap()).is_ok());

        // 204 is out of range: 204 > 103 + 100.
        assert!(matches!(
            direct.insert_object(&object(204)),
            Err(IndexError::DirectIndexOutOfOrder { .. })
        ));

        // Re-inserting into an occupied slot is rejected.
        assert!(matches!(
            direct.insert_object(&object(50)),
            Err(IndexError::DirectIndexOverwrite(_))
        ));
    }

    #[test]
    fn direct_index_rejects_wrong_space_and_type() {
        let direct = DirectIndex::<TestObject>::new(8).unwrap();
        let wrong = ObjectIdType::new(3, 2, 1).unwrap();
        assert!(matches!(
            direct.find(wrong),
            Err(IndexError::DirectIndexWrongType { .. })
        ));
        assert!(matches!(
            direct.get(wrong),
            Err(IndexError::DirectIndexWrongType { .. })
        ));
    }

    #[test]
    fn direct_index_remove_checks_range_and_presence() {
        let mut direct = DirectIndex::<TestObject>::new(8).unwrap();
        direct.insert_object(&object(0)).unwrap();
        assert_eq!(direct.next(), 1);

        assert!(matches!(
            direct.remove_object(&object(5)),
            Err(IndexError::DirectIndexOutOfRange { .. })
        ));
        assert!(matches!(
            direct.remove_object(&object(0)),
            Ok(())
        ));
        assert!(matches!(
            direct.remove_object(&object(0)),
            Err(IndexError::DirectIndexNotPresent(_))
        ));
    }

    #[test]
    fn direct_index_tracks_nested_modifications() {
        let mut direct = DirectIndex::<TestObject>::new(8).unwrap();
        direct.insert_object(&object(0)).unwrap();
        direct.insert_object(&object(1)).unwrap();

        direct.about_to_modify(&object(0)).unwrap();
        direct.about_to_modify(&object(1)).unwrap();
        direct.object_modified(&object(1)).unwrap();
        direct.object_modified(&object(0)).unwrap();

        direct.about_to_modify(&object(0)).unwrap();
        assert!(matches!(
            direct.object_modified(&object(1)),
            Err(IndexError::DirectIndexModificationMismatch { .. })
        ));
    }

    #[test]
    fn primary_index_notifies_observers_and_secondaries() {
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Default)]
        struct Recorder {
            events: Rc<RefCell<Vec<String>>>,
        }

        impl IndexObserver for Recorder {
            fn on_add(&mut self, obj: &dyn Object) {
                self.events.borrow_mut().push(format!("add {}", obj.id()));
            }
            fn on_remove(&mut self, obj: &dyn Object) {
                self.events.borrow_mut().push(format!("remove {}", obj.id()));
            }
            fn on_modify(&mut self, obj: &dyn Object) {
                self.events.borrow_mut().push(format!("modify {}", obj.id()));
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
            fn about_to_modify(&mut self, _before: &dyn Object) -> Result<(), IndexError> {
                Ok(())
            }
            fn object_modified(&mut self, _after: &dyn Object) -> Result<(), IndexError> {
                self.modified += 1;
                Ok(())
            }
        }

        // A small stand-in index: one object at a time.
        #[derive(Default)]
        struct OneIndex {
            object: Option<TestObject>,
            next_id: u64,
        }

        impl Index for OneIndex {
            fn object_space_id(&self) -> u8 {
                1
            }
            fn object_type_id(&self) -> u8 {
                2
            }
            fn get_next_id(&self) -> ObjectIdType {
                ObjectIdType::new(1, 2, self.next_id).unwrap()
            }
            fn use_next_id(&mut self) {
                self.next_id += 1;
            }
            fn set_next_id(&mut self, id: ObjectIdType) {
                self.next_id = id.instance();
            }
            fn load(&mut self, _data: &[u8]) -> Result<ObjectIdType, IndexError> {
                Ok(ObjectIdType::default())
            }
            fn insert(&mut self, obj: Box<dyn Object>) -> Result<ObjectIdType, IndexError> {
                let id = obj.id();
                let obj = obj
                    .into_any()
                    .downcast::<TestObject>()
                    .map_err(|_| IndexError::WrongObjectType)?;
                self.object = Some(*obj);
                Ok(id)
            }
            fn create(
                &mut self,
                constructor: &mut dyn FnMut(&mut dyn Object),
            ) -> Result<ObjectIdType, IndexError> {
                let mut obj = TestObject::default();
                obj.base.id = self.get_next_id();
                constructor(&mut obj);
                let id = obj.base.id;
                self.object = Some(obj);
                self.use_next_id();
                Ok(id)
            }
            fn open(
                &mut self,
                _path: &Path,
                _on_load: &mut dyn FnMut(&dyn Object) -> Result<(), IndexError>,
            ) -> Result<(), IndexError> {
                Ok(())
            }
            fn save(&self, _path: &Path) -> Result<(), IndexError> {
                Ok(())
            }
            fn find(&self, id: ObjectIdType) -> Option<&dyn Object> {
                self.object
                    .as_ref()
                    .filter(|obj| obj.base.id == id)
                    .map(|obj| obj as &dyn Object)
            }
            fn modify(
                &mut self,
                id: ObjectIdType,
                modify: &mut dyn FnMut(&mut dyn Object),
            ) -> Result<(), IndexError> {
                let object = self.object.as_mut().ok_or(IndexError::NotFound(id))?;
                modify(object);
                Ok(())
            }
            fn remove(&mut self, id: ObjectIdType) -> Result<(), IndexError> {
                if self.object.as_ref().map(|obj| obj.base.id) == Some(id) {
                    self.object = None;
                    Ok(())
                } else {
                    Err(IndexError::NotFound(id))
                }
            }
            fn inspect_all_objects(&self, inspector: &mut dyn FnMut(&dyn Object)) {
                if let Some(object) = &self.object {
                    inspector(object);
                }
            }
            fn object_from_variant(
                &mut self,
                _var: &fc_base::variant::Variant,
                _obj: &mut dyn Object,
                _max_depth: u32,
            ) -> Result<(), IndexError> {
                Ok(())
            }
            fn object_default(&mut self, obj: &mut dyn Object) -> Result<(), IndexError> {
                let id = obj.id();
                obj.reset_default();
                obj.set_id(id);
                Ok(())
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }

        let events = Rc::new(RefCell::new(Vec::new()));
        let mut primary = PrimaryIndex::new(OneIndex::default());
        primary.add_observer(Box::new(Recorder {
            events: Rc::clone(&events),
        }));
        primary.add_secondary_index(Counter::default());

        let mut undo = UndoDatabase::new();
        undo.enable();

        let id = primary
            .insert(Box::new(object(0)), &mut undo)
            .unwrap();
        primary
            .modify(id, &mut |obj| {
                obj.as_any_mut()
                    .downcast_mut::<TestObject>()
                    .unwrap()
                    .value = 5;
            }, &mut undo)
            .unwrap();
        primary.remove(id, &mut undo).unwrap();

        assert_eq!(
            *events.borrow(),
            vec![
                "add 1.2.0".to_string(),
                "modify 1.2.0".to_string(),
                "remove 1.2.0".to_string()
            ]
        );
        let counter = primary.get_secondary_index::<Counter>().unwrap();
        assert_eq!(counter.inserted, 1);
        assert_eq!(counter.modified, 1);
        assert_eq!(counter.removed, 1);
    }
}
