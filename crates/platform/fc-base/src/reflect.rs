//! Port of `libraries/fc/include/fc/reflect/{reflect.hpp,typelist.hpp,typename.hpp,variant.hpp}`.
//!
//! `fc::reflect` is the compile-time metadata that serialization, JSON and
//! `static_variant` are built on. C++ gets it from Boost.Preprocessor macros;
//! Rattle has no procedural macros, so the port keeps the data model as traits
//! that a type implements by hand (or that `macro_rules!` fills in).
//!
//! ## Implementing reflection by hand
//!
//! ```ignore
//! struct Account { id: u64, name: String }
//!
//! impl Reflector for Account {
//!     const TYPE_NAME: &'static str = "Account";
//!
//!     fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
//!         vec![
//!             Box::new(Field::new("id", 0, |a| &a.id, |a| &mut a.id)),
//!             Box::new(Field::new("name", 1, |a| &a.name, |a| &mut a.name)),
//!         ]
//!     }
//! }
//! ```
//!
//! `FC_REFLECT(Account, (id)(name))` is then [`to_variant_reflected`] /
//! [`from_variant_reflected`], and `FC_REFLECT_ENUM` is [`EnumReflector`]
//! with [`enum_to_variant`] / [`enum_from_variant`].
//!
//! With `macro_rules!` the same impl can be generated from a list:
//!
//! ```ignore
//! macro_rules! reflect {
//!     ($ty:ty { $($field:ident : $index:expr),* }) => {
//!         impl Reflector for $ty {
//!             const TYPE_NAME: &'static str = stringify!($ty);
//!             fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
//!                 vec![$(Box::new(Field::new(
//!                     stringify!($field), $index,
//!                     |value| &value.$field, |value| &mut value.$field,
//!                 ))),*]
//!             }
//!         }
//!     };
//! }
//! reflect!(Account { id: 0, name: 1 });
//! ```
//!
//! ## Typelist differences
//!
//! C++ manipulates typelists entirely in the type system. Stable Rust has no
//! variadic generics and cannot compare two types at compile time without
//! specialization, so [`typelist`] keeps the type-level list markers
//! ([`typelist::Nil`], [`typelist::Cons`]) and the trait shape, but evaluates
//! the queries over each list's runtime [`TypeInfo`] descriptors. `index_of`
//! therefore uses [`std::any::TypeId`], and `make_sequence` returns plain
//! indices because a runtime function cannot mint new types. The semantics of
//! `length`, `concat`, `concat_unique`, `at`, `remove_at`, `filter`, `slice`,
//! `zip` and `index` match the C++ templates.
//!
//! `variant.hpp`'s `if_enum<T>` chooses between struct and enum handling with
//! `std::is_enum`; Rust cannot specialize that way, so the caller picks
//! [`to_variant_reflected`] or [`enum_to_variant`].

use crate::exception::{bad_enum_cast_index, bad_enum_cast_name, Exception};
use crate::optional::Optional;
use crate::variant::{FromVariant, ToVariant, Variant, VariantError};
use crate::variant_object::MutableVariantObject;
use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The type-level list machinery of `fc/reflect/typelist.hpp`.
pub mod typelist {
    use super::TypeInfo;
    use std::any::TypeId;
    use std::fmt;
    use std::marker::PhantomData;

    /// `typelist::list<>`: the empty type list marker.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Nil;

    /// `typelist::list<T, Ts...>`: a head type and the rest of the list.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Cons<Head, Tail>(PhantomData<(Head, Tail)>);

    /// A typelist.
    ///
    /// The operations that C++ evaluates at compile time are methods here;
    /// they run over [`TypeList::types`], which lists each element's
    /// [`TypeInfo`].
    pub trait TypeList {
        /// The elements in order.
        fn types() -> Vec<TypeInfo>;

        /// `typelist::length`.
        fn length() -> usize {
            Self::types().len()
        }

        /// `typelist::at`: the element at `index`, if any.
        fn at(index: usize) -> Option<TypeInfo> {
            Self::types().get(index).copied()
        }

        /// `typelist::first`.
        fn first() -> Option<TypeInfo> {
            Self::at(0)
        }

        /// `typelist::last`.
        fn last() -> Option<TypeInfo> {
            let types = Self::types();
            types.last().copied()
        }

        /// `typelist::index_of`, or -1 when absent.
        fn index_of<T: 'static + ::core::any::Any>() -> isize {
            let wanted = TypeId::of::<T>();
            match Self::types()
                .iter()
                .position(|info| info.type_id == wanted)
            {
                Some(index) => index as isize,
                None => -1,
            }
        }

