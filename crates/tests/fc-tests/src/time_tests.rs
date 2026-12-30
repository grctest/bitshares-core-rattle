//! Port of `libraries/fc/tests/time_test.cpp`.
//!
//! Boost suite `fc`, case `time_point_sec_test`: the ISO and non-delimited
//! ISO strings of `fc::time_point_sec` and its full ordering.
//!
//! `fc::time_point_sec` is [`fc_base::time::TimePointSec`].

use fc_base::time::TimePointSec;

#[test]
fn time_point_sec_test() {
    let tp0 = TimePointSec::new(0);
    assert_eq!(tp0.to_iso_string(), "1970-01-01T00:00:00");
    assert_eq!(tp0.to_non_delimited_iso_string(), "19700101T000000");

    let tp1 = TimePointSec::new(1);
    assert_eq!(tp1.to_iso_string(), "1970-01-01T00:00:01");
    assert_eq!(tp1.to_non_delimited_iso_string(), "19700101T000001");

    let tp256 = TimePointSec::new(0x100);
    assert_eq!(tp256.to_iso_string(), "1970-01-01T00:04:16");
    assert_eq!(tp256.to_non_delimited_iso_string(), "19700101T000416");

    let tp64k = TimePointSec::new(0x10000);
    assert_eq!(tp64k.to_iso_string(), "1970-01-01T18:12:16");
    assert_eq!(tp64k.to_non_delimited_iso_string(), "19700101T181216");

    let tp16m = TimePointSec::new(0x1000000);
    assert_eq!(tp16m.to_iso_string(), "1970-07-14T04:20:16");
    assert_eq!(tp16m.to_non_delimited_iso_string(), "19700714T042016");

    let tp2gm1 = TimePointSec::new(0x7fffffff);
    assert_eq!(tp2gm1.to_iso_string(), "2038-01-19T03:14:07");
    assert_eq!(tp2gm1.to_non_delimited_iso_string(), "20380119T031407");

    // The C++ guards these two on the Boost version; the port has one
    // implementation, so both are always checked.
    let tp2g = TimePointSec::new(0x80000000);
    assert_eq!(tp2g.to_iso_string(), "2038-01-19T03:14:08");
    assert_eq!(tp2g.to_non_delimited_iso_string(), "20380119T031408");

    let tp3g = TimePointSec::new(0xc0000000);
    assert_eq!(tp3g.to_iso_string(), "2072-01-28T16:51:12");
    assert_eq!(tp3g.to_non_delimited_iso_string(), "20720128T165112");

    assert_eq!(tp0, TimePointSec::default());

    // Every ordered pair of the C++ test, both ways.
    let ordered = [tp0, tp1, tp256, tp64k, tp16m, tp2gm1, tp2g, tp3g];
    for (i, left) in ordered.iter().enumerate() {
        for (j, right) in ordered.iter().enumerate() {
            assert_eq!(i == j, left == right, "{left:?} == {right:?}");
            assert_eq!(i < j, left < right, "{left:?} < {right:?}");
            assert_eq!(i > j, left > right, "{left:?} > {right:?}");
        }
    }
}
