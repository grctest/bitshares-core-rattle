//! Port of `tests/tests/basic_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( basic_tests, database_fixture )`.
//! Most cases need no chain state, but they run inside the fixture, so the
//! port builds one too (a fixture is cheap and keeps the C++ shape).
//!
//! Deliberate differences, all forced by the Rust port:
//!
//! - `std::mt19937_64` seeded from the clock is [`TestRng`] with a fixed seed:
//!   the case only checks invariants, and a fixed seed makes a failure
//!   reproducible.
//! - `exceptions` constructs the generated per-code exception value
//!   (`chain-types::exceptions`) and matches it, where the C++ throws and
//!   catches the class.

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, Variant};
use parity_vectors::{check, check_eq, fail, require_throw};
use protocol::asset::asset::{
    Asset, Price, PriceFeed, Ratio, div_price_ratio, mul_asset_price, mul_price_ratio,
};
use protocol::auth::account::is_valid_name;
use protocol::core::block::SignedBlock;
use protocol::core::transaction::{ProcessedTransaction, SignedTransaction, Transaction};
use protocol::types::config::MAX_SHARE_SUPPLY;
use protocol::types::hash_types::{ChecksumType, DigestType};
use protocol::types::object_id::{ObjectIdKind, ObjectIdType, TypedObjectId};

use chain_core::asset::{AssetBitassetDataObject, AssetObject};

use crate::helpers::TestRng;
use crate::test_setup::fixture_for;

/// `basic_tests/valid_name_test`: account names are RFC-1035 compliant.
#[test]
fn valid_name_test() {
    check!(is_valid_name("a"));
    check!(!is_valid_name("A"));
    check!(!is_valid_name("0"));
    check!(!is_valid_name("."));
    check!(!is_valid_name("-"));

    check!(is_valid_name("aa"));
    check!(!is_valid_name("aA"));
    check!(is_valid_name("a0"));
    check!(!is_valid_name("a."));
    check!(!is_valid_name("a-"));

    check!(is_valid_name("aaa"));
    check!(!is_valid_name("aAa"));
    check!(is_valid_name("a0a"));
    check!(is_valid_name("a.a"));
    check!(is_valid_name("a-a"));

    check!(is_valid_name("aa0"));
    check!(!is_valid_name("aA0"));
    check!(is_valid_name("a00"));
    check!(!is_valid_name("a.0"));
    check!(is_valid_name("a-0"));

    check!(is_valid_name("aaa-bbb-ccc"));
    check!(is_valid_name("aaa-bbb.ccc"));

    check!(!is_valid_name("aaa,bbb-ccc"));
    check!(!is_valid_name("aaa_bbb-ccc"));
    check!(!is_valid_name("aaa-BBB-ccc"));

    check!(!is_valid_name("1aaa-bbb"));
    check!(!is_valid_name("-aaa-bbb-ccc"));
    check!(!is_valid_name(".aaa-bbb-ccc"));
    check!(!is_valid_name("/aaa-bbb-ccc"));

    check!(!is_valid_name("aaa-bbb-ccc-"));
    check!(!is_valid_name("aaa-bbb-ccc."));
    check!(!is_valid_name("aaa-bbb-ccc.."));
    check!(!is_valid_name("aaa-bbb-ccc/"));

    check!(!is_valid_name("aaa..bbb-ccc"));
    check!(is_valid_name("aaa.bbb-ccc"));
    check!(is_valid_name("aaa.bbb.ccc"));

    check!(is_valid_name("aaa--bbb--ccc"));
    check!(is_valid_name("xn--sandmnnchen-p8a.de"));
    check!(is_valid_name("xn--sandmnnchen-p8a.dex"));
    check!(is_valid_name("xn-sandmnnchen-p8a.de"));
    check!(is_valid_name("xn-sandmnnchen-p8a.dex"));

    check!(is_valid_name(
        "this-label-has-less-than-64-char.acters-63-to-be-really-precise"
    ));
    check!(!is_valid_name(
        "this-label-has-more-than-63-char.act.ers-64-to-be-really-precise"
    ));
    check!(!is_valid_name(
        "none.of.these.labels.has.more.than-63.chars--but.still.not.valid"
    ));
}