        /// `typelist::contains`.
        fn contains<T: 'static + ::core::any::Any>() -> bool {
            Self::index_of::<T>() != -1
        }

        /// `typelist::concat` with one other list.
        fn concat<Other: TypeList>() -> Vec<TypeInfo> {
            let mut types = Self::types();
            types.extend(Other::types());
            types
        }

        /// `typelist::concat_unique`: concatenate, dropping duplicates.
        fn concat_unique<Other: TypeList>() -> Vec<TypeInfo> {
            unique(Self::concat::<Other>())
        }

        /// `typelist::remove_at`.
        fn remove_at(index: usize) -> Vec<TypeInfo> {
            let mut types = Self::types();
            if index < types.len() {
                types.remove(index);
            }
            types
        }

        /// `typelist::remove_element`.
        fn remove_element<T: 'static + ::core::any::Any>() -> Vec<TypeInfo> {
            let index = Self::index_of::<T>();
            if index < 0 {
                Self::types()
            } else {
                Self::remove_at(index as usize)
            }
        }

        /// `typelist::filter`.
        fn filter(predicate: fn(&TypeInfo) -> bool) -> Vec<TypeInfo> {
            Self::types().into_iter().filter(predicate).collect()
        }

        /// `typelist::slice`: the elements in `[start, end)`, clamped.
        fn slice(start: usize, end: usize) -> Vec<TypeInfo> {
            let types = Self::types();
            let start = start.min(types.len());
            let end = end.min(types.len()).max(start);
            types[start..end].to_vec()
        }

        /// `typelist::zip`: pairwise elements, stopping at the shorter list.
        fn zip<Other: TypeList>() -> Vec<(TypeInfo, TypeInfo)> {
            Self::types()
                .into_iter()
                .zip(Other::types())
                .collect()
        }

        /// `typelist::index`: each element with its index.
        fn index() -> Vec<(usize, TypeInfo)> {
            Self::types().into_iter().enumerate().collect()
        }
    }

    impl TypeList for Nil {
        fn types() -> Vec<TypeInfo> {
            Vec::new()
        }
    }

    impl<Head: 'static + ::core::any::Any, Tail: TypeList> TypeList for Cons<Head, Tail> {
        fn types() -> Vec<TypeInfo> {
            let mut types = vec![TypeInfo::of::<Head>()];
            types.extend(Tail::types());
            types
        }
    }

    /// `()` is the natural Rust spelling of the empty list, so it works too.
    impl TypeList for () {
        fn types() -> Vec<TypeInfo> {
            Vec::new()
        }
    }

    macro_rules! impl_type_list_for_tuple {
        ($($name:ident),+) => {
            impl<$($name: 'static + ::core::any::Any),+> TypeList for ($($name,)+) {
                fn types() -> Vec<TypeInfo> {
                    vec![$(TypeInfo::of::<$name>()),+]
                }
            }
        };
    }

    impl_type_list_for_tuple!(A);
    impl_type_list_for_tuple!(A, B);
    impl_type_list_for_tuple!(A, B, C);
    impl_type_list_for_tuple!(A, B, C, D);
    impl_type_list_for_tuple!(A, B, C, D, E);
    impl_type_list_for_tuple!(A, B, C, D, E, F);
    impl_type_list_for_tuple!(A, B, C, D, E, F, G);
    impl_type_list_for_tuple!(A, B, C, D, E, F, G, H);

    /// Remove duplicates by [`TypeId`], keeping the first occurrence.
    fn unique(types: Vec<TypeInfo>) -> Vec<TypeInfo> {
        let mut result: Vec<TypeInfo> = Vec::with_capacity(types.len());
        for info in types {
            if !result.iter().any(|seen| seen.type_id == info.type_id) {
                result.push(info);
            }
        }
        result
    }

    /// `typelist::length`.
    pub fn length<List: TypeList>() -> usize {
        List::length()
    }

    /// `typelist::concat` for two lists.
    pub fn concat<Left: TypeList, Right: TypeList>() -> Vec<TypeInfo> {
        Left::concat::<Right>()
    }

    /// `typelist::concat_unique` for two lists.
    pub fn concat_unique<Left: TypeList, Right: TypeList>() -> Vec<TypeInfo> {
        Left::concat_unique::<Right>()
    }

    /// `typelist::make_sequence`: the indices `[0, count)`.
    ///
    /// The C++ returns a typelist of `integral_constant` types. A Rust
    /// function cannot create new types, so this returns the indices; zip them
    /// with a list to get [`TypeList::index`].
    pub fn make_sequence(count: usize) -> Vec<usize> {
        (0..count).collect()
    }

    /// A runtime stand-in for `typelist::transform`'s transformer.
    pub trait Transformer {
        /// Map one element.
        fn transform(&self, info: TypeInfo) -> TypeInfo;
    }

    /// `typelist::transform`.
    pub fn transform<List: TypeList, T: Transformer>(transformer: &T) -> Vec<TypeInfo> {
        List::types()
            .into_iter()
            .map(|info| transformer.transform(info))
            .collect()
    }

    /// `typelist::index_of`.
    pub fn index_of<List: TypeList, T: 'static + ::core::any::Any>() -> isize {
        List::index_of::<T>()
    }

    /// `typelist::contains`.
    pub fn contains<List: TypeList, T: 'static + ::core::any::Any>() -> bool {
        List::contains::<T>()
    }

    /// `typelist::at`.
    pub fn at<List: TypeList>(index: usize) -> Option<TypeInfo> {
        List::at(index)
    }

    /// `typelist::first`.
    pub fn first<List: TypeList>() -> Option<TypeInfo> {
        List::first()
    }

    /// `typelist::last`.
    pub fn last<List: TypeList>() -> Option<TypeInfo> {
        List::last()
    }

    /// `typelist::remove_at`.
    pub fn remove_at<List: TypeList>(index: usize) -> Vec<TypeInfo> {
        List::remove_at(index)
    }

    /// `typelist::remove_element`.
    pub fn remove_element<List: TypeList, T: 'static + ::core::any::Any>() -> Vec<TypeInfo> {
        List::remove_element::<T>()
    }

    /// `typelist::filter`.
    pub fn filter<List: TypeList>(predicate: fn(&TypeInfo) -> bool) -> Vec<TypeInfo> {
        List::filter(predicate)
    }

    /// `typelist::invert_filter`.
    pub fn invert_filter(predicate: fn(&TypeInfo) -> bool) -> impl Fn(&TypeInfo) -> bool {
        move |info| !predicate(info)
    }

    /// `typelist::slice`.
    pub fn slice<List: TypeList>(start: usize, end: usize) -> Vec<TypeInfo> {
        List::slice(start, end)
    }

    /// `typelist::zip`.
    pub fn zip<Left: TypeList, Right: TypeList>() -> Vec<(TypeInfo, TypeInfo)> {
        Left::zip::<Right>()
    }

    /// `typelist::index`.
    pub fn index<List: TypeList>() -> Vec<(usize, TypeInfo)> {
        List::index()
    }

    /// `typelist::builder<>::type::add<T>()...::finalize`.
    #[derive(Clone, Debug, Default)]
    pub struct Builder {
        list: Vec<TypeInfo>,
    }

    impl Builder {
        /// An empty builder.
        pub fn new() -> Self {
            Builder::default()
        }

        /// `add<T>`.
        pub fn add<T: 'static + ::core::any::Any>(&mut self) -> &mut Self {
            self.list.push(TypeInfo::of::<T>());
            self
        }

        /// `add_list<L>`.
        pub fn add_list<List: TypeList>(&mut self) -> &mut Self {
            self.list.extend(List::types());
            self
        }

        /// `finalize`.
        pub fn finalize(&self) -> Vec<TypeInfo> {
            self.list.clone()
        }
    }

    /// A failed runtime dispatch.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DispatchError {
        /// The C++ `"Negative index to fc::typelist::runtime::dispatch()"`.
        NegativeIndex(i64),
        /// The C++ `std::out_of_range`.
        InvalidIndex {
            /// The requested index.
            index: usize,
            /// The list length.
            length: usize,
        },
    }

    impl fmt::Display for DispatchError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                DispatchError::NegativeIndex(index) => write!(
                    f,
                    "Negative index to fc::typelist::runtime::dispatch(): {index}"
                ),
                DispatchError::InvalidIndex { index, length } => write!(
                    f,
                    "Invalid index to fc::typelist::runtime::dispatch(): {index} (length {length})"
                ),
            }
        }
    }

    impl std::error::Error for DispatchError {}

    /// `typelist::runtime::wrapper<T>`: a type passed as information.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Wrapper<T>(PhantomData<T>);

    impl<T: 'static + ::core::any::Any> Wrapper<T> {
        /// The wrapper value.
        pub fn new() -> Self {
            Wrapper(PhantomData)
        }

        /// The wrapped type's descriptor.
        pub fn type_info() -> TypeInfo {
            TypeInfo::of::<T>()
        }
    }

    /// `typelist::runtime::dispatch(list, index, callable)`.
    ///
    /// The C++ passes `wrapper<T>()`, which carries the type. Here the
    /// callable receives the element's [`TypeInfo`], since a runtime index
    /// cannot name a type.
    pub fn dispatch<R>(
        list: &[TypeInfo],
        index: i64,
        callable: &mut dyn FnMut(TypeInfo) -> R,
    ) -> Result<R, DispatchError> {
        if index < 0 {
            return Err(DispatchError::NegativeIndex(index));
        }
        let index = index as usize;
        match list.get(index) {
            Some(info) => Ok(callable(*info)),
            None => Err(DispatchError::InvalidIndex {
                index,
                length: list.len(),
            }),
        }
    }

    /// `typelist::runtime::for_each`.
    pub fn for_each(list: &[TypeInfo], callable: &mut dyn FnMut(TypeInfo)) {
        for info in list {
            callable(*info);
        }
    }
}


