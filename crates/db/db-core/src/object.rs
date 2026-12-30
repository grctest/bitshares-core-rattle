//! Object identity, the base of every database object.
//!
//! Port of `libraries/db/include/graphene/db/object.hpp`.
//!
//! The C++ hierarchy is `object` -> `base_abstract_object<Derived>` ->
//! `abstract_object<Derived, Space, Type>` (and `annotated_object<Derived>`
//! beside it). Rust has no inheritance, so:
//!
//! - [`Object`] is the polymorphic base: it keeps the object id and provides
//!   the virtual operations (`clone_object`, `move_from`, `pack`,
//!   `from_variant`, `as_any`), exactly the set that C++ routes through the
//!   `object` vtable.
//! - [`ObjectBase`] is the `object` state (`object_id_type id`).
//! - [`AbstractObject`] is `abstract_object`: it adds the typed id kind, and
//!   [`ObjectType`] carries the static space/type ids that C++ reads from
//!   `object_type::space_id`. (`ObjectType` is separate because associated
//!   constants make a trait unusable as `dyn Object`.)
//! - [`AnnotatedObject`] with [`HasAnnotations`] is `annotated_object`.
//! - [`impl_object!`] writes the boilerplate that
//!   `base_abstract_object<Derived>` would inherit.
//!
//! Deliberate differences:
//!
//! - `object::id` is reached through [`Object::id`]/[`Object::set_id`] instead
//!   of being a public field on the base; a concrete object still stores an
//!   [`ObjectBase`].
//! - `fc::variant` conversion goes through [`ToVariant`] and the object-level
//!   [`Object::from_variant`], which restores nothing by itself: the database
//!   layer saves and restores the id, as `primary_index` does in C++.
//! - `MAX_NESTING` is [`MAX_NESTING`], a `u32` because `fc::variant` depth is.

use std::any::Any;
use std::collections::BTreeMap;

// Public so that the `impl_object!` expansion works from other crates.
pub use fc_base::variant::{
    from_variant, to_variant, FromVariant, ToVariant, Variant, VariantError,
};
pub use fc_io::raw::{pack, unpack};
pub use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};
pub use protocol::types::object_id::{
    ObjectIdError, ObjectIdKind, ObjectIdType, TypedObjectId,
};

/// The short name of [`ObjectIdType`].
pub type ObjectId = ObjectIdType;
/// The short name of [`TypedObjectId`].
pub type TypedId<K> = TypedObjectId<K>;

/// `MAX_NESTING` from `object.hpp`: the variant recursion limit.
pub const MAX_NESTING: u32 = 200;

/// `annotation_map`: `fc::flat_map<uint8_t, object_id_type>`.
///
/// `fc::flat_map` is a sorted vector, so a [`BTreeMap`] has the same lookup,
/// overwrite and iteration-in-key-order semantics.
pub type AnnotationMap = BTreeMap<u8, ObjectIdType>;

/// The polymorphic base of all database objects, the port of `object`.
///
/// Implementations are usually written with [`impl_object!`].
pub trait Object: Any + ToVariant {
    /// The object's id (`object::id`).
    fn id(&self) -> ObjectIdType;

    /// Assign the id. Used by the database when an object is created, loaded
    /// or restored.
    fn set_id(&mut self, id: ObjectIdType);

    /// `object::clone()`: a new owned copy with the same dynamic type.
    fn clone_object(&self) -> Box<dyn Object>;

    /// `object::move_from()`: move the value of `other`, which must have the
    /// same dynamic type, into `self`.
    fn move_from(&mut self, other: &mut dyn Object);

    /// Downcast support, replacing `dynamic_cast`.
    fn as_any(&self) -> &dyn Any;

    /// Downcast support for mutable access.
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Consume a boxed object as `Any`, so it can be downcast by value.
    fn into_any(self: Box<Self>) -> Box<dyn Any>;

    /// `object::pack()`: the object in the `fc::raw` wire format.
    fn pack(&self) -> Result<Vec<u8>, PackError>;

    /// Fill the object from a variant. The caller keeps the id.
    fn from_variant(&mut self, value: &Variant, max_depth: u32) -> Result<(), VariantError>;

    /// Reset to a default-constructed value (`object_type()` in C++). The
    /// caller keeps the id.
    fn reset_default(&mut self);
}

