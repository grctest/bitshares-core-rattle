//! Port of `tests/tests/call_order_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( call_order_tests,
//! database_fixture )`; this case only builds `call_order_object` values, so
//! the fixture is used for its initialization side effects as in the C++.
//!
//! `get_max_debt_to_cover` takes one more argument here than in the C++: the
//! optional `maintenance_collateralization` price of the core-1270 path
//! (`chain_core::market::CallOrderObject` documents the port). The C++ calls
//! the three-argument form, which is the pre-1270 path, so the port passes
//! `None`.
//!
//! `std::mt19937_64` seeded from the clock is replaced by the deterministic
//! [`TestRng`].

use chain_core::market::CallOrderObject;
use parity_vectors::{check, check_eq, check_gt, check_le, check_lt};
use protocol::asset::asset::{Asset, Price, Ratio, mul_asset_price};
use protocol::types::ids::AssetId;

use crate::helpers::TestRng;
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn usd(amount: i64) -> Asset {
    Asset::new(amount, AssetId::new(1).unwrap())
}

/// The C++ `new_call_obj` lambda: a call order with collateral, debt, call
/// price and target collateral ratio.
fn new_call_obj(collateral: i64, debt: i64, mcr: u16, target_cr: Option<u16>) -> CallOrderObject {
    let mut order = CallOrderObject::default();
    order.collateral = collateral;
    order.debt = debt;
    order.call_price = Price::call_price(&usd(debt), &core(collateral), mcr);
    order.target_collateral_ratio = target_cr;
    order
}

/// The C++ `validate_result` lambda: check the invariants of a
/// `get_max_debt_to_cover` result.
///
/// Returns the C++ bucket code: 0 for a bad input, 1 for a zero result, 2
/// when the target collateral ratio is unset, `j` when the whole collateral is
/// sold, and `j + 10` otherwise.
fn validate_result(
    order: &CallOrderObject,
    match_price: Price,
    feed_price: Price,
    mcr: u16,
    result: i64,
) -> Result<i32, fc_base::exception::Exception> {
    if result == 0 {
        return Ok(1);
    }

    check_gt!(result, 0);
    check_le!(result, order.debt);

    check!(match_price.base.asset_id == order.collateral_type());
    check!(match_price.quote.asset_id == order.debt_type());
    check!(feed_price.base.asset_id == order.collateral_type());
    check!(feed_price.quote.asset_id == order.debt_type());

    // should be in margin call territory
    let call_price = Price::call_price(&order.get_debt(), &order.get_collateral(), mcr);
    check!(call_price <= feed_price);

    let Some(mut tcr) = order.target_collateral_ratio else {
        check_eq!(result, order.debt);
        return Ok(2);
    };
    if tcr == 0 {
        tcr = 1;
    }

    let to_cover = Asset::new(result, order.debt_type());
    let mut to_pay = order.get_collateral();
    if result < order.debt {
        to_pay = to_cover.multiply_and_round_up(&match_price)?;
        // should cover more on black swan event
        check_lt!(to_pay.amount.get(), order.collateral);
        // should not change after rounded down debt to cover
        check_eq!(result, mul_asset_price(&to_pay, &match_price)?.amount.get());

        // should have target_cr set
        // after sold some collateral, the collateral ratio will be higher than expected
        let remaining_debt = order.get_debt().checked_sub(&to_cover)?;
        let remaining_collateral = order.get_collateral().checked_sub(&to_pay)?;
        let new_tcr_call_price = Price::call_price(&remaining_debt, &remaining_collateral, tcr);
        let new_mcr_call_price = Price::call_price(&remaining_debt, &remaining_collateral, mcr);
        check!(new_tcr_call_price > feed_price);
        check!(new_mcr_call_price > feed_price);
    }

    // if sell less than calculated, the collateral ratio will not be higher than expected
    let mut j = 3;
    let mut i = 100000i64;
    while i >= 10 {
        let total_passes = 3;
        for k in 1..=total_passes {
            let last_check = k == total_passes;
            let mut sell_less = to_pay;
            let mut cover_less = Asset::default();
            for _m in 0..k {
                if i == 100000 {
                    sell_less.amount -= fc_base::safe::Safe::new(1);
                } else {
                    sell_less.amount -=
                        fc_base::safe::Safe::new((sell_less.amount.get() + i - 1) / i);
                }
                // round down debt to cover
                cover_less = mul_asset_price(&sell_less, &match_price)?;
                if cover_less >= to_cover {
                    cover_less.amount = fc_base::safe::Safe::new(to_cover.amount.get() - 1);
                    // round down collateral
                    sell_less = mul_asset_price(&cover_less, &match_price)?;
                    // round down debt to cover
                    cover_less = mul_asset_price(&sell_less, &match_price)?;
                }
                // round up to get collateral to sell
                sell_less = cover_less.multiply_and_round_up(&match_price)?;
                // unable to sell or cover less, we return
                if sell_less.amount.get() <= 0 || cover_less.amount.get() <= 0 {
                    if to_pay.amount.get() == order.get_collateral().amount.get() {
                        return Ok(j);
                    }
                    return Ok(j + 10);
                }
            }
            check_lt!(cover_less.amount.get(), order.debt);
            check_lt!(sell_less.amount.get(), order.collateral);
            let remaining_debt = order.get_debt().checked_sub(&cover_less)?;
            let remaining_collateral = order.get_collateral().checked_sub(&sell_less)?;
            let tmp_tcr_call_price = Price::call_price(&remaining_debt, &remaining_collateral, tcr);
            let tmp_mcr_call_price = Price::call_price(&remaining_debt, &remaining_collateral, mcr);
            let cover_less_is_enough =
                tmp_tcr_call_price > feed_price && tmp_mcr_call_price > feed_price;
            if !cover_less_is_enough {
                if !last_check {
                    continue;
                }
                if to_pay.amount.get() == order.get_collateral().amount.get() {
                    return Ok(j);
                }
                return Ok(j + 10);
            }
            // The C++ logs the imperfect result the first time; the bucket
            // count is the diagnostic that survives.
            break;
        }
        i /= 10;
        j += 1;
    }
    if to_pay.amount.get() == order.get_collateral().amount.get() {
        return Ok(j);
    }
    Ok(j + 10)
}

