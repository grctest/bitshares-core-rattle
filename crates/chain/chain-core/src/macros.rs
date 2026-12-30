//! Macros shared by the object modules.
//!
//! They write the boilerplate that the C++ gets from `FC_REFLECT_DERIVED` and
//! `GRAPHENE_IMPLEMENT_EXTERNAL_SERIALIZATION`: the object struct, its default,
//! the [`Object`](crate::prelude::Object) impl, and the `fc::raw` and
//! `fc::variant` conversions in reflection order.

/// The default of one field: an explicit initializer, or `Default::default()`
/// (which is what a C++ member without an initializer gets).
#[macro_export]
macro_rules! chain_field_default {
    () => {
        std::default::Default::default()
    };
    ($value:expr) => {
        $value
    };
}

/// Declare a database object: a struct with an `ObjectBase`, its id kind, and
/// all four serialization traits.
///
/// ```ignore
/// chain_object! {
///     /// `block_summary_object`
///     pub struct BlockSummaryObject: BlockSummaryKind {
///         block_id: BlockIdType,
///     }
/// }
/// ```
///
/// The field list is in the C++ reflection order, which is the wire order. A
/// field may give its C++ default initializer after `=`. `#[derive]`d
/// `PartialEq` can be suppressed with the leading `no_eq` marker when a field
/// type has none (such as `SignedTransaction`).
///
/// A second `cache { .. }` field list declares members that the C++ keeps in
/// the object but does not reflect (such as `custom_authority_object`'s
/// `predicate_cache`): they take part in the struct, `Default`, `Clone`,
/// `Debug` and equality, but not in the packed or variant forms.
#[macro_export]
macro_rules! chain_object {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident : $kind:ty {
            $($fields:tt)*
        }
    ) => {
        $crate::chain_object!(@impl [PartialEq] $(#[$meta])* $vis struct $name : $kind { $($fields)* } cache { });
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident : $kind:ty {
            $($fields:tt)*
        }
        cache {
            $($cache_fields:tt)*
        }
    ) => {
        $crate::chain_object!(@impl [PartialEq] $(#[$meta])* $vis struct $name : $kind { $($fields)* } cache { $($cache_fields)* });
    };
    (
        no_eq
        $(#[$meta:meta])*
        $vis:vis struct $name:ident : $kind:ty {
            $($fields:tt)*
        }
    ) => {
        $crate::chain_object!(@impl [] $(#[$meta])* $vis struct $name : $kind { $($fields)* } cache { });
    };
    (
        no_eq
        $(#[$meta:meta])*
        $vis:vis struct $name:ident : $kind:ty {
            $($fields:tt)*
        }
        cache {
            $($cache_fields:tt)*
        }
    ) => {
        $crate::chain_object!(@impl [] $(#[$meta])* $vis struct $name : $kind { $($fields)* } cache { $($cache_fields)* });
    };
    (
        @impl [$($eq:ident),*]
        $(#[$meta:meta])*
        $vis:vis struct $name:ident : $kind:ty {
            $(
                $(#[$field_meta:meta])*
                $field:ident : $field_ty:ty $(= $field_default:expr)?
            ),* $(,)?
        }
        cache {
            $(
                $(#[$cache_meta:meta])*
                $cache_field:ident : $cache_ty:ty $(= $cache_default:expr)?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug $(, $eq)*)]
        $vis struct $name {
            /// The `graphene::db::object` state: the object id.
            pub base: $crate::prelude::ObjectBase,
            $(
                $(#[$field_meta])*
                pub $field: $field_ty,
            )*
            $(
                $(#[$cache_meta])*
                pub $cache_field: $cache_ty,
            )*
        }

        impl std::default::Default for $name {
            fn default() -> Self {
                Self {
                    base: $crate::prelude::ObjectBase::new(
                        <$kind as $crate::prelude::ObjectIdKind>::SPACE,
                        <$kind as $crate::prelude::ObjectIdKind>::TYPE,
                    ),
                    $(
                        $field: $crate::chain_field_default!($($field_default)?),
                    )*
                    $(
                        $cache_field: $crate::chain_field_default!($($cache_default)?),
                    )*
                }
            }
        }

        $crate::prelude::impl_object!($name);

        impl $crate::prelude::AbstractObject for $name {
            type IdKind = $kind;
        }

        impl $crate::prelude::Pack for $name {
            fn pack<W: ::std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), $crate::prelude::PackError> {
                let child = $crate::prelude::check_depth(depth)?;
                $crate::prelude::Pack::pack(&self.base.id, stream, child)?;
                $(
                    $crate::prelude::Pack::pack(&self.$field, stream, child)?;
                )*
                std::result::Result::Ok(())
            }
        }

        impl $crate::prelude::Unpack for $name {
            fn unpack<R: ::std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::PackError> {
                let child = $crate::prelude::check_depth(depth)?;
                let mut value = <Self as std::default::Default>::default();
                value.base.id = $crate::prelude::Unpack::unpack(stream, child)?;
                $(
                    value.$field = $crate::prelude::Unpack::unpack(stream, child)?;
                )*
                std::result::Result::Ok(value)
            }
        }

        impl $crate::prelude::ToVariant for $name {
            fn to_variant(
                &self,
                max_depth: u32,
            ) -> std::result::Result<$crate::prelude::Variant, $crate::prelude::VariantError> {
                $crate::prelude::check_max_depth(max_depth)?;
                let child = max_depth - 1;
                let mut object = $crate::prelude::MutableVariantObject::new();
                object.set("id", $crate::prelude::ToVariant::to_variant(&self.base.id, child)?);
                $(
                    object.set(
                        stringify!($field),
                        $crate::prelude::ToVariant::to_variant(&self.$field, child)?,
                    );
                )*
                std::result::Result::Ok(object.as_variant())
            }
        }

        impl $crate::prelude::FromVariant for $name {
            fn from_variant(
                value: &$crate::prelude::Variant,
                max_depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::VariantError> {
                $crate::prelude::check_max_depth(max_depth)?;
                let child = max_depth - 1;
                let object = value.get_object()?;
                let mut result = <Self as std::default::Default>::default();
                if let std::option::Option::Some(id) = object.get("id") {
                    result.base.id = $crate::prelude::FromVariant::from_variant(id, child)?;
                }
                $(
                    if let std::option::Option::Some(field) = object.get(stringify!($field)) {
                        result.$field = $crate::prelude::FromVariant::from_variant(field, child)?;
                    }
                )*
                std::result::Result::Ok(result)
            }
        }
    };
}

/// Declare a reflected value struct (not a database object): fields, default,
/// and all four serialization traits, exactly like [`chain_object`] without the
/// `ObjectBase` and the [`Object`](crate::prelude::Object) impl.
#[macro_export]
macro_rules! chain_struct {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($fields:tt)*
        }
    ) => {
        $crate::chain_struct!(@impl [PartialEq] $(#[$meta])* $vis struct $name { $($fields)* });
    };
    (
        no_eq
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($fields:tt)*
        }
    ) => {
        $crate::chain_struct!(@impl [] $(#[$meta])* $vis struct $name { $($fields)* });
    };
    (
        eq
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($fields:tt)*
        }
    ) => {
        $crate::chain_struct!(@impl [PartialEq, Eq] $(#[$meta])* $vis struct $name { $($fields)* });
    };
    (
        @impl [$($eq:ident),*]
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $field:ident : $field_ty:ty $(= $field_default:expr)?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug $(, $eq)*)]
        $vis struct $name {
            $(
                $(#[$field_meta])*
                pub $field: $field_ty,
            )*
        }

        impl std::default::Default for $name {
            fn default() -> Self {
                Self {
                    $(
                        $field: $crate::chain_field_default!($($field_default)?),
                    )*
                }
            }
        }

        impl $crate::prelude::Pack for $name {
            fn pack<W: ::std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), $crate::prelude::PackError> {
                let child = $crate::prelude::check_depth(depth)?;
                let _ = (&stream, child);
                $(
                    $crate::prelude::Pack::pack(&self.$field, stream, child)?;
                )*
                std::result::Result::Ok(())
            }
        }

        impl $crate::prelude::Unpack for $name {
            fn unpack<R: ::std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::PackError> {
                let child = $crate::prelude::check_depth(depth)?;
                let _ = (&stream, child);
                std::result::Result::Ok(Self {
                    $(
                        $field: $crate::prelude::Unpack::unpack(stream, child)?,
                    )*
                })
            }
        }

        impl $crate::prelude::ToVariant for $name {
            fn to_variant(
                &self,
                max_depth: u32,
            ) -> std::result::Result<$crate::prelude::Variant, $crate::prelude::VariantError> {
                $crate::prelude::check_max_depth(max_depth)?;
                let child = max_depth - 1;
                #[allow(unused_mut)]
                let mut object = $crate::prelude::MutableVariantObject::new();
                $(
                    object.set(
                        stringify!($field),
                        $crate::prelude::ToVariant::to_variant(&self.$field, child)?,
                    );
                )*
                std::result::Result::Ok(object.as_variant())
            }
        }

        impl $crate::prelude::FromVariant for $name {
            fn from_variant(
                value: &$crate::prelude::Variant,
                max_depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::VariantError> {
                $crate::prelude::check_max_depth(max_depth)?;
                let child = max_depth - 1;
                let object = value.get_object()?;
                let mut result = <Self as std::default::Default>::default();
                $(
                    if let std::option::Option::Some(field) = object.get(stringify!($field)) {
                        result.$field = $crate::prelude::FromVariant::from_variant(field, child)?;
                    }
                )*
                std::result::Result::Ok(result)
            }
        }
    };
}

/// Declare one boost-style index: a marker type implementing
/// [`IndexSpec`](crate::prelude::IndexSpec).
///
/// ```ignore
/// index_spec!(ByName, AccountObject, String, OrderedUnique, "by_name", |o| o.name.clone());
/// ```
#[macro_export]
macro_rules! index_spec {
    (
        $(#[$meta:meta])*
        $name:ident for $object:ty: $key:ty, $kind:ident, $index_name:literal, |$value:ident| $extract:expr
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $name;

        impl $crate::prelude::IndexSpec<$object> for $name {
            type Key = $key;
            const NAME: &'static str = $index_name;
            const KIND: $crate::prelude::IndexKind = $crate::prelude::IndexKind::$kind;

            fn extract($value: &$object) -> $key {
                $extract
            }
        }
    };
}

/// Declare a C++-style reflected enum: `fc::raw` packs it as an `int64_t`, and
/// `fc::variant` writes the enumerator name (and reads a name or an integer).
///
/// ```ignore
/// chain_enum! {
///     pub enum TicketStatus {
///         Charging = 0 => "charging",
///         Stable = 1 => "stable",
///     }
/// }
/// ```
///
/// Every variant gives its C++ numeric value. The first variant is the
/// default, like a C++ enum's zero value.
#[macro_export]
macro_rules! chain_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident = $variant_value:expr => $variant_name:literal
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        $vis enum $name {
            $(
                $(#[$variant_meta])*
                $variant,
            )*
        }

        impl $name {
            /// Every enumerator, in declaration order.
            pub const ALL: &'static [$name] = &[ $($name::$variant,)* ];

            /// The enumerator's numeric value.
            pub fn as_u8(self) -> u8 {
                match self {
                    $( $name::$variant => $variant_value as u8, )*
                }
            }

            /// A known enumerator for a raw value.
            pub fn from_u8(value: u8) -> std::option::Option<$name> {
                match value {
                    $( x if x == $variant_value as u8 => std::option::Option::Some($name::$variant), )*
                    _ => std::option::Option::None,
                }
            }

            /// The name that `FC_REFLECT_ENUM` gives this value.
            pub fn name(self) -> &'static str {
                match self {
                    $( $name::$variant => $variant_name, )*
                }
            }

            /// Parse a reflected name.
            pub fn from_name(name: &str) -> std::option::Option<$name> {
                match name {
                    $( $variant_name => std::option::Option::Some($name::$variant), )*
                    _ => std::option::Option::None,
                }
            }
        }

        impl std::default::Default for $name {
            fn default() -> Self {
                $name::ALL[0]
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }

        impl $crate::prelude::Pack for $name {
            fn pack<W: ::std::io::Write + ?Sized>(
                &self,
                stream: &mut W,
                depth: u32,
            ) -> std::result::Result<(), $crate::prelude::PackError> {
                $crate::prelude::Pack::pack(&(self.as_u8() as i64), stream, depth)
            }
        }

        impl $crate::prelude::Unpack for $name {
            fn unpack<R: ::std::io::Read + ?Sized>(
                stream: &mut R,
                depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::PackError> {
                let raw = <i64 as $crate::prelude::Unpack>::unpack(stream, depth)?;
                if raw < 0 || raw > u8::MAX as i64 {
                    return std::result::Result::Err($crate::prelude::PackError::UnknownWhich(raw as u64));
                }
                $name::from_u8(raw as u8)
                    .ok_or($crate::prelude::PackError::UnknownWhich(raw as u64))
            }
        }

        impl $crate::prelude::ToVariant for $name {
            fn to_variant(
                &self,
                _max_depth: u32,
            ) -> std::result::Result<$crate::prelude::Variant, $crate::prelude::VariantError> {
                std::result::Result::Ok($crate::prelude::Variant::String(self.name().to_string()))
            }
        }

        impl $crate::prelude::FromVariant for $name {
            fn from_variant(
                value: &$crate::prelude::Variant,
                _max_depth: u32,
            ) -> std::result::Result<Self, $crate::prelude::VariantError> {
                if let std::result::Result::Ok(text) = value.as_string() {
                    return $name::from_name(&text).ok_or($crate::prelude::VariantError::BadCast {
                        from: $crate::prelude::VariantType::String,
                        to: stringify!($name),
                    });
                }
                let raw = value.as_int64()?;
                $name::from_u8(raw as u8).ok_or($crate::prelude::VariantError::BadCast {
                    from: value.get_type(),
                    to: stringify!($name),
                })
            }
        }
    };
}

/// Implement [`ChainOperationFee`](crate::evaluator::ChainOperationFee) for an
/// operation whose `calculate_fee` returns `Result<fc::safe<int64_t>, ..>`.
#[macro_export]
macro_rules! chain_op_fee_safe {
    ($op:ty, $tag:expr, $params:ty) => {
        impl $crate::evaluator::ChainOperationFee for $op {
            type Params = $params;
            const OPERATION_TAG: u64 = $tag;

            fn calculate(
                &self,
                params: &Self::Params,
            ) -> std::result::Result<
                $crate::helpers::ShareType,
                fc_base::exception::Exception,
            > {
                self.calculate_fee(params).map(|fee| fee.get())
            }
        }
    };
}

/// Like [`chain_op_fee_safe`], for a `calculate_fee` that returns a plain
/// `Result<share_type, ..>` where `share_type` is already the 64-bit value.
#[macro_export]
macro_rules! chain_op_fee_result {
    ($op:ty, $tag:expr, $params:ty) => {
        impl $crate::evaluator::ChainOperationFee for $op {
            type Params = $params;
            const OPERATION_TAG: u64 = $tag;

            fn calculate(
                &self,
                params: &Self::Params,
            ) -> std::result::Result<
                $crate::helpers::ShareType,
                fc_base::exception::Exception,
            > {
                self.calculate_fee(params)
            }
        }
    };
}

/// Like [`chain_op_fee_safe`], for a `calculate_fee` that returns the value
/// directly.
#[macro_export]
macro_rules! chain_op_fee_value {
    ($op:ty, $tag:expr, $params:ty) => {
        impl $crate::evaluator::ChainOperationFee for $op {
            type Params = $params;
            const OPERATION_TAG: u64 = $tag;

            fn calculate(
                &self,
                _params: &Self::Params,
            ) -> std::result::Result<
                $crate::helpers::ShareType,
                fc_base::exception::Exception,
            > {
                std::result::Result::Ok(self.calculate_fee(_params))
            }
        }
    };
}

/// Like [`chain_op_fee_safe`], for an operation that has no `calculate_fee`
/// of its own: the C++ `base_operation` default returns the parameter's fee.
#[macro_export]
macro_rules! chain_op_fee_default {
    ($op:ty, $tag:expr, $params:ty) => {
        impl $crate::evaluator::ChainOperationFee for $op {
            type Params = $params;
            const OPERATION_TAG: u64 = $tag;

            fn calculate(
                &self,
                params: &Self::Params,
            ) -> std::result::Result<
                $crate::helpers::ShareType,
                fc_base::exception::Exception,
            > {
                std::result::Result::Ok(params.fee as i64)
            }
        }
    };
}
