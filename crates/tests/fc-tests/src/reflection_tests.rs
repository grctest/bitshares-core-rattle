//! Port of `libraries/fc/tests/reflection_tests.cpp`.
//!
//! Boost suite `fc_reflection`: `reflection_static_tests`,
//! `typelist_dispatch_test` and `reflection_get_test`.
//!
//! The C++ static_asserts are template metaprogramming; the port's typelist is
//! a runtime library over [`TypeInfo`](fc_base::reflect::TypeInfo), so the
//! same equalities are asserted at run time. `fc::reflector` is
//! [`fc_base::reflect::Reflector`] and `FC_REFLECT` is a hand-written impl.
//!
//! The C++ `char` member is a `u8` here: `Field` needs `ToVariant` and
//! `FromVariant` for the member type and the port has neither for `char`.

use fc_base::reflect::{
    from_variant_reflected, to_variant_reflected, typelist, Field, GetTypename, MemberOf,
    Reflector, TypeInfo,
};
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use std::any::TypeId;

#[derive(Debug)]
struct ReflectTestBase {
    x: i32,
    y: u8,
}

impl Default for ReflectTestBase {
    fn default() -> Self {
        ReflectTestBase { x: 1, y: b'a' }
    }
}

impl Reflector for ReflectTestBase {
    const TYPE_NAME: &'static str = "reflect_test_base";

    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![
            Box::new(Field::new("x", 0, |v: &ReflectTestBase| &v.x, |v: &mut ReflectTestBase| &mut v.x)),
            Box::new(Field::new("y", 1, |v: &ReflectTestBase| &v.y, |v: &mut ReflectTestBase| &mut v.y)),
        ]
    }
}

#[derive(Debug)]
struct ReflectTestDerived {
    base: ReflectTestBase,
    z: f64,
}

impl Default for ReflectTestDerived {
    fn default() -> Self {
        ReflectTestDerived {
            base: ReflectTestBase::default(),
            z: 3.14,
        }
    }
}

impl Reflector for ReflectTestDerived {
    const TYPE_NAME: &'static str = "reflect_test_derived";

    fn inherited_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![
            Box::new(Field::inherited("x", 0, |v: &ReflectTestDerived| &v.base.x, |v: &mut ReflectTestDerived| &mut v.base.x)),
            Box::new(Field::inherited("y", 1, |v: &ReflectTestDerived| &v.base.y, |v: &mut ReflectTestDerived| &mut v.base.y)),
        ]
    }

    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![Box::new(Field::new("z", 0, |v: &ReflectTestDerived| &v.z, |v: &mut ReflectTestDerived| &mut v.z))]
    }

    fn base_classes() -> Vec<TypeInfo> {
        vec![TypeInfo::of::<ReflectTestBase>()]
    }
}

#[derive(Debug)]
struct ReflectLayer1 {
    b: ReflectTestBase,
    n: i32,
}

impl Default for ReflectLayer1 {
    fn default() -> Self {
        ReflectLayer1 {
            b: ReflectTestBase::default(),
            n: 0,
        }
    }
}

impl Reflector for ReflectLayer1 {
    const TYPE_NAME: &'static str = "reflect_layer_1";

    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![
            Box::new(Field::new("b", 0, |v: &ReflectLayer1| &v.b, |v: &mut ReflectLayer1| &mut v.b)),
            Box::new(Field::new("n", 1, |v: &ReflectLayer1| &v.n, |v: &mut ReflectLayer1| &mut v.n)),
        ]
    }
}

#[derive(Debug)]
struct ReflectLayer2 {
    l1: ReflectLayer1,
    d: ReflectTestDerived,
}

impl Default for ReflectLayer2 {
    fn default() -> Self {
        ReflectLayer2 {
            l1: ReflectLayer1::default(),
            d: ReflectTestDerived::default(),
        }
    }
}

impl Reflector for ReflectLayer2 {
    const TYPE_NAME: &'static str = "reflect_layer_2";

    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![
            Box::new(Field::new("l1", 0, |v: &ReflectLayer2| &v.l1, |v: &mut ReflectLayer2| &mut v.l1)),
            Box::new(Field::new("d", 1, |v: &ReflectLayer2| &v.d, |v: &mut ReflectLayer2| &mut v.d)),
        ]
    }
}

