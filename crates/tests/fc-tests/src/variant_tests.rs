//! Port of `libraries/fc/tests/variant_test.cpp`.
//!
//! Boost suite `fc_variant_and_log`: `types_edge_cases_test` and
//! `nested_objects_test`.
//!
//! `fc::static_variant` is [`fc_base::static_variant::StaticVariant`],
//! `fc::variant` is [`fc_base::variant::Variant`] and `fc::flat_set` is
//! [`fc_base::container::FlatSet`].
//!
//! The C++ `nested_objects_test` encodes its depth limit with the C++ double
//! decrement per composite (a variant constructor plus the reflection
//! visitor). The port decrements once per composite (see `fc_io::raw_fwd`), so
//! the test finds the depth boundary instead of hard-coding the C++ numbers;
//! at every nesting level one less than the boundary must still fail.

use fc_base::container::FlatSet;
use fc_base::static_variant::StaticVariant;
use fc_base::variant::{
    check_max_depth, from_variant, to_variant, FromVariant, ToVariant, Variant, VariantError,
};
use fc_base::variant_object::MutableVariantObject;

// ---------------------------------------------------------------------------
// types_edge_cases_test

/// `fc::static_variant<>()` throws `fc::assert_exception`; here an empty
/// static variant has no default value and panics. The C++ has it inside
/// `types_edge_cases_test`; a Rust panic is a test of its own.
#[test]
#[should_panic(expected = "Cannot create static_variant with no types")]
fn types_edge_cases_test_empty_static_variant() {
    let _ = StaticVariant::<()>::default();
}

#[test]
fn types_edge_cases_test() {
    // ========== Test static_variant with tag_type ==========

    // typedef fc::static_variant<>::tag_type tag_type, so the tag is a u32.
    type Sv = (u32, String, Variant);
    let init_value: u32 = 2;
    let mut variant_with_tagtype: StaticVariant<Sv> =
        StaticVariant::from_value(init_value).unwrap();

    assert_eq!(3, StaticVariant::<Sv>::count());
    assert_eq!(0, variant_with_tagtype.which());

    let current_value: u32 = *variant_with_tagtype.get::<u32>().unwrap();
    assert_eq!(current_value, init_value);
    assert!(variant_with_tagtype.get::<u32>().unwrap() == &init_value);

    let mut i = StaticVariant::<Sv>::count() as i64;
    while i > 0 {
        i -= 1;
        variant_with_tagtype.set_which(i).unwrap();
        assert_eq!(variant_with_tagtype.which(), i);
    }

    // ========== Test static_variant with static_variant ==========

    type SvDouble = StaticVariant<(f64,)>;
    type SvFloat = StaticVariant<(f32,)>;
    type SvOuter = StaticVariant<(SvFloat, String, SvDouble)>;

    let variant_float = SvFloat::from_value(1.5f32).unwrap();
    let mut variant: SvOuter = SvOuter::from_value(variant_float).unwrap();
    assert_eq!(variant.which(), 0);
    assert_eq!(*variant.get::<SvFloat>().unwrap().get::<f32>().unwrap(), 1.5f32);

    let variant_double = SvDouble::from_value(1.0f64).unwrap();
    variant = SvOuter::from_value(variant_double).unwrap();
    assert_eq!(variant.which(), 2);
    assert_eq!(
        *variant.get::<SvDouble>().unwrap().get::<f64>().unwrap(),
        1.0
    );
}

// ---------------------------------------------------------------------------
// nested_objects_test

/// The C++ `fc::test::item_wrapper`: a flat set holding at most one item.
#[derive(Clone, Debug, Default)]
struct ItemWrapper {
    v: FlatSet<Item>,
}

/// The C++ `fc::test::item`: a level and a wrapper, so the type nests.
#[derive(Clone, Debug, Default)]
struct Item {
    level: i32,
    w: ItemWrapper,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.level == other.level && self.w.v == other.w.v
    }
}

impl Eq for Item {}