/// The `object` state: the id and constructors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectBase {
    /// `object::id`.
    pub id: ObjectIdType,
}

impl ObjectBase {
    /// `object(space_id, type_id)`: the id `space.type.0`.
    pub fn new(space_id: u8, type_id: u8) -> Self {
        Self {
            id: ObjectIdType::new(space_id, type_id, 0)
                .expect("space and type ids always fit in an object id"),
        }
    }

    /// Keep an existing id.
    pub fn with_id(id: ObjectIdType) -> Self {
        Self { id }
    }
}

/// Static space and type ids, the `object_type::space_id`/`type_id` of C++.
///
/// This is separate from [`Object`] because associated constants would make
/// the trait unusable as `dyn Object`.
pub trait ObjectType {
    /// `object_type::space_id`.
    fn object_space_id() -> u8;

    /// `object_type::type_id`.
    fn object_type_id() -> u8;
}

/// The port of `abstract_object<Derived, SpaceID, TypeID>`.
///
/// A type declares the id kind, and gets the C++ `get_id()` typed accessor.
pub trait AbstractObject: Object {
    /// The `object_id<Space, Type>` marker, such as `AccountKind`.
    type IdKind: ObjectIdKind;

    /// `object_id<Space,Type>(this->id)`.
    fn get_id(&self) -> TypedObjectId<Self::IdKind> {
        TypedObjectId::from_object_id(self.id())
            .expect("abstract object id has its declared space and type")
    }
}

/// Every [`AbstractObject`] has the static ids of its id kind.
impl<T: AbstractObject> ObjectType for T {
    fn object_space_id() -> u8 {
        T::IdKind::SPACE
    }

    fn object_type_id() -> u8 {
        T::IdKind::TYPE
    }
}

/// The `annotated_object` state: one extra object id per id space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnnotatedObject {
    /// `annotated_object::annotations`.
    pub annotations: AnnotationMap,
}

/// The `annotated_object` interface, for objects that embed
/// [`AnnotatedObject`] (or their own annotation map).
pub trait HasAnnotations {
    /// The annotation map.
    fn annotations(&self) -> &AnnotationMap;

    /// The annotation map, mutably.
    fn annotations_mut(&mut self) -> &mut AnnotationMap;

    /// `get_annotation`: the null id when the space has no annotation.
    fn get_annotation(&self, annotation_id_space: u8) -> ObjectIdType {
        self.annotations()
            .get(&annotation_id_space)
            .copied()
            .unwrap_or_default()
    }

    /// `set_annotation`: overwrite the entry for the id's space.
    fn set_annotation(&mut self, id: ObjectIdType) {
        self.annotations_mut().insert(id.space(), id);
    }
}

impl HasAnnotations for AnnotatedObject {
    fn annotations(&self) -> &AnnotationMap {
        &self.annotations
    }

    fn annotations_mut(&mut self) -> &mut AnnotationMap {
        &mut self.annotations
    }
}