/// The runtime descriptor of a type, replacing C++ template parameters.
#[derive(Clone, Copy, Debug)]
pub struct TypeInfo {
    /// The identity used for comparisons, like `std::is_same`.
    pub type_id: TypeId,
    /// The Rust name, used for messages.
    pub name: &'static str,
}

impl TypeInfo {
    /// The descriptor of `T`.
    pub fn of<T: 'static + ::core::any::Any + ::core::any::Any>() -> TypeInfo {
        TypeInfo {
            type_id: TypeId::of::<T>(),
            name: std::any::type_name::<T>(),
        }
    }

    /// The short name after the last `::`.
    pub fn short_name(&self) -> &'static str {
        self.name.rsplit("::").next().unwrap_or(self.name)
    }
}

impl PartialEq for TypeInfo {
    fn eq(&self, other: &Self) -> bool {
        self.type_id == other.type_id
    }
}

impl Eq for TypeInfo {}

impl fmt::Display for TypeInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// `fc::get_typename<T>`: a printable name for a type.
///
/// The C++ returns `const char*` and caches names in function-local statics.
/// Nested names need allocation, so this returns `String`.
pub trait GetTypename {
    /// The name.
    fn name() -> String;
}

/// `fc::get_typename<T>::name()`.
pub fn typename<T: GetTypename>() -> String {
    T::name()
}

macro_rules! impl_get_typename {
    ($($ty:ty => $name:expr),+ $(,)?) => {
        $(
            impl GetTypename for $ty {
                fn name() -> String {
                    $name.to_string()
                }
            }
        )+
    };
}