/// `basic_tests/valid_symbol_test`.
#[test]
fn valid_symbol_test() {
    check!(!AssetObject::is_valid_symbol("A"));
    check!(!AssetObject::is_valid_symbol("a"));
    check!(!AssetObject::is_valid_symbol("0"));
    check!(!AssetObject::is_valid_symbol("."));

    check!(!AssetObject::is_valid_symbol("AA"));
    check!(!AssetObject::is_valid_symbol("Aa"));
    check!(!AssetObject::is_valid_symbol("A0"));
    check!(!AssetObject::is_valid_symbol("A."));

    check!(AssetObject::is_valid_symbol("AAA"));
    check!(!AssetObject::is_valid_symbol("AaA"));
    check!(AssetObject::is_valid_symbol("A0A"));
    check!(AssetObject::is_valid_symbol("A.A"));

    check!(!AssetObject::is_valid_symbol("A..A"));
    check!(!AssetObject::is_valid_symbol("A.A."));
    check!(!AssetObject::is_valid_symbol("A.A.A"));

    check!(AssetObject::is_valid_symbol("AAAAAAAAAAAAAAAA"));
    check!(!AssetObject::is_valid_symbol("AAAAAAAAAAAAAAAAA"));
    check!(AssetObject::is_valid_symbol("A.AAAAAAAAAAAAAA"));
    check!(!AssetObject::is_valid_symbol("A.AAAAAAAAAAAA.A"));

    check!(AssetObject::is_valid_symbol("AAA000AAA"));
}

// The C++ `object_id<Space, Type>` template parameters, as marker types.
#[derive(Clone, Copy, Default)]
struct Space1Type0;
impl ObjectIdKind for Space1Type0 {
    const SPACE: u8 = 1;
    const TYPE: u8 = 0;
    const NAME: &'static str = "object_id<1,0>";
}
#[derive(Clone, Copy, Default)]
struct Space1Type1;
impl ObjectIdKind for Space1Type1 {
    const SPACE: u8 = 1;
    const TYPE: u8 = 1;
    const NAME: &'static str = "object_id<1,1>";
}
#[derive(Clone, Copy, Default)]
struct Space2Type0;
impl ObjectIdKind for Space2Type0 {
    const SPACE: u8 = 2;
    const TYPE: u8 = 0;
    const NAME: &'static str = "object_id<2,0>";
}
#[derive(Clone, Copy, Default)]
struct Space2Type1;
impl ObjectIdKind for Space2Type1 {
    const SPACE: u8 = 2;
    const TYPE: u8 = 1;
    const NAME: &'static str = "object_id<2,1>";
}

type ObjectId10 = TypedObjectId<Space1Type0>;
type ObjectId11 = TypedObjectId<Space1Type1>;
type ObjectId20 = TypedObjectId<Space2Type0>;
type ObjectId21 = TypedObjectId<Space2Type1>;

fn variant_of(text: &str) -> Variant {
    Variant::from(text)
}

/// `basic_tests/object_id_test`.
#[test]
fn object_id_test() {
    let _fixture = fixture_for("object_id_test", "basic_tests");

    let u56: u64 = 1u64 << 56;
    check!(ObjectIdType::new(1, 0, u56).is_err());

    let o102 = ObjectIdType::new(1, 0, 2).unwrap();
    check!(ObjectId11::from_object_id(o102).is_err());
    check!(ObjectId21::from_object_id(o102).is_err());
    check!(ObjectId20::from_object_id(o102).is_err());

    // `object_id<1,0>( u56 )`: the constructor takes the instance, which overflows.
    check!(ObjectId10::new(u56).is_err());

    for text in [
        "1",
        ".1",
        "1.1",
        "1..1",
        "1.1.",
        "256.1.1",
        "1.256.1",
        "256.256.1",
        "1.1.a",
        "1.a.1",
        "a.1.1",
    ] {
        check!(
            ObjectIdType::from_variant(&variant_of(text), 0).is_err(),
            "{text} should not parse"
        );
    }
    check!(ObjectIdType::from_variant(&variant_of(&format!("1.1.{u56}")), 0).is_err());

    let o1 = ObjectIdType::from_variant(&variant_of("1.1.1234567"), 0).unwrap();
    check!(o1 == ObjectIdType::new(1, 1, 1234567).unwrap());

    let o2 = ObjectId11::default();
    check!(o2.to_object_id() != o1);
    for text in [
        "1",
        ".1",
        "1.1",
        "1..1",
        "1.1.",
        "2.1.1",
        "1.2.1",
        "2.2.1",
        "256.1.1",
        "1.256.1",
        "256.256.1",
        "1.1.a",
        "1.a.1",
        "a.1.1",
    ] {
        check!(
            ObjectId11::from_variant(&variant_of(text), 0).is_err(),
            "{text} should not parse as 1.1"
        );
    }
    check!(ObjectId11::from_variant(&variant_of(&format!("1.1.{u56}")), 0).is_err());

    let o2 = ObjectId11::from_variant(&variant_of("1.1.1234567"), 0).unwrap();
    check!(o2.to_object_id() == o1);
}

fn core(amount: i64) -> Asset {
    Asset::new(amount, protocol::types::ids::AssetId::default())
}

fn other(amount: i64) -> Asset {
    Asset::new(amount, protocol::types::ids::AssetId::new(1).unwrap())
}