/// The port of `base_abstract_object<Derived>`: write the [`Object`] methods
/// for a concrete object.
///
/// The first form expects the object's [`ObjectBase`] in a field named
/// `base`; the second names the field.
///
/// ```ignore
/// impl_object!(Account);
/// impl_object!(Account, base);
/// ```
///
/// The object must be `Clone + Default + Pack + ToVariant + FromVariant`.
#[macro_export]
macro_rules! impl_object {
    ($ty:ty) => {
        $crate::impl_object!($ty, base);
    };
    ($ty:ty, $field:ident) => {
        impl $crate::object::Object for $ty {
            fn id(&self) -> $crate::object::ObjectIdType {
                self.$field.id
            }

            fn set_id(&mut self, id: $crate::object::ObjectIdType) {
                self.$field.id = id;
            }

            fn clone_object(&self) -> ::std::boxed::Box<dyn $crate::object::Object> {
                ::std::boxed::Box::new(::core::clone::Clone::clone(self))
            }

            fn move_from(&mut self, other: &mut dyn $crate::object::Object) {
                let other = other
                    .as_any_mut()
                    .downcast_mut::<$ty>()
                    .expect("move_from: wrong object type");
                *self = ::core::mem::take(other);
            }

            fn as_any(&self) -> &dyn ::core::any::Any {
                // @proof.assume: `Any`/`TypeId` reflection downcast from a typed
                // `self` — accepted by TL-0010.
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn ::core::any::Any {
                // @proof.assume: `Any`/`TypeId` reflection downcast from a typed
                // `self` — accepted by TL-0010.
                self
            }

            fn into_any(self: ::std::boxed::Box<Self>) -> ::std::boxed::Box<dyn ::core::any::Any> {
                // @proof.assume: `Any`/`TypeId` reflection downcast by value — accepted
                // by TL-0010.
                self
            }

            fn pack(&self) -> ::core::result::Result<::std::vec::Vec<u8>, $crate::object::PackError> {
                $crate::object::pack(self)
            }

            fn from_variant(
                &mut self,
                value: &$crate::object::Variant,
                max_depth: u32,
            ) -> ::core::result::Result<(), $crate::object::VariantError> {
                *self = <$ty as $crate::object::FromVariant>::from_variant(value, max_depth)?;
                ::core::result::Result::Ok(())
            }

            fn reset_default(&mut self) {
                *self = <$ty as ::core::default::Default>::default();
            }
        }
    };
}

/// A concrete object shared by the test modules of this crate.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::io;

    /// The object every test index stores.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct TestObject {
        pub base: ObjectBase,
        pub value: u64,
        pub owner: u64,
        pub tag: u64,
    }

    impl_object!(TestObject);

    impl ObjectType for TestObject {
        fn object_space_id() -> u8 {
            1
        }

        fn object_type_id() -> u8 {
            2
        }
    }

    impl Pack for TestObject {
        fn pack<W: io::Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
            let child = fc_io::raw_fwd::check_depth(depth)?;
            self.base.id.pack(stream, child)?;
            self.value.pack(stream, child)?;
            self.owner.pack(stream, child)?;
            self.tag.pack(stream, child)
        }
    }

    impl Unpack for TestObject {
        fn unpack<R: std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
            let child = fc_io::raw_fwd::check_depth(depth)?;
            Ok(Self {
                base: ObjectBase {
                    id: Unpack::unpack(stream, child)?,
                },
                value: Unpack::unpack(stream, child)?,
                owner: Unpack::unpack(stream, child)?,
                tag: Unpack::unpack(stream, child)?,
            })
        }
    }

    impl ToVariant for TestObject {
        fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
            Ok(Variant::Array(vec![
                Variant::from(self.base.id.to_string()),
                Variant::uint64(self.value),
                Variant::uint64(self.owner),
                Variant::uint64(self.tag),
            ]))
        }
    }

    impl FromVariant for TestObject {
        fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
            let Variant::Array(items) = value else {
                return Err(VariantError::InvalidType(value.get_type()));
            };
            let id = ObjectIdType::parse(&items[0].as_string()?)
                .map_err(|_| VariantError::InvalidType(items[0].get_type()))?;
            Ok(Self {
                base: ObjectBase::with_id(id),
                value: items[1].as_uint64()?,
                owner: items[2].as_uint64()?,
                tag: items[3].as_uint64()?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::TestObject;
    use super::*;

    #[test]
    fn object_base_starts_at_instance_zero() {
        let base = ObjectBase::new(1, 2);
        assert_eq!(base.id.to_string(), "1.2.0");
        assert_eq!(ObjectIdType::default().to_string(), "0.0.0");
    }

    #[test]
    fn id_accessors_and_clone() {
        let mut object = TestObject {
            base: ObjectBase::new(2, 5),
            value: 7,
            ..Default::default()
        };
        object.set_id(ObjectIdType::new(2, 5, 42).unwrap());
        assert_eq!(object.id().to_string(), "2.5.42");

        let clone = object.clone_object();
        assert_eq!(clone.id(), object.id());
        assert_eq!(clone.as_any().downcast_ref::<TestObject>().unwrap().value, 7);
    }

    #[test]
    fn move_from_replaces_the_value() {
        let mut target = TestObject {
            base: ObjectBase::new(1, 2),
            value: 1,
            ..Default::default()
        };
        let mut source = TestObject {
            base: ObjectBase::with_id(ObjectIdType::new(1, 2, 9).unwrap()),
            value: 9,
            ..Default::default()
        };
        target.move_from(&mut source);
        assert_eq!(target.value, 9);
        assert_eq!(target.id().instance(), 9);
        assert_eq!(source.value, 0, "the source is left default-initialized");
    }

    #[test]
    fn into_any_downcasts_by_value() {
        let object: Box<dyn Object> = Box::new(TestObject {
            base: ObjectBase::new(1, 2),
            value: 3,
            ..Default::default()
        });
        let typed = object.into_any().downcast::<TestObject>().unwrap();
        assert_eq!(typed.value, 3);
    }

    #[test]
    fn abstract_object_has_a_typed_id() {
        use protocol::types::ids::AccountId;
        use protocol::types::ids::AccountKind;

        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        struct Account {
            base: ObjectBase,
            name: String,
        }

        impl Pack for Account {
            fn pack<W: std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                let child = fc_io::raw_fwd::check_depth(depth)?;
                self.base.id.pack(stream, child)?;
                self.name.pack(stream, child)
            }
        }

        impl Unpack for Account {
            fn unpack<R: std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> Result<Self, PackError> {
                let child = fc_io::raw_fwd::check_depth(depth)?;
                Ok(Self {
                    base: ObjectBase {
                        id: Unpack::unpack(stream, child)?,
                    },
                    name: Unpack::unpack(stream, child)?,
                })
            }
        }

        impl ToVariant for Account {
            fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
                Ok(Variant::Array(vec![
                    Variant::from(self.base.id.to_string()),
                    Variant::from(self.name.clone()),
                ]))
            }
        }

        impl FromVariant for Account {
            fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
                let Variant::Array(items) = value else {
                    return Err(VariantError::InvalidType(value.get_type()));
                };
                let id = ObjectIdType::parse(&items[0].as_string()?)
                    .map_err(|_| VariantError::InvalidType(items[0].get_type()))?;
                Ok(Self {
                    base: ObjectBase::with_id(id),
                    name: items[1].as_string()?,
                })
            }
        }

        impl_object!(Account);

        impl AbstractObject for Account {
            type IdKind = AccountKind;
        }

        let account = Account {
            base: ObjectBase::with_id(ObjectIdType::new(1, 2, 17).unwrap()),
            name: "alice".to_string(),
        };
        assert_eq!(account.get_id(), AccountId::new(17).unwrap());
        assert_eq!(Account::object_space_id(), 1);
        assert_eq!(Account::object_type_id(), 2);
    }

    #[test]
    fn annotations_are_keyed_by_space() {
        let mut annotated = AnnotatedObject::default();
        assert_eq!(annotated.get_annotation(3), ObjectIdType::default());

        let id = ObjectIdType::new(3, 7, 11).unwrap();
        annotated.set_annotation(id);
        assert_eq!(annotated.get_annotation(3), id);
        assert_eq!(annotated.get_annotation(4), ObjectIdType::default());

        // A second id in the same space overwrites, as flat_map::operator[].
        let other = ObjectIdType::new(3, 7, 12).unwrap();
        annotated.set_annotation(other);
        assert_eq!(annotated.get_annotation(3), other);
        assert_eq!(annotated.annotations.len(), 1);
    }

    #[test]
    fn pack_and_variant_round_trip() {
        let object = TestObject {
            base: ObjectBase::with_id(ObjectIdType::new(1, 2, 5).unwrap()),
            value: 77,
            ..Default::default()
        };
        let bytes = Object::pack(&object).unwrap();
        let back: TestObject = unpack(&bytes).unwrap();
        assert_eq!(back, object);

        let variant = to_variant(&object, MAX_NESTING).unwrap();
        let mut restored = TestObject::default();
        restored.from_variant(&variant, MAX_NESTING).unwrap();
        assert_eq!(restored, object);
    }

    #[test]
    fn reset_default_clears_the_object() {
        let mut object = TestObject {
            base: ObjectBase::with_id(ObjectIdType::new(1, 2, 5).unwrap()),
            value: 3,
            ..Default::default()
        };
        object.reset_default();
        assert_eq!(object, TestObject::default());
    }

    #[test]
    fn object_id_error_is_reexported() {
        let error: ObjectIdError = ObjectIdType::parse("x").unwrap_err();
        assert_eq!(error, ObjectIdError::MissingFirstDot);
    }
}
