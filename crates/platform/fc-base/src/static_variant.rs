//! Port of `libraries/fc/include/fc/static_variant.hpp` and
//! `libraries/fc/src/static_variant.cpp`.
//!
//! `fc::static_variant<T...>` is a tagged union over a typelist, with a
//! visitor interface, `which()`, `get<T>()`, `is_type<T>()`, equality and
//! `variant` conversion. C++ stores the value in a manually allocated byte
//! buffer (`impl::dynamic_storage`); here it is a `Box<dyn Any>`, so
//! `downcast_ref::<T>()` plays the role of the `reinterpret_cast`.
//!
//! ## The type list
//!
//! Rust has no variadic generics, so the list is a tuple:
//! `StaticVariant<(A, B, C)>` is `static_variant<A, B, C>`. The operations on
//! that list live in [`VariantTypes`] and are implemented for tuples up to
//! eight elements. The C++ `static_variant<typelist::list<Ts...>>` form is
//! just the tuple form here.
//!
//! ## Deliberate differences
//!
//! - The C++ rejects a type outside the list at compile time. Rust cannot
//!   constrain a generic parameter to "one of these tuple elements", so
//!   [`StaticVariant::from_value`] returns
//!   [`StaticVariantError::UnknownType`] at run time.
//! - `get<T>()` still checks the tag first and then the stored value, exactly
//!   like the C++; the second check is a downcast instead of a cast.
//! - `dynamic_storage` is not ported: `Box<dyn Any>` owns and drops the value.
//! - `static_variant` is not `Send`/`Sync`, because `dyn Any` is not. The C++
//!   type has whatever auto traits its members have.
//! - `operator==` is [`PartialEq`]; the `type_lt`/`type_eq` functors are
//!   [`StaticVariant::type_lt`] and [`StaticVariant::type_eq`].
//! - The raw serialization hooks (`fc::raw::pack`/`unpack`) need `fc/io/raw`,
//!   which this crate does not have, so they are deferred. The `variant`
//!   hooks are [`ToVariant`]/[`FromVariant`], and the C++ array shape
//!   `[which, value]` is preserved.

use crate::reflect::TypeInfo;
use crate::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use std::any::{Any, TypeId};
use std::fmt;
use std::marker::PhantomData;

/// The visitor of `static_variant::visit`: one generic method, like the C++
/// templated `operator()`.
pub trait VariantVisitor {
    /// What the visit returns; the C++ `visitor::result_type`.
    type Result;

    /// Called with the stored value at its static type.
    fn visit<T: 'static + ::core::any::Any>(&mut self, value: &T) -> Self::Result;
}

/// The visitor of a mutable visit.
pub trait VariantVisitorMut {
    /// What the visit returns.
    type Result;

    /// Called with the stored value at its static type.
    fn visit_mut<T: 'static + ::core::any::Any>(&mut self, value: &mut T) -> Self::Result;
}

/// The visitor of a consuming visit.
pub trait VariantVisitorOwned {
    /// What the visit returns.
    type Result;

    /// Called with the stored value at its static type.
    fn visit_owned<T: 'static + ::core::any::Any>(&mut self, value: T) -> Self::Result;
}

/// A tuple of types usable as a `static_variant` type list.
pub trait VariantTypes: 'static {
    /// `count()`.
    const COUNT: usize;

    /// The types in tag order.
    fn types() -> Vec<TypeInfo>;

    /// `type_at(tag)`.
    fn type_at(index: usize) -> Option<TypeInfo> {
        Self::types().get(index).copied()
    }

    /// `typelist::index_of`.
    fn index_of<T: 'static + ::core::any::Any>() -> Option<usize> {
        let wanted = TypeId::of::<T>();
        Self::types()
            .iter()
            .position(|info| info.type_id == wanted)
    }

    /// Dispatch a shared value by tag.
    fn visit_ref<Visitor: VariantVisitor>(
        index: usize,
        value: &dyn Any,
        visitor: &mut Visitor,
    ) -> Option<Visitor::Result>;

    /// Dispatch a mutable value by tag.
    fn visit_mut<Visitor: VariantVisitorMut>(
        index: usize,
        value: &mut dyn Any,
        visitor: &mut Visitor,
    ) -> Option<Visitor::Result>;

    /// Dispatch an owned value by tag.
    fn visit_owned<Visitor: VariantVisitorOwned>(
        index: usize,
        value: Box<dyn Any>,
        visitor: &mut Visitor,
    ) -> Option<Visitor::Result>;
}