fn ratio(numerator: i32, denominator: i32) -> Ratio {
    Ratio::new(numerator, denominator)
}

fn price_max(a: u32, b: u32) -> Price {
    Price::max(asset_id(a), asset_id(b))
}

fn price_min(a: u32, b: u32) -> Price {
    Price::min(asset_id(a), asset_id(b))
}

fn asset_id(instance: u32) -> protocol::types::ids::AssetId {
    protocol::types::ids::AssetId::new(u64::from(instance)).unwrap()
}

/// `basic_tests/price_test`.
#[test]
fn price_test() {
    let _fixture = fixture_for("price_test", "basic_tests");

    check!(price_max(0, 1) > price_min(0, 1));
    check!(price_max(1, 0) > price_min(1, 0));
    check!(price_max(0, 1) >= price_min(0, 1));
    check!(price_max(1, 0) >= price_min(1, 0));
    check!(price_max(0, 1) >= price_max(0, 1));
    check!(price_max(1, 0) >= price_max(1, 0));
    check!(price_min(0, 1) < price_max(0, 1));
    check!(price_min(1, 0) < price_max(1, 0));
    check!(price_min(0, 1) <= price_max(0, 1));
    check!(price_min(1, 0) <= price_max(1, 0));
    check!(price_min(0, 1) <= price_min(0, 1));
    check!(price_min(1, 0) <= price_min(1, 0));
    check!(price_min(1, 0) != price_max(1, 0));
    check!(price_max(0, 1).invert() != price_min(0, 1));
    check!(price_min(0, 1).invert() != price_max(0, 1));
    check!(price_max(0, 1).invert() == price_min(1, 0));
    check!(price_min(0, 1).invert() == price_max(1, 0));
    check!(price_max(0, 1).invert() < price_min(0, 1).invert());
    check!(price_max(0, 1).invert() <= price_min(0, 1).invert());

    let a = Price::new(core(1), other(2));
    let b = Price::new(core(2), other(2));
    let c = Price::new(core(1), other(2));
    check!(a < b);
    check!(b > a);
    check!(a == c);
    check!(!(b == c));

    check!(Price::new(core(-1), other(1)).validate(false).is_err());
    check!(Price::new(core(0), other(1)).validate(false).is_err());
    check!(
        Price::new(core(1), Asset::new(0, asset_id(1)))
            .validate(false)
            .is_err()
    );
    check!(Price::new(core(1), other(-1)).validate(false).is_err());
    check!(Price::new(core(1), core(1)).validate(false).is_err());
    check!(Price::new(other(1), other(1)).validate(false).is_err());

    let max_amount = MAX_SHARE_SUPPLY;
    let too_big_amount = MAX_SHARE_SUPPLY + 1;

    Price::new(core(1), Asset::new(max_amount, asset_id(1)))
        .validate(false)
        .unwrap();
    Price::new(core(max_amount), Asset::new(1, asset_id(1)))
        .validate(false)
        .unwrap();
    Price::new(core(max_amount), Asset::new(max_amount, asset_id(1)))
        .validate(false)
        .unwrap();
    Price::new(core(1), Asset::new(max_amount, asset_id(1)))
        .validate(true)
        .unwrap();
    Price::new(core(max_amount), Asset::new(1, asset_id(1)))
        .validate(true)
        .unwrap();
    Price::new(core(max_amount), Asset::new(max_amount, asset_id(1)))
        .validate(true)
        .unwrap();

    Price::new(core(1), Asset::new(too_big_amount, asset_id(1)))
        .validate(false)
        .unwrap();
    Price::new(core(too_big_amount), Asset::new(1, asset_id(1)))
        .validate(false)
        .unwrap();
    Price::new(
        core(too_big_amount),
        Asset::new(too_big_amount, asset_id(1)),
    )
    .validate(false)
    .unwrap();
    check!(
        Price::new(core(1), Asset::new(too_big_amount, asset_id(1)))
            .validate(true)
            .is_err()
    );
    check!(
        Price::new(core(too_big_amount), Asset::new(1, asset_id(1)))
            .validate(true)
            .is_err()
    );
    check!(
        Price::new(
            core(too_big_amount),
            Asset::new(too_big_amount, asset_id(1))
        )
        .validate(true)
        .is_err()
    );

    require_throw!(mul_price_ratio(&Price::new(core(1), core(1)), &ratio(1, 1)));
    require_throw!(mul_price_ratio(
        &Price::new(core(0), other(1)),
        &ratio(1, 1)
    ));
    require_throw!(mul_price_ratio(
        &Price::new(core(-1), other(1)),
        &ratio(1, 1)
    ));
    require_throw!(mul_price_ratio(
        &Price::new(core(1), Asset::new(0, asset_id(1))),
        &ratio(1, 1)
    ));
    require_throw!(mul_price_ratio(
        &Price::new(core(1), other(-1)),
        &ratio(1, 1)
    ));
    require_throw!(mul_price_ratio(
        &Price::new(core(1), other(1)),
        &ratio(0, 1)
    ));
    require_throw!(mul_price_ratio(
        &Price::new(core(1), other(1)),
        &ratio(-1, 1)
    ));
    // C++: GRAPHENE_REQUIRE_THROW( price(...) * ratio_type(1,0), std::domain_error ); // zero denominator
    // `Ratio::new( 1, 0 )` already panics on the zero denominator (Boost's
    // bad_rational), and a Rattle panic aborts, so no test can observe it.
    require_throw!(mul_price_ratio(
        &Price::new(core(1), other(1)),
        &ratio(1, -1)
    ));

    require_throw!(div_price_ratio(
        &Price::new(core(0), other(1)),
        &ratio(1, 1)
    ));
    require_throw!(div_price_ratio(
        &Price::new(core(-1), other(1)),
        &ratio(1, 1)
    ));
    require_throw!(div_price_ratio(
        &Price::new(core(1), Asset::new(0, asset_id(1))),
        &ratio(1, 1)
    ));
    require_throw!(div_price_ratio(
        &Price::new(core(1), other(-1)),
        &ratio(1, 1)
    ));
    // C++: GRAPHENE_REQUIRE_THROW( price(...) / ratio_type(0,1), fc::exception );
    // `div_price_ratio` inverts the ratio, so `ratio(0,1)` becomes `Ratio::new(1,0)`,
    // which already panics on the zero denominator (Boost's bad_rational); a Rattle
    // panic aborts, so no test can observe it.
    require_throw!(div_price_ratio(
        &Price::new(core(1), other(1)),
        &ratio(-1, 1)
    ));
    // C++: GRAPHENE_REQUIRE_THROW( price(...) / ratio_type(1,0), std::domain_error ); // zero denominator
    require_throw!(div_price_ratio(
        &Price::new(core(1), other(1)),
        &ratio(1, -1)
    ));

    check!(&Price::new(core(1), other(1)) * &ratio(1, 1) == Price::new(core(1), other(1)));
    check!(&Price::new(core(3), other(2)) * &ratio(80, 100) == Price::new(core(12), other(10)));
    check!(&Price::new(core(3), other(2)) * &ratio(120, 100) == Price::new(core(9), other(5)));

    check!(&Price::new(core(1), other(1)) / &ratio(1, 1) == Price::new(core(1), other(1)));
    check!(&Price::new(core(3), other(2)) / &ratio(80, 100) == Price::new(core(15), other(8)));
    check!(&Price::new(core(3), other(2)) / &ratio(120, 100) == Price::new(core(30), other(24)));

    check!(&price_max(0, 1) * &ratio(2, 1) == price_max(0, 1));
    check!(&price_max(0, 1) * &ratio(125317293, 125317292) == price_max(0, 1));
    check!(&price_max(0, 1) * &ratio(125317293, 105317292) == price_max(0, 1));
    check!(&price_max(0, 1) * &ratio(125317293, 25317292) == price_max(0, 1));
    check!(&price_min(0, 1) * &ratio(1, 2) == price_min(0, 1));
    check!(&price_min(0, 1) * &ratio(98752395, 98752396) == price_min(0, 1));
    check!(&price_min(0, 1) * &ratio(70000000, 99999999) == price_min(0, 1));
    check!(&price_min(0, 1) * &ratio(30000000, 99999999) == price_min(0, 1));

    let mut more_than_max = price_max(0, 1);
    more_than_max.base.amount *= Safe::new(5);
    more_than_max.quote.amount *= Safe::new(3);
    check!(&more_than_max * &ratio(125317293, 125317292) == more_than_max);
    check!(&more_than_max * &ratio(125317293, 125317293) == more_than_max);
    check!(&more_than_max * &ratio(125317293, 125317294) == price_max(0, 1));

    let mut less_than_min = price_min(0, 1);
    less_than_min.base.amount *= Safe::new(19);
    less_than_min.quote.amount *= Safe::new(47);
    check!(&less_than_min * &ratio(125317293, 125317292) == price_min(0, 1));
    check!(&less_than_min * &ratio(125317293, 125317293) == less_than_min);
    check!(&less_than_min * &ratio(125317293, 125317294) == less_than_min);

    let mut less_than_max = price_max(0, 1);
    less_than_max.quote.amount = Safe::new(11);
    check!(
        &less_than_max * &ratio(7, 1)
            == Price::new(
                Asset::new(less_than_max.base.amount.get() * 7 / 11, Default::default()),
                Asset::new(1, asset_id(1))
            )
    );
    less_than_max.quote.amount = Safe::new(92131419);
    check!(
        &less_than_max * &ratio(7, 1)
            == Price::new(
                Asset::new(
                    less_than_max.base.amount.get() * 7 / 92131419,
                    Default::default()
                ),
                Asset::new(1, asset_id(1))
            )
    );
    less_than_max.quote.amount = Safe::new(192131419);
    check!(
        &less_than_max * &ratio(7, 1)
            == Price::new(
                Asset::new(less_than_max.base.amount.get() * 7 >> 3, Default::default()),
                Asset::new(192131419 >> 3, asset_id(1))
            )
    );

    let mut more_than_min = price_min(0, 1);
    more_than_min.base.amount = Safe::new(11);
    check!(
        &more_than_min * &ratio(1, 7)
            == Price::new(
                Asset::new(1, Default::default()),
                Asset::new(more_than_min.quote.amount.get() * 7 / 11, asset_id(1))
            )
    );
    more_than_min.base.amount = Safe::new(64823);
    check!(
        &more_than_min * &ratio(31672, 102472047)
            == Price::new(
                Asset::new(1, Default::default()),
                Asset::new(
                    (u128::from(more_than_min.quote.amount.get() as u64) * 102472047
                        / (64823 * 31672)) as i64,
                    asset_id(1)
                )
            )
    );
    more_than_min.base.amount = Safe::new(13);
    // After >>1, quote = max*1.5, but gcd = 3, so quote/=3 = max/2, less than max.
    check!(
        &more_than_min * &ratio(202472059, 3)
            == Price::new(
                Asset::new((13i64 * 202472059) >> 1, Default::default()),
                Asset::new((more_than_min.quote.amount.get() * 3) >> 1, asset_id(1))
            )
    );

    let mut less_than_max2 = price_max(0, 1);
    less_than_max2.base.amount *= Safe::new(2);
    less_than_max2.quote.amount *= Safe::new(7);
    check!(&less_than_max2 * &ratio(1, 1) == less_than_max2);
    check!(
        &less_than_max2 * &ratio(5, 2)
            == Price::new(
                Asset::new(
                    less_than_max2.base.amount.get() * 5 / 2 / 7,
                    Default::default()
                ),
                Asset::new(1, asset_id(1))
            )
    );

    check!((&core(1) * &Price::new(core(1), other(1))) == other(1));
    check!((&core(1) * &Price::new(other(1), core(1))) == other(1));
    check!((&other(1) * &Price::new(core(1), other(1))) == core(1));
    check!((&other(1) * &Price::new(other(1), core(1))) == core(1));

    // round_down(3*5/3)
    check!((&core(3) * &Price::new(core(3), other(5))) == other(5));
    // round_down(5*2/7)
    check!((&core(5) * &Price::new(other(2), core(7))) == other(1));
    // round_down(7*2/3)
    check!((&other(7) * &Price::new(core(2), other(3))) == core(4));
    // round_down(9*7/8)
    check!((&other(9) * &Price::new(other(8), core(7))) == core(7));

    // asset and price doesn't match
    require_assert_error(mul_asset_price(
        &core(1),
        &Price::new(Asset::new(1, asset_id(2)), other(1)),
    ));
    // divide by zero
    require_assert_error(mul_asset_price(&core(1), &Price::new(core(0), other(1))));
    require_assert_error(mul_asset_price(&core(1), &Price::new(other(1), core(0))));
    // overflow
    require_assert_error(mul_asset_price(
        &core(MAX_SHARE_SUPPLY / 2 + 1),
        &Price::new(core(1), other(2)),
    ));
    require_assert_error(mul_asset_price(
        &core(2),
        &Price::new(Asset::new(MAX_SHARE_SUPPLY / 2 + 1, asset_id(1)), core(1)),
    ));

    check!(
        core(1)
            .multiply_and_round_up(&Price::new(core(1), other(1)))
            .unwrap()
            == other(1)
    );
    check!(
        core(1)
            .multiply_and_round_up(&Price::new(other(1), core(1)))
            .unwrap()
            == other(1)
    );
    check!(
        other(1)
            .multiply_and_round_up(&Price::new(core(1), other(1)))
            .unwrap()
            == core(1)
    );
    check!(
        other(1)
            .multiply_and_round_up(&Price::new(other(1), core(1)))
            .unwrap()
            == core(1)
    );

    // round_up(3*5/3)
    check!(
        core(3)
            .multiply_and_round_up(&Price::new(core(3), other(5)))
            .unwrap()
            == other(5)
    );
    // round_up(5*2/7)
    check!(
        core(5)
            .multiply_and_round_up(&Price::new(other(2), core(7)))
            .unwrap()
            == other(2)
    );
    // round_up(7*2/3)
    check!(
        other(7)
            .multiply_and_round_up(&Price::new(core(2), other(3)))
            .unwrap()
            == core(5)
    );
    // round_up(9*7/8)
    check!(
        other(9)
            .multiply_and_round_up(&Price::new(other(8), core(7)))
            .unwrap()
            == core(8)
    );

    // asset and price doesn't match
    require_assert_error(
        Asset::new(1, asset_id(3))
            .multiply_and_round_up(&Price::new(Asset::new(1, asset_id(2)), core(1))),
    );
    // divide by zero
    require_assert_error(core(1).multiply_and_round_up(&Price::new(core(0), other(1))));
    require_assert_error(core(1).multiply_and_round_up(&Price::new(other(1), core(0))));
    // overflow
    require_assert_error(
        core(MAX_SHARE_SUPPLY / 2 + 1).multiply_and_round_up(&Price::new(core(1), other(2))),
    );
    require_assert_error(core(2).multiply_and_round_up(&Price::new(
        Asset::new(MAX_SHARE_SUPPLY / 2 + 1, asset_id(1)),
        core(1),
    )));

    let mut dummy = PriceFeed::default();
    dummy.maintenance_collateral_ratio = 1002;
    dummy.maximum_short_squeeze_ratio = 1234;
    dummy.settlement_price = Price::new(core(1000), other(2000));
    let mut dummy2 = dummy;
    let mut dummy3 = dummy;
    dummy3.core_exchange_rate = Price::new(core(11), other(13));
    check!(dummy.margin_call_params_equal(&dummy));
    check!(dummy.margin_call_params_equal(&dummy2));
    check!(dummy.margin_call_params_equal(&dummy3));
    dummy.maximum_short_squeeze_ratio = 1235;
    check!(dummy.margin_call_params_equal(&dummy));
    check!(!dummy.margin_call_params_equal(&dummy2));
    check!(!dummy.margin_call_params_equal(&dummy3));
    dummy2.maximum_short_squeeze_ratio = 1235;
    check!(dummy.margin_call_params_equal(&dummy));
    check!(dummy.margin_call_params_equal(&dummy2));
    check!(!dummy.margin_call_params_equal(&dummy3));
    dummy2.maintenance_collateral_ratio = 1003;
    check!(dummy.margin_call_params_equal(&dummy));
    check!(!dummy.margin_call_params_equal(&dummy2));
    check!(!dummy.margin_call_params_equal(&dummy3));
    dummy3.maximum_short_squeeze_ratio = 1235;
    check!(dummy.margin_call_params_equal(&dummy3));
    dummy3.settlement_price = Price::new(core(1), other(3));
    check!(!dummy.margin_call_params_equal(&dummy3));
    dummy3.settlement_price = Price::new(core(1), other(2));
    check!(dummy.margin_call_params_equal(&dummy3));
}