#[derive(Debug)]
struct ReflectLayer3 {
    l2: ReflectLayer2,
    i: i32,
}

impl Default for ReflectLayer3 {
    fn default() -> Self {
        ReflectLayer3 {
            l2: ReflectLayer2::default(),
            i: 0,
        }
    }
}

impl Reflector for ReflectLayer3 {
    const TYPE_NAME: &'static str = "reflect_layer_3";

    fn native_members() -> Vec<Box<dyn MemberOf<Self>>> {
        vec![
            Box::new(Field::new("l2", 0, |v: &ReflectLayer3| &v.l2, |v: &mut ReflectLayer3| &mut v.l2)),
            Box::new(Field::new("i", 1, |v: &ReflectLayer3| &v.i, |v: &mut ReflectLayer3| &mut v.i)),
        ]
    }
}

#[test]
fn reflection_static_tests() {
    // These are all compile-time tests in C++, nothing actually happens there
    // at runtime; each static_assert is an assert_eq! here.
    assert_eq!(ReflectTestBase::members().len(), 2);
    assert_eq!(ReflectTestDerived::members().len(), 3);
    assert!(ReflectTestDerived::members()[0].is_derived());
    // The C++ also checks that the field_container of member 0 is
    // reflect_test_base; the port's MemberOf has no field_container.
    assert!(ReflectTestDerived::members()[1].is_derived());
    assert!(!ReflectTestDerived::members()[2].is_derived());

    // typelist::slice over list<int, bool, char>.
    type Ibc = (i32, bool, char);
    assert_eq!(typelist::slice::<Ibc>(0, 1), vec![TypeInfo::of::<i32>()]);
    assert_eq!(
        typelist::slice::<Ibc>(0, 2),
        vec![TypeInfo::of::<i32>(), TypeInfo::of::<bool>()]
    );
    assert_eq!(
        typelist::slice::<Ibc>(0, 3),
        vec![TypeInfo::of::<i32>(), TypeInfo::of::<bool>(), TypeInfo::of::<char>()]
    );
    assert_eq!(
        typelist::slice::<Ibc>(1, 3),
        vec![TypeInfo::of::<bool>(), TypeInfo::of::<char>()]
    );
    assert_eq!(typelist::slice::<Ibc>(2, 3), vec![TypeInfo::of::<char>()]);
    assert_eq!(typelist::slice::<Ibc>(1, 2), vec![TypeInfo::of::<bool>()]);
    // slice<list, 1> uses the default end = length.
    assert_eq!(
        typelist::slice::<Ibc>(1, 3),
        vec![TypeInfo::of::<bool>(), TypeInfo::of::<char>()]
    );

    // typelist::make_sequence.
    assert_eq!(typelist::make_sequence(0), Vec::<usize>::new());
    assert_eq!(typelist::make_sequence(1), vec![0]);
    assert_eq!(typelist::make_sequence(2), vec![0, 1]);
    assert_eq!(typelist::make_sequence(3), vec![0, 1, 2]);

    // typelist::zip.
    assert_eq!(typelist::zip::<(), ()>(), Vec::<(TypeInfo, TypeInfo)>::new());
    assert_eq!(
        typelist::zip::<(bool,), (char,)>(),
        vec![(TypeInfo::of::<bool>(), TypeInfo::of::<char>())]
    );
    assert_eq!(
        typelist::zip::<(i32, bool), (char, f64)>(),
        vec![
            (TypeInfo::of::<i32>(), TypeInfo::of::<char>()),
            (TypeInfo::of::<bool>(), TypeInfo::of::<f64>()),
        ]
    );

    // typelist::index.
    assert_eq!(typelist::index::<()>(), Vec::<(usize, TypeInfo)>::new());
    assert_eq!(
        typelist::index::<(i32, bool, char, f64)>(),
        vec![
            (0, TypeInfo::of::<i32>()),
            (1, TypeInfo::of::<bool>()),
            (2, TypeInfo::of::<char>()),
            (3, TypeInfo::of::<f64>()),
        ]
    );
}

