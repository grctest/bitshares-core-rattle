//! The names that the object modules and the expansion macros share.
//!
//! `rust_check.py` generates `lib.rs` from `lib.rt` with module declarations
//! only, so a macro cannot refer to a re-export written in `lib.rt` itself.
//! Everything a macro expansion needs is re-exported here instead, and the
//! macros reach it through `$crate::prelude::..`.

pub use db_core::object::{
    AbstractObject, AnnotatedObject, AnnotationMap, FromVariant, HasAnnotations, Object,
    ObjectBase, ObjectId, ObjectIdError, ObjectIdKind, ObjectIdType, ObjectType, Pack, PackError,
    ToVariant, TypedId, TypedObjectId, Unpack, Variant, VariantError,
};
pub use db_core::generic_index::{
    ById, GenericIndex, HashedNonUnique, HashedUnique, IndexKind, IndexSpec, IndexStore,
    MultiIndex, OrderedNonUnique, OrderedUnique,
};
pub use db_core::index::{Index, IndexError, IndexObserver, SecondaryIndex};
pub use db_core::{impl_object, multi_index};

pub use protocol::auth::compat::{FlatMap, FlatSet, PublicKey, SortKey};

pub use fc_base::variant::{check_max_depth, VariantType};
pub use fc_base::variant_object::MutableVariantObject;
pub use fc_io::raw_fwd::check_depth;