/// The C++ `BOOST_CHECK_THROW( expr, fc::assert_exception )` for the
/// protocol's arithmetic, which returns `Err` instead of throwing.
fn require_assert_error<T: std::fmt::Debug>(result: Result<T, Exception>) {
    match result {
        Err(error) => check!(
            error.kind() == ExceptionKind::Assert,
            "expected an assert exception, got {:?}",
            error
        ),
        Ok(value) => fail!("expected an assertion failure, got {:?}", value),
    }
}

/// `basic_tests/price_multiplication_test`.
#[test]
fn price_multiplication_test() {
    let _fixture = fixture_for("price_multiplication_test", "basic_tests");
    // The C++ seeds std::mt19937_64 from the clock; the port is deterministic.
    let mut rng = TestRng::from_name("price_multiplication_test");

    for i in (1..=1_000_000i64).rev() {
        let a = if i <= 30 {
            core(0)
        } else if i % 4 == 0 {
            core(rng.uniform_i64(1, MAX_SHARE_SUPPLY))
        } else if i % 4 == 1 {
            core(rng.uniform_i64(1, 1_000_000_000))
        } else if i % 4 == 2 {
            core(rng.uniform_i64(1, 1_000_000))
        } else {
            core(rng.uniform_i64(1, 1000))
        };

        let p = if i % 7 == 0 {
            Price::new(
                core(rng.uniform_i64(1, MAX_SHARE_SUPPLY)),
                other(rng.uniform_i64(1, MAX_SHARE_SUPPLY)),
            )
        } else if i % 7 == 1 {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000_000)),
                other(rng.uniform_i64(1, 1_000_000_000)),
            )
        } else if i % 7 == 2 {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000)),
                other(rng.uniform_i64(1, 1_000_000)),
            )
        } else if i % 7 == 3 {
            Price::new(
                core(rng.uniform_i64(1, 1000)),
                other(rng.uniform_i64(1, 1000)),
            )
        } else if i % 7 == 4 {
            Price::new(
                core(rng.uniform_i64(1, MAX_SHARE_SUPPLY)),
                other(rng.uniform_i64(1, MAX_SHARE_SUPPLY)),
            )
        } else if i % 7 == 5 {
            Price::new(
                core(rng.uniform_i64(1, 1000)),
                other(rng.uniform_i64(1, 1_000_000_000)),
            )
        } else {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000_000)),
                other(rng.uniform_i64(1, 1000)),
            )
        };

        let outcome = (|| -> Result<(), Exception> {
            let mut b = mul_asset_price(&a, &p)?;
            let mut a1 = b.multiply_and_round_up(&p)?;
            check!(a1 <= a);
            check!(&a1 * &p == b);

            b = a.multiply_and_round_up(&p)?;
            a1 = &b * &p;
            check!(a1 >= a);
            check!(a1.multiply_and_round_up(&p)? == b);
            Ok(())
        })();
        if let Err(error) = outcome {
            // The C++ checks that the exception names its supply bound.
            check!(
                error.what().contains("maximum share supply"),
                "unexpected error: {}",
                error.what()
            );
        }
    }
}