/// The default constructor of each listed type, for `set_which`.
pub trait VariantDefaults: VariantTypes {
    /// Construct the default value at `index`.
    fn default_at(index: usize) -> Option<Box<dyn Any>>;
}

/// Equality of the listed types, for `operator==`.
pub trait VariantEquality: VariantTypes {
    /// Compare two values at `index`.
    fn eq_at(index: usize, left: &dyn Any, right: &dyn Any) -> Option<bool>;
}

/// Cloning of the listed types, for the C++ copy constructor.
pub trait VariantCloning: VariantTypes {
    /// Clone the value at `index`.
    fn clone_at(index: usize, value: &dyn Any) -> Option<Box<dyn Any>>;
}

/// Variant conversion of the listed types.
pub trait VariantConversions: VariantTypes {
    /// `to_variant` the value at `index`.
    fn to_variant_at(
        index: usize,
        value: &dyn Any,
        max_depth: u32,
    ) -> Result<Variant, VariantError>;

    /// `from_variant` the value at `index`.
    fn from_variant_at(
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<Box<dyn Any>, VariantError>;
}

/// A failed `static_variant` operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StaticVariantError {
    /// `init_from_tag`/`set_which` with a negative tag.
    NegativeTag {
        /// The tag.
        tag: i64,
        /// Whether the message is the `set_which` one.
        setting: bool,
    },
    /// A tag at or past `count()`.
    InvalidTag {
        /// The tag.
        tag: i64,
        /// `count()`.
        count: usize,
        /// Whether the message is the `set_which` one.
        setting: bool,
    },
    /// `get<T>()` on another tag.
    WrongType {
        /// `std::any::type_name::<T>()`.
        expected: &'static str,
        /// The actual tag.
        tag: i64,
    },
    /// A tag whose value could not be dispatched.
    UnsupportedTag {
        /// The tag.
        tag: i64,
        /// `count()`.
        count: usize,
    },
    /// `import_from` where the other variant's type is not in this list.
    ImportUnsupported {
        /// The other type's name.
        type_name: &'static str,
    },
    /// The C++ `static_variant<>` constructor.
    Empty,
}

impl StaticVariantError {
    /// The message the C++ exception carries.
    pub fn message(&self) -> String {
        match self {
            StaticVariantError::NegativeTag { tag, setting } => {
                if *setting {
                    format!("Unable to set a negative tag '{tag}'")
                } else {
                    format!("Unable to init with a negative tag '{tag}'")
                }
            }
            StaticVariantError::InvalidTag {
                tag,
                count,
                setting,
            } => {
                if *setting {
                    format!(
                        "Unable to set tag '{tag}' when the number of supported tags is {count}"
                    )
                } else {
                    format!(
                        "Unable to init with tag '{tag}' when the number of supported tags is {count}"
                    )
                }
            }
            StaticVariantError::WrongType { expected, tag } => {
                format!("static_variant does not contain a value of type {expected} (tag {tag})")
            }
            StaticVariantError::UnsupportedTag { tag, count } => format!(
                "Unsupported type '{tag}', the number of supported types is {count}! "
            ),
            StaticVariantError::ImportUnsupported { type_name } => {
                format!("Cannot import unsupported type {type_name} into static_variant")
            }
            StaticVariantError::Empty => {
                "Cannot create static_variant with no types".to_string()
            }
        }
    }
}

impl fmt::Display for StaticVariantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for StaticVariantError {}

/// `fc::static_variant<Types...>`.
///
/// `L` is the tuple of types, e.g. `(u32, String)`.
pub struct StaticVariant<L: VariantTypes> {
    tag: i64,
    value: Box<dyn Any>,
    marker: PhantomData<fn() -> L>,
}

impl<L: VariantTypes> StaticVariant<L> {
    /// `count()`.
    pub fn count() -> usize {
        L::COUNT
    }

    /// The tag of the stored value, `which()`.
    pub fn which(&self) -> i64 {
        self.tag
    }

    /// The descriptor of the stored value's type.
    pub fn type_info(&self) -> Option<TypeInfo> {
        if self.tag < 0 {
            None
        } else {
            L::type_at(self.tag as usize)
        }
    }