fn ratio(numerator: i32, denominator: i32) -> Ratio {
    Ratio::new(numerator, denominator)
}

/// `call_order_tests/call_order_object_test`.
#[test]
fn call_order_object_test() {
    let _fixture = fixture_for("call_order_object_test", "call_order_tests");

    // assume GRAPHENE_COLLATERAL_RATIO_DENOM is 1000 in this test case
    check_eq!(protocol::types::config::COLLATERAL_RATIO_DENOM, 1000);

    // init
    let mut mcr: u16 = 1750;
    let mut mp;
    let mut fp;

    mp = Price::new(core(1100), usd(1000)); // match_price
    fp = Price::new(core(1000), usd(1000)); // feed_price

    // fixed tests
    let obj = new_call_obj(1751, 1000, mcr, None); // order is not in margin call territory
    let mut expected = 0;
    let mut result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    let obj = new_call_obj(1751, 1000, mcr, Some(10000)); // order is not in margin call territory
    expected = 0;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    let obj = new_call_obj(160, 100, mcr, None); // target_cr is not set
    expected = 100;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    // target_cr set, but order is in black swan territory
    let obj = new_call_obj(1009, 1000, mcr, Some(200));
    expected = 1000;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    // target_cr is 160%, less than 175%, so use 175%
    let obj = new_call_obj(1499, 999, mcr, Some(1600));
    expected = 385;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    let obj = new_call_obj(1500, 1000, mcr, Some(1800)); // target_cr is 180%
    expected = 429;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    let obj = new_call_obj(1501, 1001, mcr, Some(2000)); // target_cr is 200%
    expected = 558;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    let obj = new_call_obj(1502, 1002, mcr, Some(3000)); // target_cr is 300%
    expected = 793;
    result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    check_eq!(result, expected);
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    mcr = 1750;
    mp = Price::new(core(40009), usd(79070)); // match_price
    fp = Price::new(core(40009), usd(86977)); // feed_price

    let obj = new_call_obj(557197, 701502, mcr, Some(1700)); // target_cr is less than mcr
    let result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    mcr = 1455;
    mp = Price::new(core(1150171), usd(985450)); // match_price
    fp = Price::new(core(418244), usd(394180)); // feed_price

    let obj = new_call_obj(423536, 302688, mcr, Some(200)); // target_cr is less than mcr
    let result = obj.get_max_debt_to_cover(mp, fp, mcr, None).unwrap();
    validate_result(&obj, mp, fp, mcr, result).unwrap();

    // random tests
    let mut rng = TestRng::from_name("call_order_object_test");

    let mut count = [0usize; 20];
    let total = 500 * 1000;
    for i in (1..=total).rev() {
        if i % 9 == 0 {
            mcr = 1002;
        } else if i % 3 == 0 {
            mcr = 1750;
        } else if i % 3 == 1 {
            mcr = rng.uniform_u16(1001, 32767);
        } else {
            mcr = rng.uniform_u16(1001, 3000);
        }

        // call_object
        let obj = if i % 17 == 0 {
            new_call_obj(
                rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY),
                rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY),
                mcr,
                Some(rng.uniform_u16(0, 65535)),
            )
        } else if i % 17 <= 2 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000_000),
                rng.uniform_i64(1, 1_000_000_000),
                mcr,
                Some(rng.uniform_u16(0, 65535)),
            )
        } else if i % 17 <= 3 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000),
                rng.uniform_i64(1, 1_000_000),
                mcr,
                Some(rng.uniform_u16(0, 65535)),
            )
        } else if i % 17 <= 4 {
            new_call_obj(
                rng.uniform_i64(1, 300),
                rng.uniform_i64(1, 300),
                mcr,
                Some(rng.uniform_u16(0, 65535)),
            )
        } else if i % 17 <= 5 {
            new_call_obj(
                rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY),
                rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 7 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000_000),
                rng.uniform_i64(1, 1_000_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 8 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000),
                rng.uniform_i64(1, 1_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 9 {
            new_call_obj(
                rng.uniform_i64(1, 300),
                rng.uniform_i64(1, 300),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 11 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000),
                rng.uniform_i64(1, 1_000_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 12 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000_000),
                rng.uniform_i64(1, 1_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 13 {
            new_call_obj(
                rng.uniform_i64(1, 300),
                rng.uniform_i64(1, 1_000_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 14 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000_000),
                rng.uniform_i64(1, 300),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else if i % 17 <= 15 {
            new_call_obj(
                rng.uniform_i64(1, 1_000_000),
                rng.uniform_i64(1, 300),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        } else {
            new_call_obj(
                rng.uniform_i64(1, 300),
                rng.uniform_i64(1, 1_000_000),
                mcr,
                Some(rng.uniform_u16(0, 3000)),
            )
        };

        // call_price
        let cp = Price::call_price(&obj.get_debt(), &obj.get_collateral(), mcr);

        // get feed_price, and make sure we have sufficient good samples
        let mut retry = 20;
        loop {
            fp = if i % 5 == 0 {
                Price::new(
                    core(rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY)),
                    usd(rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY)),
                )
            } else if i % 5 == 1 {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000_000)),
                    usd(rng.uniform_i64(1, 1_000_000_000)),
                )
            } else if i % 5 == 2 {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000)),
                    usd(rng.uniform_i64(1, 1_000_000)),
                )
            } else if i % 25 <= 18 {
                Price::new(core(rng.uniform_i64(1, 300)), usd(rng.uniform_i64(1, 300)))
            } else if i % 25 == 19 {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000_000)),
                    usd(rng.uniform_i64(1, 1_000_000)),
                )
            } else if i % 25 == 20 {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000)),
                    usd(rng.uniform_i64(1, 1_000_000_000)),
                )
            } else if i % 25 == 21 {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000)),
                    usd(rng.uniform_i64(1, 300)),
                )
            } else if i % 25 == 22 {
                Price::new(
                    core(rng.uniform_i64(1, 300)),
                    usd(rng.uniform_i64(1, 1_000_000)),
                )
            } else if i % 25 == 23 {
                Price::new(
                    core(rng.uniform_i64(1, 300)),
                    usd(rng.uniform_i64(1, 1_000_000_000)),
                )
            } else {
                Price::new(
                    core(rng.uniform_i64(1, 1_000_000_000)),
                    usd(rng.uniform_i64(1, 300)),
                )
            };
            retry -= 1;
            if !(retry > 0 && (cp > fp || cp < (&fp / &ratio(mcr as i32, 1000)))) {
                break;
            }
        }

        // match_price
        mp = if i % 16 == 0 {
            &fp * &ratio(1001, 1000)
        } else if i % 4 == 0 {
            &fp * &ratio(1100, 1000)
        } else if i % 4 == 1 {
            &fp * &ratio(rng.uniform_u16(800, 1100) as i32, 1000)
        } else if i % 8 == 4 {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000)),
                usd(rng.uniform_i64(1, 1_000_000_000)),
            )
        } else if i % 8 == 5 {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000_000)),
                usd(rng.uniform_i64(1, 1_000_000)),
            )
        } else if i % 8 == 6 {
            Price::new(
                core(rng.uniform_i64(1, 1_000_000_000)),
                usd(rng.uniform_i64(1, 1_000_000_000)),
            )
        } else {
            Price::new(
                core(rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY)),
                usd(rng.uniform_i64(1, protocol::types::config::MAX_SHARE_SUPPLY)),
            )
        };

        match obj.get_max_debt_to_cover(mp, fp, mcr, None) {
            Ok(result) => match validate_result(&obj, mp, fp, mcr, result) {
                Ok(bucket) => count[bucket as usize] += 1,
                Err(error) => {
                    check!(error.what().contains("maximum share supply"));
                    count[0] += 1;
                }
            },
            Err(error) => {
                check!(format!("{error}").contains("maximum share supply"));
                count[0] += 1;
            }
        }
    }
    // ilog( "count: [bad_input,sell zero,not set, ...]" ); idump( (total)(count) );
    eprintln!("total {total}, count {count:?}");
}