/// `basic_tests/memo_test`.
#[test]
fn memo_test() {
    use protocol::ops::memo::MemoData;

    let sender = parity_vectors::keys::generate_private_key("1");
    let receiver = parity_vectors::keys::generate_private_key("2");
    let mut m = MemoData::default();
    m.from = parity_vectors::keys::public_key_of(&sender);
    m.to = parity_vectors::keys::public_key_of(&receiver);

    m.set_message(&sender, &parity_vectors::keys::public_key_of(&receiver), "Hello, world!", 12345);

    // If this happens, notify the web guys that the memo serialization format
    // changed.
    let bytes = fc_io::raw::pack(&m).unwrap();
    let digest = platform_crypto::sha256::Sha256::digest(&bytes);
    check_eq!(
        fc_crypto::hex::to_hex(&digest),
        "8de72a07d093a589f574460deb19023b4aff354b561eb34590d9f4629f51dbf3"
    );

    check_eq!(
        m.get_message(&receiver, &parity_vectors::keys::public_key_of(&sender)).unwrap(),
        "Hello, world!"
    );
}

/// `basic_tests/exceptions`.
#[test]
fn exceptions() {
    use chain_types::exceptions::{
        exception_code, exception_name, GrapheneException, BALANCE_CLAIM_INVALID_CLAIM_AMOUNT,
    };

    // C++: GRAPHENE_CHECK_THROW( FC_THROW_EXCEPTION( balance_claim_invalid_claim_amount, "Etc" ),
    //                            balance_claim_invalid_claim_amount );
    //
    // The per-code classes are values now (chain-types::exceptions), so the
    // throw/catch pair becomes constructing the value and matching it.
    let thrown = GrapheneException::new(BALANCE_CLAIM_INVALID_CLAIM_AMOUNT, "Etc");
    assert_eq!(thrown.name(), "balance_claim_invalid_claim_amount");
    let caught: Result<(), GrapheneException> = Err(thrown);
    assert!(matches!(
        caught,
        Err(ref error) if error.is_a("balance_claim_invalid_claim_amount")
    ));

    // The code is the C++ one: 3050000 + 100 * tag(balance_claim) + 2.
    assert_eq!(BALANCE_CLAIM_INVALID_CLAIM_AMOUNT, 3_053_702);
    assert_eq!(
        exception_name(3_053_702),
        Some("balance_claim_invalid_claim_amount")
    );
    assert_eq!(
        exception_code("balance_claim_invalid_claim_amount"),
        Some(3_053_702)
    );
}