    /// The name of the stored value's type.
    pub fn type_name(&self) -> &'static str {
        self.type_info().map(|info| info.name).unwrap_or("<invalid>")
    }

    /// Construct from a value whose type is in the list.
    ///
    /// The C++ does this at compile time; here an unlisted type is an error.
    pub fn from_value<T: 'static + ::core::any::Any>(value: T) -> Result<Self, StaticVariantError> {
        let tag = L::index_of::<T>().ok_or(StaticVariantError::ImportUnsupported {
            type_name: std::any::type_name::<T>(),
        })?;
        Ok(StaticVariant {
            tag: tag as i64,
            value: Box::new(value),
            marker: PhantomData,
        })
    }

    /// `is_type<T>()`.
    pub fn is_type<T: 'static + ::core::any::Any>(&self) -> bool {
        match L::index_of::<T>() {
            Some(index) => self.tag == index as i64,
            None => false,
        }
    }

    /// `is_type<T>()` under the typelist name.
    pub fn contains<T: 'static + ::core::any::Any>(&self) -> bool {
        self.is_type::<T>()
    }

    /// `get<T>() const`.
    pub fn get<T: 'static + ::core::any::Any>(&self) -> Result<&T, StaticVariantError> {
        if !self.is_type::<T>() {
            return Err(StaticVariantError::WrongType {
                expected: std::any::type_name::<T>(),
                tag: self.tag,
            });
        }
        self.value
            .downcast_ref::<T>()
            .ok_or(StaticVariantError::WrongType {
                expected: std::any::type_name::<T>(),
                tag: self.tag,
            })
    }

    /// `get<T>()`.
    pub fn get_mut<T: 'static + ::core::any::Any>(&mut self) -> Result<&mut T, StaticVariantError> {
        if !self.is_type::<T>() {
            return Err(StaticVariantError::WrongType {
                expected: std::any::type_name::<T>(),
                tag: self.tag,
            });
        }
        let tag = self.tag;
        self.value
            .downcast_mut::<T>()
            .ok_or(StaticVariantError::WrongType {
                expected: std::any::type_name::<T>(),
                tag,
            })
    }

    /// The tag of a type, `tag<T>::value`.
    pub fn tag_of<T: 'static + ::core::any::Any>() -> Option<i64> {
        L::index_of::<T>().map(|index| index as i64)
    }

    /// `visit(visitor&)`.
    pub fn visit<V: VariantVisitor>(&self, visitor: &mut V) -> Result<V::Result, StaticVariantError> {
        if self.tag < 0 {
            return Err(StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            });
        }
        L::visit_ref(self.tag as usize, self.value.as_ref(), visitor).ok_or(
            StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            },
        )
    }

    /// `visit(visitor&)` on a mutable value.
    pub fn visit_mut<V: VariantVisitorMut>(
        &mut self,
        visitor: &mut V,
    ) -> Result<V::Result, StaticVariantError> {
        if self.tag < 0 {
            return Err(StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            });
        }
        L::visit_mut(self.tag as usize, self.value.as_mut(), visitor).ok_or(
            StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            },
        )
    }

    /// `visit(visitor&)` on an owned value.
    pub fn visit_owned<V: VariantVisitorOwned>(
        self,
        visitor: &mut V,
    ) -> Result<V::Result, StaticVariantError> {
        if self.tag < 0 {
            return Err(StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            });
        }
        L::visit_owned(self.tag as usize, self.value, visitor).ok_or(
            StaticVariantError::UnsupportedTag {
                tag: self.tag,
                count: L::COUNT,
            },
        )
    }

    /// `type_lt`: compare by tag only.
    pub fn type_lt(&self, other: &Self) -> bool {
        self.which() < other.which()
    }

    /// `type_eq`: compare by tag only.
    pub fn type_eq(&self, other: &Self) -> bool {
        self.which() == other.which()
    }

    /// `type_lt` as an [`std::cmp::Ordering`].
    pub fn cmp_by_type(&self, other: &Self) -> std::cmp::Ordering {
        self.which().cmp(&other.which())
    }

    /// `import_from(static_variant<Other...>)`.
    ///
    /// C++ chooses at compile time between a copying and a moving import;
    /// this consumes the source, like the `&&` overload.
    pub fn import_from<Other: VariantTypes>(
        other: StaticVariant<Other>,
    ) -> Result<Self, StaticVariantError> {
        let mut importer = Importer::<L>(PhantomData);
        other.visit_owned(&mut importer)?
    }
}