impl_get_typename!(
    i8 => "int8_t",
    i16 => "int16_t",
    i32 => "int32_t",
    i64 => "int64_t",
    u8 => "uint8_t",
    u16 => "uint16_t",
    u32 => "uint32_t",
    u64 => "uint64_t",
    f32 => "float",
    f64 => "double",
    bool => "bool",
    char => "char",
    String => "string",
    str => "string",
    () => "void",
);

impl GetTypename for i128 {
    fn name() -> String {
        "int128_t".to_string()
    }
}

impl GetTypename for u128 {
    fn name() -> String {
        "uint128_t".to_string()
    }
}

impl GetTypename for usize {
    fn name() -> String {
        "size_t".to_string()
    }
}

impl GetTypename for isize {
    fn name() -> String {
        "ssize_t".to_string()
    }
}

impl<T: GetTypename> GetTypename for Vec<T> {
    fn name() -> String {
        format!("std::vector<{}>", T::name())
    }
}

impl<T: GetTypename> GetTypename for Option<T> {
    fn name() -> String {
        format!("optional<{}>", T::name())
    }
}

impl<T: GetTypename> GetTypename for Optional<T> {
    fn name() -> String {
        format!("optional<{}>", T::name())
    }
}

impl<K: GetTypename, V: GetTypename> GetTypename for BTreeMap<K, V> {
    fn name() -> String {
        format!("std::map<{},{}>", K::name(), V::name())
    }
}

impl<E: GetTypename> GetTypename for BTreeSet<E> {
    fn name() -> String {
        format!("std::set<{}>", E::name())
    }
}

impl<A: GetTypename, B: GetTypename> GetTypename for (A, B) {
    fn name() -> String {
        format!("std::pair<{},{}>", A::name(), B::name())
    }
}

impl<T: GetTypename, const N: usize> GetTypename for [T; N] {
    fn name() -> String {
        format!("std::array<{},{}>", T::name(), N)
    }
}

impl<T: GetTypename> GetTypename for *const T {
    fn name() -> String {
        format!("const {}*", T::name())
    }
}

impl<T: GetTypename> GetTypename for *mut T {
    fn name() -> String {
        format!("{}*", T::name())
    }
}

/// A reflected field of `Container`.
///
/// This is the erased form of the C++ `field_reflection` /
/// `inherited_field_reflection`: metadata plus accessors. Values are handed to
/// visitors as `&dyn Any`, and variant conversion goes through the
/// [`ToVariant`]/[`FromVariant`] function pointers captured by [`Field`].
pub trait MemberOf<Container> {
    /// `get_name()`.
    fn name(&self) -> &'static str;
    /// The native field index, absent for inherited fields.
    fn index(&self) -> Option<usize>;
    /// The index in the base class, absent for native fields.
    fn index_in_base(&self) -> Option<usize>;
    /// `is_derived`.
    fn is_derived(&self) -> bool;
    /// The member's type descriptor.
    fn type_info(&self) -> TypeInfo;
    /// `get(container&)`.
    fn get<'a>(&self, container: &'a Container) -> &'a dyn Any;
    /// `get(const container&)`.
    fn get_mut<'a>(&self, container: &'a mut Container) -> &'a mut dyn Any;
    /// `to_variant` for this field; `None` skips it (an invalid optional).
    fn member_to_variant(
        &self,
        container: &Container,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError>;
    /// `from_variant` for this field.
    fn member_from_variant(
        &self,
        value: &Variant,
        container: &mut Container,
        max_depth: u32,
    ) -> Result<(), VariantError>;
}

/// `fc::field_reflection`: a native field with a getter and a setter.
pub struct Field<Container, Member> {
    name: &'static str,
    index: Option<usize>,
    index_in_base: Option<usize>,
    is_derived: bool,
    get: fn(&Container) -> &Member,
    get_mut: fn(&mut Container) -> &mut Member,
}

impl<Container: 'static, Member: 'static> Field<Container, Member> {
    /// A native field at `index`.
    pub fn new(
        name: &'static str,
        index: usize,
        get: fn(&Container) -> &Member,
        get_mut: fn(&mut Container) -> &mut Member,
    ) -> Self {
        Field {
            name,
            index: Some(index),
            index_in_base: None,
            is_derived: false,
            get,
            get_mut,
        }
    }

    /// An inherited field: its index is in the base class, while the accessors
    /// take the derived container.
    ///
    /// C++ converts a `Member Base::*` to a `Member Derived::*`; Rust has no
    /// pointer-to-member conversion, so the derived accessors are supplied.
    pub fn inherited(
        name: &'static str,
        index_in_base: usize,
        get: fn(&Container) -> &Member,
        get_mut: fn(&mut Container) -> &mut Member,
    ) -> Self {
        Field {
            name,
            index: None,
            index_in_base: Some(index_in_base),
            is_derived: true,
            get,
            get_mut,
        }
    }
}

impl<Container: 'static + ::core::any::Any, Member: 'static + ::core::any::Any + ToVariant + FromVariant> MemberOf<Container>
    for Field<Container, Member>
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn index(&self) -> Option<usize> {
        self.index
    }

    fn index_in_base(&self) -> Option<usize> {
        self.index_in_base
    }

    fn is_derived(&self) -> bool {
        self.is_derived
    }

    fn type_info(&self) -> TypeInfo {
        TypeInfo::of::<Member>()
    }

    fn get<'a>(&self, container: &'a Container) -> &'a dyn Any {
        (self.get)(container)
    }

    fn get_mut<'a>(&self, container: &'a mut Container) -> &'a mut dyn Any {
        (self.get_mut)(container)
    }

    fn member_to_variant(
        &self,
        container: &Container,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        Ok(Some((self.get)(container).to_variant(max_depth)?))
    }

    fn member_from_variant(
        &self,
        value: &Variant,
        container: &mut Container,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        *(self.get_mut)(container) = Member::from_variant(value, max_depth)?;
        Ok(())
    }
}