/// `basic_tests/scaled_precision`.
#[test]
fn scaled_precision() {
    let _fixture = fixture_for("scaled_precision", "basic_tests");

    let k: i64 = 1000;
    let m = k * k;
    let g = m * k;
    let t = g * k;
    let p = t * k;
    let e = p * k;

    check_eq!(Asset::scaled_precision(0).unwrap().get(), 1);
    check_eq!(Asset::scaled_precision(1).unwrap().get(), 10);
    check_eq!(Asset::scaled_precision(2).unwrap().get(), 100);
    check_eq!(Asset::scaled_precision(3).unwrap().get(), 1 * k);
    check_eq!(Asset::scaled_precision(4).unwrap().get(), 10 * k);
    check_eq!(Asset::scaled_precision(5).unwrap().get(), 100 * k);
    check_eq!(Asset::scaled_precision(6).unwrap().get(), 1 * m);
    check_eq!(Asset::scaled_precision(7).unwrap().get(), 10 * m);
    check_eq!(Asset::scaled_precision(8).unwrap().get(), 100 * m);
    check_eq!(Asset::scaled_precision(9).unwrap().get(), 1 * g);
    check_eq!(Asset::scaled_precision(10).unwrap().get(), 10 * g);
    check_eq!(Asset::scaled_precision(11).unwrap().get(), 100 * g);
    check_eq!(Asset::scaled_precision(12).unwrap().get(), 1 * t);
    check_eq!(Asset::scaled_precision(13).unwrap().get(), 10 * t);
    check_eq!(Asset::scaled_precision(14).unwrap().get(), 100 * t);
    check_eq!(Asset::scaled_precision(15).unwrap().get(), 1 * p);
    check_eq!(Asset::scaled_precision(16).unwrap().get(), 10 * p);
    check_eq!(Asset::scaled_precision(17).unwrap().get(), 100 * p);
    check_eq!(Asset::scaled_precision(18).unwrap().get(), 1 * e);
    check!(Asset::scaled_precision(19).is_err());
}