impl<L: VariantTypes + VariantDefaults> StaticVariant<L> {
    /// `init_from_tag(tag)`: a default value of the tagged type.
    pub fn from_tag(tag: i64) -> Result<Self, StaticVariantError> {
        check_tag(tag, L::COUNT, false)?;
        let value = L::default_at(tag as usize).ok_or(StaticVariantError::InvalidTag {
            tag,
            count: L::COUNT,
            setting: false,
        })?;
        Ok(StaticVariant {
            tag,
            value,
            marker: PhantomData,
        })
    }

    /// `set_which(tag)`: replace the value with the tagged type's default.
    pub fn set_which(&mut self, tag: i64) -> Result<(), StaticVariantError> {
        check_tag(tag, L::COUNT, true)?;
        let value = L::default_at(tag as usize).ok_or(StaticVariantError::InvalidTag {
            tag,
            count: L::COUNT,
            setting: true,
        })?;
        self.tag = tag;
        self.value = value;
        Ok(())
    }
}

impl<L: VariantTypes + VariantDefaults> Default for StaticVariant<L> {
    /// `static_variant()`: tag 0. The empty list panics with the C++
    /// constructor's message.
    fn default() -> Self {
        if L::COUNT == 0 {
            panic!("{}", StaticVariantError::Empty.message());
        }
        StaticVariant::from_tag(0)
            .unwrap_or_else(|error| panic!("{}", error.message()))
    }
}

impl<L: VariantTypes + VariantCloning> Clone for StaticVariant<L> {
    fn clone(&self) -> Self {
        let value = L::clone_at(self.tag as usize, self.value.as_ref())
            .unwrap_or_else(|| panic!("cannot clone static_variant value"));
        StaticVariant {
            tag: self.tag,
            value,
            marker: PhantomData,
        }
    }
}

impl<L: VariantTypes + VariantEquality> PartialEq for StaticVariant<L> {
    /// The C++ `operator==`: different tags are unequal, otherwise the values
    /// are compared at the tag's type.
    fn eq(&self, other: &Self) -> bool {
        if self.tag != other.tag {
            return false;
        }
        L::eq_at(self.tag as usize, self.value.as_ref(), other.value.as_ref())
            .unwrap_or(false)
    }
}

impl<L: VariantTypes + VariantEquality> Eq for StaticVariant<L> {}

impl<L: VariantTypes> fmt::Debug for StaticVariant<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticVariant")
            .field("tag", &self.tag)
            .field("type", &self.type_name())
            .finish()
    }
}

impl<L: VariantTypes + VariantConversions> ToVariant for StaticVariant<L> {
    /// `to_variant(static_variant)`: the two-element array `[which, value]`.
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let value = L::to_variant_at(self.tag as usize, self.value.as_ref(), max_depth - 1)?;
        Ok(Variant::Array(vec![Variant::Int64(self.tag), value]))
    }
}

impl<L: VariantTypes + VariantConversions> StaticVariant<L> {
    /// `from_variant` in place: a short array leaves the value unchanged, as
    /// the C++ `return`s early.
    pub fn set_from_variant(
        &mut self,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        if max_depth == 0 {
            return Err(VariantError::RecursionDepthExceeded);
        }
        let array = value.get_array()?;
        if array.len() < 2 {
            return Ok(());
        }
        let tag = array[0].as_uint64()? as i64;
        if tag < 0 || tag as usize >= L::COUNT {
            return Err(VariantError::IndexOutOfBounds {
                index: tag.max(0) as usize,
                len: L::COUNT,
            });
        }
        self.tag = tag;
        self.value = L::from_variant_at(tag as usize, &array[1], max_depth - 1)?;
        Ok(())
    }
}

impl<L: VariantTypes + VariantConversions + VariantDefaults> FromVariant for StaticVariant<L> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let mut variant = StaticVariant::<L>::default();
        variant.set_from_variant(value, max_depth)?;
        Ok(variant)
    }
}

/// The C++ `check` for tags shared by `init_from_tag` and `set_which`.
fn check_tag(tag: i64, count: usize, setting: bool) -> Result<(), StaticVariantError> {
    if tag < 0 {
        return Err(StaticVariantError::NegativeTag { tag, setting });
    }
    if tag as usize >= count {
        return Err(StaticVariantError::InvalidTag {
            tag,
            count,
            setting,
        });
    }
    Ok(())
}