/// The `optional<M>` overload of `to_variant_visitor::add`: an invalid
/// optional is skipped instead of being written as null.
pub struct OptionalField<Container, Member> {
    name: &'static str,
    index: Option<usize>,
    index_in_base: Option<usize>,
    is_derived: bool,
    get: fn(&Container) -> &Optional<Member>,
    get_mut: fn(&mut Container) -> &mut Optional<Member>,
}

impl<Container: 'static, Member: 'static> OptionalField<Container, Member> {
    /// A native optional field at `index`.
    pub fn new(
        name: &'static str,
        index: usize,
        get: fn(&Container) -> &Optional<Member>,
        get_mut: fn(&mut Container) -> &mut Optional<Member>,
    ) -> Self {
        OptionalField {
            name,
            index: Some(index),
            index_in_base: None,
            is_derived: false,
            get,
            get_mut,
        }
    }

    /// An inherited optional field.
    pub fn inherited(
        name: &'static str,
        index_in_base: usize,
        get: fn(&Container) -> &Optional<Member>,
        get_mut: fn(&mut Container) -> &mut Optional<Member>,
    ) -> Self {
        OptionalField {
            name,
            index: None,
            index_in_base: Some(index_in_base),
            is_derived: true,
            get,
            get_mut,
        }
    }
}

impl<Container: 'static + ::core::any::Any, Member: 'static + ::core::any::Any + ToVariant + FromVariant> MemberOf<Container>
    for OptionalField<Container, Member>
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn index(&self) -> Option<usize> {
        self.index
    }

    fn index_in_base(&self) -> Option<usize> {
        self.index_in_base
    }

    fn is_derived(&self) -> bool {
        self.is_derived
    }

    fn type_info(&self) -> TypeInfo {
        TypeInfo::of::<Optional<Member>>()
    }

    fn get<'a>(&self, container: &'a Container) -> &'a dyn Any {
        (self.get)(container)
    }

    fn get_mut<'a>(&self, container: &'a mut Container) -> &'a mut dyn Any {
        (self.get_mut)(container)
    }

    fn member_to_variant(
        &self,
        container: &Container,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        match (self.get)(container).as_option() {
            Some(value) => Ok(Some(value.to_variant(max_depth)?)),
            None => Ok(None),
        }
    }

    fn member_from_variant(
        &self,
        value: &Variant,
        container: &mut Container,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        *(self.get_mut)(container) = Optional::from_variant(value, max_depth)?;
        Ok(())
    }
}

/// The visitor shape of `FC_REFLECT_DERIVED`'s `visit`.
pub trait MemberVisitor<Container> {
    /// Called once per member.
    fn visit(&mut self, member: &dyn MemberOf<Container>);
}

/// `fc::reflector<T>`.
///
/// The C++ primary template has `is_defined = std::false_type`; in Rust a type
/// that does not implement this trait is simply not reflected.
pub trait Reflector: Sized + 'static {
    /// `fc::get_typename<T>::name()`, which `FC_REFLECT` also defines.
    const TYPE_NAME: &'static str;

    /// Native (non-inherited) members.
    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        Vec::new()
    }

    /// Members inherited from base classes, in base order.
    fn inherited_members() -> Vec<Box<dyn MemberOf<Self>>> {
        Vec::new()
    }

    /// Base classes.
    fn base_classes() -> Vec<TypeInfo> {
        Vec::new()
    }

    /// `members`: inherited members first, then native ones.
    fn members() -> Vec<Box<dyn MemberOf<Self>>> {
        let mut members = Self::inherited_members();
        members.extend(Self::native_members());
        members
    }

    /// `local_member_count`.
    fn local_member_count() -> usize {
        Self::native_members().len()
    }

    /// `total_member_count`.
    fn total_member_count() -> usize {
        Self::members().len()
    }

    /// The C++ `visit(Visitor)`.
    fn visit<Visitor: MemberVisitor<Self>>(visitor: &mut Visitor) {
        for member in Self::members() {
            visitor.visit(member.as_ref());
        }
    }
}

/// `fc::reflector<T>::is_defined` for a type that may not be reflected.
pub trait IsReflected {
    /// Whether the type implements [`Reflector`].
    fn is_reflected() -> bool;
}

impl<T: Reflector> IsReflected for T {
    fn is_reflected() -> bool {
        true
    }
}

/// One `FC_REFLECT_ENUM` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnumValue {
    /// The C++ enumerator name.
    pub name: &'static str,
    /// Its integer value.
    pub value: i64,
}

impl EnumValue {
    /// A value, usable in a `static` table.
    pub const fn new(name: &'static str, value: i64) -> Self {
        EnumValue { name, value }
    }
}

/// The visitor shape of `FC_REFLECT_ENUM`'s `visit`.
pub trait EnumVisitor {
    /// Called once per enumerator.
    fn visit(&mut self, name: &'static str, value: i64);
}

/// `fc::reflector<Enum>` for an enum: the `FC_REFLECT_ENUM` half.
pub trait EnumReflector: Sized + 'static {
    /// The type's name.
    const TYPE_NAME: &'static str;