/// `basic_tests/merkle_root`.
///
/// The C++ uses `clearable_block`, which caches the merkle root and has a
/// `clear()` to drop it after a push. [`SignedBlock`] recomputes the root from
/// the transactions, so the `clear()` calls have no port.
#[test]
fn merkle_root() {
    let _fixture = fixture_for("merkle_root", "basic_tests");

    let mut transactions: Vec<ProcessedTransaction> = Vec::new();
    let mut digests: Vec<DigestType> = Vec::new();
    let num_tx: u32 = 10;
    for i in 0..num_tx {
        let transaction = Transaction {
            ref_block_prefix: i,
            ..Transaction::default()
        };
        let tx = ProcessedTransaction::new(SignedTransaction::new(transaction, Vec::new()));
        digests.push(tx.merkle_digest().unwrap());
        transactions.push(tx);
    }

    let c = |digest: &DigestType| -> ChecksumType { ChecksumType::hash(digest.as_bytes()) };
    let d = |left: &DigestType, right: &DigestType| -> DigestType {
        let mut pair = [0u8; 64];
        pair[..32].copy_from_slice(left.as_bytes());
        pair[32..].copy_from_slice(right.as_bytes());
        DigestType::hash(&pair)
    };

    let mut block = SignedBlock::default();
    check!(block.calculate_merkle_root().unwrap() == ChecksumType::default());

    block.transactions.push(transactions[0].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&digests[0]));

    // A = d(0,1)
    let da = d(&digests[0], &digests[1]);

    block.transactions.push(transactions[1].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&da));

    // I = d(A,B), B = 2
    let db_ = digests[2];
    let di = d(&da, &db_);

    block.transactions.push(transactions[2].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&di));

    // I = d(A,B), B = d(2,3)
    let db_ = d(&digests[2], &digests[3]);
    let di = d(&da, &db_);

    block.transactions.push(transactions[3].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&di));

    // M = d(I,J), J = C = 4
    let dc = digests[4];
    let dj = dc;
    let dm = d(&di, &dj);

    block.transactions.push(transactions[4].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&dm));

    // J = C = d(4,5)
    let dc = d(&digests[4], &digests[5]);
    let dj = dc;
    let dm = d(&di, &dj);

    block.transactions.push(transactions[5].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&dm));

    // J = d(C,D), D = 6
    let dd = digests[6];
    let dj = d(&dc, &dd);
    let dm = d(&di, &dj);

    block.transactions.push(transactions[6].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&dm));

    // D = d(6,7)
    let dd = d(&digests[6], &digests[7]);
    let dj = d(&dc, &dd);
    let dm = d(&di, &dj);

    block.transactions.push(transactions[7].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&dm));

    // O = d(M,N), N = K = E = 8
    let de = digests[8];
    let dk = de;
    let dn = dk;
    let do_ = d(&dm, &dn);

    block.transactions.push(transactions[8].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&do_));

    // E = d(8,9)
    let de = d(&digests[8], &digests[9]);
    let dk = de;
    let dn = dk;
    let do_ = d(&dm, &dn);

    block.transactions.push(transactions[9].clone());
    check!(block.calculate_merkle_root().unwrap() == c(&do_));
}

/// `basic_tests/bitasset_feed_expiration_test`.
///
/// Reproduces <https://github.com/bitshares/bitshares-core/issues/888> and
/// tests the fix for it.
#[test]
fn bitasset_feed_expiration_test() {
    let _fixture = fixture_for("bitasset_feed_expiration_test", "basic_tests");

    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32;
    let now = protocol::core::base::TimePointSec::new(now_seconds);

    let mut o = AssetBitassetDataObject::default();
    o.current_feed_publication_time =
        protocol::core::base::TimePointSec::new(now_seconds.wrapping_sub(3600));
    o.options.feed_lifetime_sec = u32::MAX - 1;

    check!(!o.feed_is_expired(now));
}