#[test]
fn typelist_dispatch_test() {
    type List = (f32, bool, char);

    // The C++ callable receives wrapper<T> and calls get_typename<T>::name().
    // dispatch hands out a TypeInfo, so the name is recovered from its TypeId.
    let mut get_name = |info: TypeInfo| -> String {
        if info.type_id == TypeId::of::<f32>() {
            <f32 as GetTypename>::name()
        } else if info.type_id == TypeId::of::<bool>() {
            <bool as GetTypename>::name()
        } else if info.type_id == TypeId::of::<char>() {
            <char as GetTypename>::name()
        } else {
            "unknown".to_string()
        }
    };
    let list = <List as typelist::TypeList>::types();
    assert_eq!(
        typelist::dispatch(&list, 0, &mut get_name).unwrap(),
        "float"
    );
    assert_eq!(
        typelist::dispatch(&list, 1, &mut get_name).unwrap(),
        "bool"
    );
    assert_eq!(
        typelist::dispatch(&list, 2, &mut get_name).unwrap(),
        "char"
    );
}

#[test]
fn reflection_get_test() {
    let mut derived = ReflectTestDerived::default();

    {
        // reflect_test_base& base = derived;
        let base = &mut derived.base;
        let base_members = ReflectTestBase::members();

        assert_eq!(base_members[0].get(base).downcast_ref::<i32>(), Some(&1));
        assert_eq!(base_members[1].get(base).downcast_ref::<u8>(), Some(&b'a'));

        *base_members[0].get_mut(base).downcast_mut::<i32>().unwrap() = 5;
        *base_members[1].get_mut(base).downcast_mut::<u8>().unwrap() = b'q';

        assert_eq!(base_members[0].get(base).downcast_ref::<i32>(), Some(&5));
        assert_eq!(base_members[1].get(base).downcast_ref::<u8>(), Some(&b'q'));
    }

    let derived_members = ReflectTestDerived::members();
    assert_eq!(derived_members[0].get(&derived).downcast_ref::<i32>(), Some(&5));
    assert_eq!(derived_members[1].get(&derived).downcast_ref::<u8>(), Some(&b'q'));
    assert_eq!(derived_members[2].get(&derived).downcast_ref::<f64>(), Some(&3.14));

    *derived_members[1]
        .get_mut(&mut derived)
        .downcast_mut::<u8>()
        .unwrap() = b'X';

    assert_eq!(
        ReflectTestBase::members()[1]
            .get(&derived.base)
            .downcast_ref::<u8>(),
        Some(&b'X')
    );

    // reflector<reflect_layer_3>::members::at<0>::reflector::members::at<0>
    //   ::reflector::members::at<1>::get(l3.l2.l1.b) == 'a'
    let l3 = ReflectLayer3::default();
    let l2 = ReflectLayer3::members()[0]
        .get(&l3)
        .downcast_ref::<ReflectLayer2>()
        .unwrap();
    let l1 = ReflectLayer2::members()[0]
        .get(l2)
        .downcast_ref::<ReflectLayer1>()
        .unwrap();
    let b = ReflectLayer1::members()[0]
        .get(l1)
        .downcast_ref::<ReflectTestBase>()
        .unwrap();
    assert_eq!(ReflectTestBase::members()[1].get(b).downcast_ref::<u8>(), Some(&b'a'));

    // ... layer_3.members.at<0>::reflector::members.at<1>::reflector
    //   ::members.at<1>::get(l3.l2.d) == 'a'
    let d = ReflectLayer2::members()[1]
        .get(l2)
        .downcast_ref::<ReflectTestDerived>()
        .unwrap();
    assert_eq!(
        ReflectTestDerived::members()[1].get(d).downcast_ref::<u8>(),
        Some(&b'a')
    );
    // ... and at<2> is z == 3.14
    assert_eq!(
        ReflectTestDerived::members()[2].get(d).downcast_ref::<f64>(),
        Some(&3.14)
    );
}

// FC_REFLECT also defines the variant conversion in C++; Field needs the same
// bound on its member type here, so each reflected test type gets both.
macro_rules! impl_reflected_variant {
    ($ty:ty) => {
        impl ToVariant for $ty {
            fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
                to_variant_reflected(self, max_depth)
            }
        }

        impl FromVariant for $ty {
            fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
                let mut out = <$ty>::default();
                from_variant_reflected(value, &mut out, max_depth)?;
                Ok(out)
            }
        }
    };
}

impl_reflected_variant!(ReflectTestBase);
impl_reflected_variant!(ReflectTestDerived);
impl_reflected_variant!(ReflectLayer1);
impl_reflected_variant!(ReflectLayer2);
impl_reflected_variant!(ReflectLayer3);