/// The `import_from` visitor.
struct Importer<L>(PhantomData<L>);

impl<L: VariantTypes> VariantVisitorOwned for Importer<L> {
    type Result = Result<StaticVariant<L>, StaticVariantError>;

    fn visit_owned<T: 'static + ::core::any::Any>(&mut self, value: T) -> Self::Result {
        if L::index_of::<T>().is_none() {
            return Err(StaticVariantError::ImportUnsupported {
                type_name: std::any::type_name::<T>(),
            });
        }
        StaticVariant::<L>::from_value(value)
    }
}

macro_rules! impl_variant_types {
    ($count:expr; $($ty:ident),+) => {
        impl<$($ty: 'static + ::core::any::Any),+> VariantTypes for ($($ty,)+) {
            const COUNT: usize = $count;

            fn types() -> Vec<TypeInfo> {
                vec![$(TypeInfo::of::<$ty>()),+]
            }

            fn visit_ref<Visitor: VariantVisitor>(
                index: usize,
                value: &dyn Any,
                visitor: &mut Visitor,
            ) -> Option<Visitor::Result> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return value.downcast_ref::<$ty>().map(|v| visitor.visit(v));
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }

            fn visit_mut<Visitor: VariantVisitorMut>(
                index: usize,
                value: &mut dyn Any,
                visitor: &mut Visitor,
            ) -> Option<Visitor::Result> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return value.downcast_mut::<$ty>().map(|v| visitor.visit_mut(v));
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }

            fn visit_owned<Visitor: VariantVisitorOwned>(
                index: usize,
                value: Box<dyn Any>,
                visitor: &mut Visitor,
            ) -> Option<Visitor::Result> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return value
                            .downcast::<$ty>()
                            .ok()
                            .map(|v| visitor.visit_owned(*v));
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }
        }

        impl<$($ty: 'static + ::core::any::Any + Default),+> VariantDefaults for ($($ty,)+) {
            fn default_at(index: usize) -> Option<Box<dyn Any>> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return Some(Box::new(<$ty as Default>::default()));
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }
        }

        impl<$($ty: 'static + ::core::any::Any + PartialEq),+> VariantEquality for ($($ty,)+) {
            fn eq_at(index: usize, left: &dyn Any, right: &dyn Any) -> Option<bool> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return left
                            .downcast_ref::<$ty>()
                            .and_then(|l| right.downcast_ref::<$ty>().map(|r| l == r));
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }
        }

        impl<$($ty: 'static + ::core::any::Any + Clone),+> VariantCloning for ($($ty,)+) {
            fn clone_at(index: usize, value: &dyn Any) -> Option<Box<dyn Any>> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return value
                            .downcast_ref::<$ty>()
                            .map(|v| Box::new(v.clone()) as Box<dyn Any>);
                    }
                    i += 1;
                )+
                let _ = i;
                None
            }
        }

        impl<$($ty: 'static + ::core::any::Any + ToVariant + FromVariant),+> VariantConversions for ($($ty,)+) {
            fn to_variant_at(
                index: usize,
                value: &dyn Any,
                max_depth: u32,
            ) -> Result<Variant, VariantError> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return match value.downcast_ref::<$ty>() {
                            Some(v) => v.to_variant(max_depth),
                            None => Err(type_mismatch()),
                        };
                    }
                    i += 1;
                )+
                let _ = i;
                Err(type_mismatch())
            }

            fn from_variant_at(
                index: usize,
                value: &Variant,
                max_depth: u32,
            ) -> Result<Box<dyn Any>, VariantError> {
                let mut i = 0usize;
                $(
                    if index == i {
                        return <$ty as FromVariant>::from_variant(value, max_depth)
                            .map(|v| Box::new(v) as Box<dyn Any>);
                    }
                    i += 1;
                )+
                let _ = i;
                Err(type_mismatch())
            }
        }
    };
}

impl VariantTypes for () {
    const COUNT: usize = 0;

    fn types() -> Vec<TypeInfo> {
        Vec::new()
    }

    fn visit_ref<Visitor: VariantVisitor>(
        _index: usize,
        _value: &dyn Any,
        _visitor: &mut Visitor,
    ) -> Option<Visitor::Result> {
        None
    }

    fn visit_mut<Visitor: VariantVisitorMut>(
        _index: usize,
        _value: &mut dyn Any,
        _visitor: &mut Visitor,
    ) -> Option<Visitor::Result> {
        None
    }