    /// Every enumerator, in the order of the C++ macro.
    fn values() -> &'static [EnumValue];

    /// The C++ cast `ENUM(i)`, returning `None` when `i` is not a valid
    /// enumerator. (`from_int` adds the C++ validation and error.)
    fn from_i64(value: i64) -> Option<Self>;

    /// The C++ cast `int64_t(e)`.
    fn to_i64(value: &Self) -> i64;

    /// The C++ `to_string(ENUM)`: the enumerator's name.
    fn to_string(value: &Self) -> Result<&'static str, Exception> {
        let number = Self::to_i64(value);
        match Self::values().iter().find(|entry| entry.value == number) {
            Some(entry) => Ok(entry.name),
            None => Err(bad_enum_cast_index(number, Self::TYPE_NAME)),
        }
    }

    /// The C++ `to_fc_string(ENUM)`: the name, or the decimal value.
    fn to_fc_string(value: &Self) -> String {
        let number = Self::to_i64(value);
        match Self::values().iter().find(|entry| entry.value == number) {
            Some(entry) => entry.name.to_string(),
            None => number.to_string(),
        }
    }

    /// The C++ `from_int(i)`: validate that `i` names an enumerator.
    fn from_int(value: i64) -> Result<Self, Exception> {
        Self::from_i64(value).ok_or_else(|| bad_enum_cast_index(value, Self::TYPE_NAME))
    }

    /// The C++ `from_string(s)`: a name first, then a decimal integer.
    fn from_string(text: &str) -> Result<Self, Exception> {
        if let Some(entry) = Self::values().iter().find(|entry| entry.name == text) {
            return Self::from_int(entry.value);
        }
        match text.parse::<i64>() {
            Ok(value) => Self::from_int(value),
            Err(_) => Err(bad_enum_cast_name(text, Self::TYPE_NAME)),
        }
    }

    /// The C++ `visit(Visitor&)`.
    fn visit<Visitor: EnumVisitor>(visitor: &mut Visitor) {
        for entry in Self::values() {
            visitor.visit(entry.name, entry.value);
        }
    }
}

/// `to_variant_visitor` for a reflected struct.
pub fn to_variant_reflected<T: Reflector>(
    value: &T,
    max_depth: u32,
) -> Result<Variant, VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let mut object = MutableVariantObject::new();
    for member in T::members() {
        if let Some(converted) = member.member_to_variant(value, max_depth - 1)? {
            object.push(member.name(), converted);
        }
    }
    Ok(Variant::Object(object.into_object()))
}

/// `from_variant_visitor` for a reflected struct.
pub fn from_variant_reflected<T: Reflector>(
    variant: &Variant,
    value: &mut T,
    max_depth: u32,
) -> Result<(), VariantError> {
    if max_depth == 0 {
        return Err(VariantError::RecursionDepthExceeded);
    }
    let object = variant.get_object()?;
    for member in T::members() {
        if let Some(item) = object.get(member.name()) {
            member.member_from_variant(item, value, max_depth - 1)?;
        }
    }
    Ok(())
}

/// `if_enum<T>` for an enum: `to_variant` writes the name string.
pub fn enum_to_variant<E: EnumReflector>(value: &E) -> Variant {
    Variant::String(E::to_fc_string(value))
}

/// `if_enum<T>` for an enum: a string is a name, anything else an integer.
pub fn enum_from_variant<E: EnumReflector>(variant: &Variant) -> Result<E, Exception> {
    if variant.is_string() {
        let text = variant
            .as_string()
            .map_err(|error| Exception::from_kind_with(crate::exception::ExceptionKind::BadCast, error.message()))?;
        E::from_string(&text)
    } else {
        let number = variant.as_int64().map_err(|error| {
            Exception::from_kind_with(crate::exception::ExceptionKind::BadCast, error.message())
        })?;
        E::from_int(number)
    }
}

#[cfg(test)]
mod tests {
    use super::typelist::{self, Builder, Cons, DispatchError, Nil, TypeList, Wrapper};
    use super::*;

    type Two = Cons<u8, Cons<u16, Nil>>;
    type Three = (u8, u16, u32);