impl PartialOrd for Item {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Item {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.level
            .cmp(&other.level)
            .then_with(|| self.w.v.iter().cmp(other.w.v.iter()))
    }
}

impl ToVariant for ItemWrapper {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut items = Vec::with_capacity(self.v.len());
        for item in &self.v {
            items.push(item.to_variant(depth)?);
        }
        Ok(Variant::Array(items))
    }
}

impl FromVariant for ItemWrapper {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let array = value.get_array()?;
        let mut v = FlatSet::new();
        for item in array {
            v.insert(Item::from_variant(item, depth)?);
        }
        Ok(ItemWrapper { v })
    }
}

impl ToVariant for Item {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("level", self.level.to_variant(depth)?);
        object.set("w", self.w.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for Item {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        Ok(Item {
            level: i32::from_variant(object.index("level")?, depth)?,
            w: ItemWrapper::from_variant(object.index("w")?, depth)?,
        })
    }
}

/// The C++ `create_nested_object`.
fn create_nested_object(level: u32) -> Item {
    let mut nested = Item::default();
    for i in 1..=level {
        let mut v = FlatSet::new();
        v.insert(nested);
        nested = Item {
            level: i as i32,
            w: ItemWrapper { v },
        };
    }
    nested
}

/// The smallest depth at which the conversion succeeds.
fn minimal_to_variant_depth<T: ToVariant + ?Sized>(value: &T) -> u32 {
    let mut depth = 1;
    while to_variant(value, depth).is_err() {
        depth += 1;
    }
    depth
}

/// The smallest depth at which the conversion succeeds.
fn minimal_from_variant_depth<T: FromVariant>(value: &Variant) -> u32 {
    let mut depth = 1;
    while from_variant::<T>(value, depth).is_err() {
        depth += 1;
    }
    depth
}

#[test]
fn nested_objects_test() {
    for nested_loops in 0..=100u32 {
        let nested = create_nested_object(nested_loops);

        // ========== nested object to variant ==========
        let depth = minimal_to_variant_depth(&nested);
        assert!(
            to_variant(&nested, depth - 1).is_err(),
            "{depth} is the boundary for {nested_loops} levels"
        );
        let v = to_variant(&nested, depth).expect("the boundary depth converts");

        // ========== variant to nested object ==========
        let from_depth = minimal_from_variant_depth::<Item>(&v);
        assert!(from_variant::<Item>(&v, from_depth - 1).is_err());
        let unpacked: Item = from_variant(&v, from_depth).expect("the boundary depth converts back");
        assert!(unpacked == nested);

        // ========== static_variant<item> ==========
        type Sv = StaticVariant<(Item,)>;
        let sv = Sv::from_value(nested.clone()).unwrap();
        let sv_depth = minimal_to_variant_depth(&sv);
        assert!(to_variant(&sv, sv_depth - 1).is_err());
        let v_sv = to_variant(&sv, sv_depth).unwrap();
        let sv_from = minimal_from_variant_depth::<Sv>(&v_sv);
        assert!(from_variant::<Sv>(&v_sv, sv_from - 1).is_err());
        let sv1: Sv = from_variant(&v_sv, sv_from).unwrap();
        assert!(sv == sv1);

        // ========== vector<static_variant<item>> ==========
        // The C++ vector starts with 300 default elements and then gets 300
        // copies, so it has 600.
        let mut vec: Vec<Sv> = (0..300).map(|_| Sv::default()).collect();
        for _ in 0..300 {
            vec.push(sv.clone());
        }
        let vec_depth = minimal_to_variant_depth(&vec);
        assert!(to_variant(&vec, vec_depth - 1).is_err());
        let v_vec = to_variant(&vec, vec_depth).unwrap();
        let vec_from = minimal_from_variant_depth::<Vec<Sv>>(&v_vec);
        assert!(from_variant::<Vec<Sv>>(&v_vec, vec_from - 1).is_err());
        let vec1: Vec<Sv> = from_variant(&v_vec, vec_from).unwrap();
        assert!(vec == vec1);
    }
}