    fn visit_owned<Visitor: VariantVisitorOwned>(
        _index: usize,
        _value: Box<dyn Any>,
        _visitor: &mut Visitor,
    ) -> Option<Visitor::Result> {
        None
    }
}

impl VariantDefaults for () {
    fn default_at(_index: usize) -> Option<Box<dyn Any>> {
        None
    }
}

impl VariantEquality for () {
    fn eq_at(_index: usize, _left: &dyn Any, _right: &dyn Any) -> Option<bool> {
        None
    }
}

impl VariantConversions for () {
    fn to_variant_at(
        _index: usize,
        _value: &dyn Any,
        _max_depth: u32,
    ) -> Result<Variant, VariantError> {
        Err(type_mismatch())
    }

    fn from_variant_at(
        _index: usize,
        _value: &Variant,
        _max_depth: u32,
    ) -> Result<Box<dyn Any>, VariantError> {
        Err(type_mismatch())
    }
}

impl_variant_types!(1; A);
impl_variant_types!(2; A, B);
impl_variant_types!(3; A, B, C);
impl_variant_types!(4; A, B, C, D);
impl_variant_types!(5; A, B, C, D, E);
impl_variant_types!(6; A, B, C, D, E, F);
impl_variant_types!(7; A, B, C, D, E, F, G);
impl_variant_types!(8; A, B, C, D, E, F, G, H);