    #[test]
    fn type_info_compares_by_identity() {
        let a = TypeInfo::of::<u32>();
        let b = TypeInfo::of::<u32>();
        let c = TypeInfo::of::<u64>();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.short_name(), "u32");
        assert!(a.name.contains("u32"));
    }

    #[test]
    fn length_and_index_of() {
        assert_eq!(Nil::length(), 0);
        assert_eq!(Two::length(), 2);
        assert_eq!(Three::length(), 3);
        assert_eq!(Two::index_of::<u8>(), 0);
        assert_eq!(Two::index_of::<u16>(), 1);
        assert_eq!(Two::index_of::<u32>(), -1);
        assert!(Two::contains::<u16>());
        assert!(!Two::contains::<u32>());
        assert_eq!(typelist::length::<Three>(), 3);
        assert_eq!(typelist::index_of::<Three, u32>(), 2);
        assert!(typelist::contains::<Three, u8>());
    }

    #[test]
    fn at_first_last() {
        assert_eq!(Two::at(0), Some(TypeInfo::of::<u8>()));
        assert_eq!(Two::at(2), None);
        assert_eq!(Two::first(), Some(TypeInfo::of::<u8>()));
        assert_eq!(Two::last(), Some(TypeInfo::of::<u16>()));
        assert_eq!(Nil::first(), None);
        assert_eq!(typelist::at::<Three>(1), Some(TypeInfo::of::<u16>()));
    }

    #[test]
    fn concat_and_unique() {
        let joined = Two::concat::<Cons<u16, Cons<u32, Nil>>>();
        assert_eq!(joined.len(), 4);
        assert_eq!(joined[0], TypeInfo::of::<u8>());
        assert_eq!(joined[2], TypeInfo::of::<u16>());
        assert_eq!(joined[3], TypeInfo::of::<u32>());

        let unique = Two::concat_unique::<Cons<u16, Cons<u32, Nil>>>();
        assert_eq!(unique.len(), 3);
        assert_eq!(unique[0], TypeInfo::of::<u8>());
        assert_eq!(unique[1], TypeInfo::of::<u16>());
        assert_eq!(unique[2], TypeInfo::of::<u32>());
        assert_eq!(typelist::concat::<Two, Three>().len(), 5);
        assert_eq!(typelist::concat_unique::<Two, Three>().len(), 3);
    }

    #[test]
    fn remove_filter_slice_zip_index() {
        let without = Two::remove_at(0);
        assert_eq!(without, vec![TypeInfo::of::<u16>()]);
        assert_eq!(Two::remove_at(9).len(), 2);
        let removed = Two::remove_element::<u8>();
        assert_eq!(removed, vec![TypeInfo::of::<u16>()]);
        assert_eq!(Two::remove_element::<u32>().len(), 2);

        let filtered = Three::filter(|info| info.short_name().starts_with('u'));
        assert_eq!(filtered.len(), 3);

        let slice = Three::slice(1, 3);
        assert_eq!(slice, vec![TypeInfo::of::<u16>(), TypeInfo::of::<u32>()]);
        assert_eq!(Three::slice(2, 99).len(), 1);
        assert_eq!(Three::slice(5, 9).len(), 0);

        let zipped = Two::zip::<Three>();
        assert_eq!(zipped.len(), 2);
        assert_eq!(zipped[0], (TypeInfo::of::<u8>(), TypeInfo::of::<u8>()));

        let indexed = Three::index();
        assert_eq!(indexed[2].0, 2);
        assert_eq!(indexed[2].1, TypeInfo::of::<u32>());
        assert_eq!(typelist::zip::<Two, Three>().len(), 2);
        assert_eq!(typelist::index::<Three>().len(), 3);
    }

    #[test]
    fn sequence_transform_and_builder() {
        assert_eq!(typelist::make_sequence(4), vec![0, 1, 2, 3]);

        struct Swap;
        impl typelist::Transformer for Swap {
            fn transform(&self, _info: TypeInfo) -> TypeInfo {
                TypeInfo::of::<String>()
            }
        }
        let transformed = typelist::transform::<Two, _>(&Swap);
        assert_eq!(transformed.len(), 2);
        assert_eq!(transformed[0], TypeInfo::of::<String>());

        let mut builder = Builder::new();
        builder.add::<u8>().add::<u16>().add_list::<Cons<u32, Nil>>();
        let list = builder.finalize();
        assert_eq!(list.len(), 3);
        assert_eq!(list[2], TypeInfo::of::<u32>());
    }

    #[test]
    fn runtime_dispatch_and_wrappers() {
        let list = Three::types();
        let mut seen = 0;
        let result = typelist::dispatch(&list, 1, &mut |info| {
            seen += 1;
            info.short_name().to_string()
        });
        assert_eq!(result, Ok("u16".to_string()));
        assert_eq!(seen, 1);
        assert_eq!(
            typelist::dispatch(&list, -1, &mut |_| ()),
            Err(DispatchError::NegativeIndex(-1))
        );
        assert_eq!(
            typelist::dispatch(&list, 9, &mut |_| ()),
            Err(DispatchError::InvalidIndex {
                index: 9,
                length: 3
            })
        );
        let mut count = 0;
        typelist::for_each(&list, &mut |_| count += 1);
        assert_eq!(count, 3);
        assert_eq!(Wrapper::<u32>::type_info(), TypeInfo::of::<u32>());
    }

    #[test]
    fn get_typename_names_match_the_cpp() {
        assert_eq!(typename::<i32>(), "int32_t");
        assert_eq!(typename::<u64>(), "uint64_t");
        assert_eq!(typename::<f64>(), "double");
        assert_eq!(typename::<String>(), "string");
        assert_eq!(typename::<u128>(), "uint128_t");
        assert_eq!(typename::<Vec<u16>>(), "std::vector<uint16_t>");
        assert_eq!(typename::<Option<u8>>(), "optional<uint8_t>");
        assert_eq!(typename::<BTreeMap<u8, u16>>(), "std::map<uint8_t,uint16_t>");
        assert_eq!(typename::<BTreeSet<u8>>(), "std::set<uint8_t>");
        assert_eq!(typename::<(u8, u16)>(), "std::pair<uint8_t,uint16_t>");
        assert_eq!(typename::<[u8; 4]>(), "std::array<uint8_t,4>");
        assert_eq!(typename::<*const u8>(), "const uint8_t*");
        assert_eq!(typename::<*mut u8>(), "uint8_t*");
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Sample {
        a: u32,
        b: String,
    }

    impl Reflector for Sample {
        const TYPE_NAME: &'static str = "Sample";

        fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
            vec![
                Box::new(Field::new(
                    "a",
                    0,
                    |sample: &Sample| &sample.a,
                    |sample: &mut Sample| &mut sample.a,
                )),
                Box::new(Field::new(
                    "b",
                    1,
                    |sample: &Sample| &sample.b,
                    |sample: &mut Sample| &mut sample.b,
                )),
            ]
        }
    }

    #[test]
    fn reflector_metadata_and_visiting() {
        assert_eq!(Sample::TYPE_NAME, "Sample");
        assert_eq!(Sample::local_member_count(), 2);
        assert_eq!(Sample::total_member_count(), 2);
        assert!(Sample::is_reflected());
        let members = Sample::members();
        assert_eq!(members[0].name(), "a");
        assert_eq!(members[0].index(), Some(0));
        assert_eq!(members[0].index_in_base(), None);
        assert!(!members[0].is_derived());
        assert_eq!(members[0].type_info(), TypeInfo::of::<u32>());

        struct Counter(usize);
        impl MemberVisitor<Sample> for Counter {
            fn visit(&mut self, _member: &dyn MemberOf<Sample>) {
                self.0 += 1;
            }
        }
        let mut counter = Counter(0);
        Sample::visit(&mut counter);
        assert_eq!(counter.0, 2);
    }

    #[test]
    fn reflected_variant_round_trip() {
        let sample = Sample {
            a: 7,
            b: "seven".to_string(),
        };
        let variant = to_variant_reflected(&sample, 200).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.index("a").unwrap().as_int64().unwrap(), 7);
        assert_eq!(object.index("b").unwrap().as_string().unwrap(), "seven");
        let mut restored = Sample {
            a: 0,
            b: String::new(),
        };
        from_variant_reflected(&variant, &mut restored, 200).unwrap();
        assert_eq!(restored, sample);
        assert_eq!(
            to_variant_reflected(&sample, 0).unwrap_err(),
            VariantError::RecursionDepthExceeded
        );
    }

    #[derive(Clone, Debug, PartialEq)]
    struct WithOptional {
        maybe: Optional<u32>,
        always: bool,
    }

    impl Reflector for WithOptional {
        const TYPE_NAME: &'static str = "WithOptional";

        fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
            vec![
                Box::new(OptionalField::new(
                    "maybe",
                    0,
                    |value: &WithOptional| &value.maybe,
                    |value: &mut WithOptional| &mut value.maybe,
                )),
                Box::new(Field::new(
                    "always",
                    1,
                    |value: &WithOptional| &value.always,
                    |value: &mut WithOptional| &mut value.always,
                )),
            ]
        }
    }

    #[test]
    fn invalid_optionals_are_skipped() {
        let empty = WithOptional {
            maybe: Optional::new(),
            always: true,
        };
        let variant = to_variant_reflected(&empty, 200).unwrap();
        assert!(!variant.get_object().unwrap().contains("maybe"));
        assert!(variant.get_object().unwrap().contains("always"));

        let full = WithOptional {
            maybe: Optional::from_value(5u32),
            always: false,
        };
        let variant = to_variant_reflected(&full, 200).unwrap();
        assert_eq!(
            variant.get_object().unwrap().index("maybe").unwrap().as_int64().unwrap(),
            5
        );
        let mut restored = WithOptional {
            maybe: Optional::new(),
            always: true,
        };
        from_variant_reflected(&variant, &mut restored, 200).unwrap();
        assert_eq!(restored, full);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Color {
        Red,
        Green,
    }

    impl EnumReflector for Color {
        const TYPE_NAME: &'static str = "Color";

        fn values() -> &'static [EnumValue] {
            static VALUES: [EnumValue; 2] =
                [EnumValue::new("Red", 0), EnumValue::new("Green", 1)];
            &VALUES
        }

        fn from_i64(value: i64) -> Option<Self> {
            match value {
                0 => Some(Color::Red),
                1 => Some(Color::Green),
                _ => None,
            }
        }

        fn to_i64(value: &Self) -> i64 {
            match value {
                Color::Red => 0,
                Color::Green => 1,
            }
        }
    }

    #[test]
    fn enum_reflection_matches_the_cpp_macro() {
        assert_eq!(Color::to_string(&Color::Red).unwrap(), "Red");
        assert_eq!(Color::to_fc_string(&Color::Green), "Green");
        assert_eq!(Color::from_int(1).unwrap(), Color::Green);
        assert_eq!(Color::from_string("Green").unwrap(), Color::Green);
        assert_eq!(Color::from_string("0").unwrap(), Color::Red);
        assert_eq!(
            Color::from_int(9).unwrap_err().message(),
            "Bad Cast: invalid index '9' in enum 'Color'"
        );
        assert_eq!(
            Color::from_string("nope").unwrap_err().message(),
            "Bad Cast: invalid name 'nope' in enum 'Color'"
        );
        assert_eq!(enum_to_variant(&Color::Green), Variant::String("Green".to_string()));
        assert_eq!(enum_from_variant::<Color>(&Variant::String("Red".to_string())).unwrap(), Color::Red);
        assert_eq!(enum_from_variant::<Color>(&Variant::Int64(1)).unwrap(), Color::Green);
        assert!(enum_from_variant::<Color>(&Variant::Array(Vec::new())).is_err());

        struct Names(Vec<&'static str>);
        impl EnumVisitor for Names {
            fn visit(&mut self, name: &'static str, _value: i64) {
                self.0.push(name);
            }
        }
        let mut names = Names(Vec::new());
        Color::visit(&mut names);
        assert_eq!(names.0, vec!["Red", "Green"]);
    }
}