/// The impossible tag/value mismatch in the erased storage.
fn type_mismatch() -> VariantError {
    VariantError::BadCast {
        from: VariantType::Null,
        to: "static_variant",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Two = StaticVariant<(u32, String)>;

    #[test]
    fn counts_and_type_metadata() {
        assert_eq!(Two::count(), 2);
        assert_eq!(Two::tag_of::<u32>(), Some(0));
        assert_eq!(Two::tag_of::<String>(), Some(1));
        assert_eq!(Two::tag_of::<u64>(), None);
        assert_eq!(
            <(u32, String) as VariantTypes>::type_at(1),
            Some(TypeInfo::of::<String>())
        );
        assert_eq!(<(u32, String) as VariantTypes>::type_at(2), None);
        assert_eq!(<() as VariantTypes>::COUNT, 0);
    }

    #[test]
    fn default_is_tag_zero() {
        let value = Two::default();
        assert_eq!(value.which(), 0);
        assert_eq!(value.type_name(), std::any::type_name::<u32>());
        assert_eq!(*value.get::<u32>().unwrap(), 0);
        assert!(!value.is_type::<String>());
        assert!(value.contains::<u32>());
    }

    #[test]
    fn from_value_and_get() {
        let value = Two::from_value(7u32).unwrap();
        assert_eq!(value.which(), 0);
        assert_eq!(*value.get::<u32>().unwrap(), 7);
        let error = value.get::<String>().unwrap_err();
        assert_eq!(error, StaticVariantError::WrongType {
            expected: std::any::type_name::<String>(),
            tag: 0,
        });
        assert!(error.message().contains("does not contain a value of type"));

        let value = Two::from_value("text".to_string()).unwrap();
        assert_eq!(value.which(), 1);
        assert_eq!(value.get::<String>().unwrap(), "text");

        let unknown = Two::from_value(3u64).unwrap_err();
        assert_eq!(unknown, StaticVariantError::ImportUnsupported {
            type_name: std::any::type_name::<u64>(),
        });
        assert!(unknown.message().contains("Cannot import unsupported type"));
    }

    #[test]
    fn get_mut_changes_the_value() {
        let mut value = Two::from_value(1u32).unwrap();
        *value.get_mut::<u32>().unwrap() = 9;
        assert_eq!(*value.get::<u32>().unwrap(), 9);
        assert!(value.get_mut::<String>().is_err());
    }

    #[test]
    fn from_tag_and_set_which() {
        let mut value = Two::from_tag(1).unwrap();
        assert_eq!(value.which(), 1);
        assert_eq!(value.get::<String>().unwrap(), "");

        value.set_which(0).unwrap();
        assert_eq!(*value.get::<u32>().unwrap(), 0);

        assert_eq!(
            Two::from_tag(-1).unwrap_err(),
            StaticVariantError::NegativeTag {
                tag: -1,
                setting: false
            }
        );
        assert_eq!(
            Two::from_tag(5).unwrap_err(),
            StaticVariantError::InvalidTag {
                tag: 5,
                count: 2,
                setting: false
            }
        );
        assert_eq!(
            value.set_which(-3).unwrap_err().message(),
            "Unable to set a negative tag '-3'"
        );
        assert_eq!(
            value.set_which(9).unwrap_err().message(),
            "Unable to set tag '9' when the number of supported tags is 2"
        );
    }

    struct Name;
    impl VariantVisitor for Name {
        type Result = &'static str;
        fn visit<T: 'static + ::core::any::Any>(&mut self, _value: &T) -> Self::Result {
            std::any::type_name::<T>()
        }
    }

    struct AddOne(u32);
    impl VariantVisitorMut for AddOne {
        type Result = bool;
        fn visit_mut<T: 'static + ::core::any::Any>(&mut self, value: &mut T) -> Self::Result {
            match (value as &mut dyn Any).downcast_mut::<u32>() {
                Some(number) => {
                    *number += self.0;
                    true
                }
                None => false,
            }
        }
    }

    struct Consume;
    impl VariantVisitorOwned for Consume {
        type Result = String;
        fn visit_owned<T: 'static + ::core::any::Any>(&mut self, value: T) -> Self::Result {
            match (Box::new(value) as Box<dyn Any>).downcast::<String>() {
                Ok(text) => *text,
                Err(_) => String::from("other"),
            }
        }
    }

    #[test]
    fn visiting_dispatches_on_the_tag() {
        let value = Two::from_value(5u32).unwrap();
        assert_eq!(value.visit(&mut Name).unwrap(), std::any::type_name::<u32>());

        let mut value = Two::from_value(5u32).unwrap();
        assert!(value.visit_mut(&mut AddOne(3)).unwrap());
        assert_eq!(*value.get::<u32>().unwrap(), 8);

        let value = Two::from_value("owned".to_string()).unwrap();
        assert_eq!(value.visit_owned(&mut Consume).unwrap(), "owned");
    }

    #[test]
    fn equality_compares_tag_and_value() {
        let a = Two::from_value(1u32).unwrap();
        let b = Two::from_value(1u32).unwrap();
        let c = Two::from_value(2u32).unwrap();
        let d = Two::from_value("1".to_string()).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert!(a.type_eq(&b));
        assert!(!a.type_eq(&d));
        assert!(a.type_lt(&d));
        assert_eq!(a.cmp_by_type(&d), std::cmp::Ordering::Less);
    }

    #[test]
    fn clone_copies_the_value() {
        let value = Two::from_value("clone".to_string()).unwrap();
        let copy = value.clone();
        assert_eq!(value, copy);
        assert_eq!(copy.get::<String>().unwrap(), "clone");
    }

    #[test]
    fn variant_hooks_keep_the_cpp_array_shape() {
        let value = Two::from_value(4u32).unwrap();
        let variant = value.to_variant(200).unwrap();
        let array = variant.get_array().unwrap();
        assert_eq!(array.len(), 2);
        assert_eq!(array[0].as_int64().unwrap(), 0);
        assert_eq!(array[1].as_int64().unwrap(), 4);

        let restored = Two::from_variant(&variant, 200).unwrap();
        assert_eq!(restored, value);

        let mut in_place = Two::from_value("old".to_string()).unwrap();
        in_place.set_from_variant(&Variant::Array(Vec::new()), 200).unwrap();
        assert_eq!(in_place.get::<String>().unwrap(), "old");
        let error = in_place
            .set_from_variant(&Variant::Array(vec![Variant::Int64(9), Variant::Int64(2)]), 200)
            .unwrap_err();
        assert_eq!(error, VariantError::IndexOutOfBounds { index: 9, len: 2 });

        assert_eq!(
            value.to_variant(0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    #[test]
    fn import_from_moves_matching_types() {
        let source = StaticVariant::<(u32, u64)>::from_value(8u32).unwrap();
        let imported = Two::import_from(source).unwrap();
        assert_eq!(*imported.get::<u32>().unwrap(), 8);

        let source = StaticVariant::<(u32, u64)>::from_value(8u64).unwrap();
        let error = Two::import_from(source).unwrap_err();
        assert_eq!(error, StaticVariantError::ImportUnsupported {
            type_name: std::any::type_name::<u64>(),
        });
    }

    #[test]
    #[should_panic]
    fn empty_list_matches_the_cpp_constructor() {
        let _ = StaticVariant::<()>::default();
    }
}
