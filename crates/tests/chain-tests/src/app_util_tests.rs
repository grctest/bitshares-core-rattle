//! Port of `tests/tests/app_util_tests.cpp`.
//!
//! The C++ suite uses `graphene::app::util`, which is
//! [`app_core::util`] here; it is not a fixture suite.

use app_core::util::{price_diff_percent_string, price_to_string, uint128_amount_to_string};
use fc_base::uint128::Uint128;
use parity_vectors::{check, check_eq, graphene_require_throw};
use protocol::asset::asset::{Asset, Price};

/// `app_util_tests/uint128_amount_to_string_test`.
#[test]
fn uint128_amount_to_string_test() {
    let max_u64: Uint128 = u128::from(u64::MAX);
    let min_gt_u64: Uint128 = max_u64 + 1;
    let one_u128: Uint128 = max_u64 * 10;
    let max_u128: Uint128 = u128::MAX;

    // precision 0
    check_eq!(uint128_amount_to_string(0, 0), "0");
    check_eq!(uint128_amount_to_string(1, 0), "1");
    check_eq!(uint128_amount_to_string(100, 0), "100");
    check_eq!(uint128_amount_to_string(1024000, 0), "1024000");
    check_eq!(uint128_amount_to_string(1234567890, 0), "1234567890");
    check_eq!(uint128_amount_to_string(max_u64, 0), "18446744073709551615");
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 0),
        "18446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 0),
        "184467440737095516150"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 0),
        "340282366920938463463374607431768211455"
    );

    // precision 1
    check_eq!(uint128_amount_to_string(0, 1), "0");
    check_eq!(uint128_amount_to_string(1, 1), "0.1");
    check_eq!(uint128_amount_to_string(100, 1), "10");
    check_eq!(uint128_amount_to_string(1024000, 1), "102400");
    check_eq!(uint128_amount_to_string(1234567890, 1), "123456789");
    check_eq!(
        uint128_amount_to_string(max_u64, 1),
        "1844674407370955161.5"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 1),
        "1844674407370955161.6"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 1),
        "18446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 1),
        "34028236692093846346337460743176821145.5"
    );

    // precision 2
    check_eq!(uint128_amount_to_string(0, 2), "0");
    check_eq!(uint128_amount_to_string(1, 2), "0.01");
    check_eq!(uint128_amount_to_string(100, 2), "1");
    check_eq!(uint128_amount_to_string(1024000, 2), "10240");
    check_eq!(uint128_amount_to_string(1234567890, 2), "12345678.9");
    check_eq!(
        uint128_amount_to_string(max_u64, 2),
        "184467440737095516.15"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 2),
        "184467440737095516.16"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 2),
        "1844674407370955161.5"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 2),
        "3402823669209384634633746074317682114.55"
    );

    // precision 3
    check_eq!(uint128_amount_to_string(0, 3), "0");
    check_eq!(uint128_amount_to_string(1, 3), "0.001");
    check_eq!(uint128_amount_to_string(100, 3), "0.1");
    check_eq!(uint128_amount_to_string(1024000, 3), "1024");
    check_eq!(uint128_amount_to_string(1234567890, 3), "1234567.89");
    check_eq!(
        uint128_amount_to_string(max_u64, 3),
        "18446744073709551.615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 3),
        "18446744073709551.616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 3),
        "184467440737095516.15"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 3),
        "340282366920938463463374607431768211.455"
    );

    // precision 4
    check_eq!(uint128_amount_to_string(0, 4), "0");
    check_eq!(uint128_amount_to_string(1, 4), "0.0001");
    check_eq!(uint128_amount_to_string(100, 4), "0.01");
    check_eq!(uint128_amount_to_string(1024000, 4), "102.4");
    check_eq!(uint128_amount_to_string(1234567890, 4), "123456.789");
    check_eq!(
        uint128_amount_to_string(max_u64, 4),
        "1844674407370955.1615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 4),
        "1844674407370955.1616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 4),
        "18446744073709551.615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 4),
        "34028236692093846346337460743176821.1455"
    );

    // precision 9
    check_eq!(uint128_amount_to_string(0, 9), "0");
    check_eq!(uint128_amount_to_string(1, 9), "0.000000001");
    check_eq!(uint128_amount_to_string(100, 9), "0.0000001");
    check_eq!(uint128_amount_to_string(1024000, 9), "0.001024");
    check_eq!(uint128_amount_to_string(1234567890, 9), "1.23456789");
    check_eq!(
        uint128_amount_to_string(max_u64, 9),
        "18446744073.709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 9),
        "18446744073.709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 9),
        "184467440737.09551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 9),
        "340282366920938463463374607431.768211455"
    );

    // precision 10
    check_eq!(uint128_amount_to_string(0, 10), "0");
    check_eq!(uint128_amount_to_string(1, 10), "0.0000000001");
    check_eq!(uint128_amount_to_string(100, 10), "0.00000001");
    check_eq!(uint128_amount_to_string(1024000, 10), "0.0001024");
    check_eq!(uint128_amount_to_string(1234567890, 10), "0.123456789");
    check_eq!(
        uint128_amount_to_string(max_u64, 10),
        "1844674407.3709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 10),
        "1844674407.3709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 10),
        "18446744073.709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 10),
        "34028236692093846346337460743.1768211455"
    );

    // precision 19
    check_eq!(uint128_amount_to_string(0, 19), "0");
    check_eq!(uint128_amount_to_string(1, 19), "0.0000000000000000001");
    check_eq!(uint128_amount_to_string(100, 19), "0.00000000000000001");
    check_eq!(uint128_amount_to_string(1024000, 19), "0.0000000000001024");
    check_eq!(
        uint128_amount_to_string(1234567890, 19),
        "0.000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 19),
        "1.8446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 19),
        "1.8446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 19),
        "18.446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 19),
        "34028236692093846346.3374607431768211455"
    );

    // precision 20
    check_eq!(uint128_amount_to_string(0, 20), "0");
    check_eq!(uint128_amount_to_string(1, 20), "0.00000000000000000001");
    check_eq!(uint128_amount_to_string(100, 20), "0.000000000000000001");
    check_eq!(uint128_amount_to_string(1024000, 20), "0.00000000000001024");
    check_eq!(
        uint128_amount_to_string(1234567890, 20),
        "0.0000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 20),
        "0.18446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 20),
        "0.18446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 20),
        "1.8446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 20),
        "3402823669209384634.63374607431768211455"
    );

    // precision 21
    check_eq!(uint128_amount_to_string(0, 21), "0");
    check_eq!(uint128_amount_to_string(1, 21), "0.000000000000000000001");
    check_eq!(uint128_amount_to_string(100, 21), "0.0000000000000000001");
    check_eq!(
        uint128_amount_to_string(1024000, 21),
        "0.000000000000001024"
    );
    check_eq!(
        uint128_amount_to_string(1234567890, 21),
        "0.00000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 21),
        "0.018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 21),
        "0.018446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 21),
        "0.18446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 21),
        "340282366920938463.463374607431768211455"
    );

    // precision 38
    check_eq!(uint128_amount_to_string(0, 38), "0");
    check_eq!(
        uint128_amount_to_string(1, 38),
        "0.00000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(100, 38),
        "0.000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(1024000, 38),
        "0.00000000000000000000000000000001024"
    );
    check_eq!(
        uint128_amount_to_string(1234567890, 38),
        "0.0000000000000000000000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 38),
        "0.00000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 38),
        "0.00000000000000000018446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 38),
        "0.0000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 38),
        "3.40282366920938463463374607431768211455"
    );

    // precision 39
    check_eq!(uint128_amount_to_string(0, 39), "0");
    check_eq!(
        uint128_amount_to_string(1, 39),
        "0.000000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(100, 39),
        "0.0000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(1024000, 39),
        "0.000000000000000000000000000000001024"
    );
    check_eq!(
        uint128_amount_to_string(1234567890, 39),
        "0.00000000000000000000000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 39),
        "0.000000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 39),
        "0.000000000000000000018446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 39),
        "0.00000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 39),
        "0.340282366920938463463374607431768211455"
    );

    // precision 40
    check_eq!(uint128_amount_to_string(0, 40), "0");
    check_eq!(
        uint128_amount_to_string(1, 40),
        "0.0000000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(100, 40),
        "0.00000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(1024000, 40),
        "0.0000000000000000000000000000000001024"
    );
    check_eq!(
        uint128_amount_to_string(1234567890, 40),
        "0.000000000000000000000000000000123456789"
    );
    check_eq!(
        uint128_amount_to_string(max_u64, 40),
        "0.0000000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(min_gt_u64, 40),
        "0.0000000000000000000018446744073709551616"
    );
    check_eq!(
        uint128_amount_to_string(one_u128, 40),
        "0.000000000000000000018446744073709551615"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 40),
        "0.0340282366920938463463374607431768211455"
    );

    // precision 127
    check_eq!(uint128_amount_to_string(0, 127), "0");
    check_eq!(
        uint128_amount_to_string(1, 127),
        "0.0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(100, 127),
        "0.00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001"
    );
    check_eq!(
        uint128_amount_to_string(max_u128, 127),
        "0.0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000340282366920938463463374607431768211455"
    );
}

/// The `price(asset(a), asset(b))` value of the C++ loops.
fn price_of(base: i64, quote: i64) -> Price {
    Price::new(
        Asset::new(base, protocol::types::ids::AssetId::default()),
        Asset::new(quote, protocol::types::ids::AssetId::default()),
    )
}

/// `app_util_tests/price_to_string_throws`.
#[test]
fn price_to_string_throws() {
    let m = i64::MAX;
    let n = -1i64;
    let x = m / 10000;
    let y = m / 2;
    let z = m - 1;

    let a = [n, 0, 1, 2, 3, 10, 200, x, y, z, m];
    let mut p = [[Price::default(); 11]; 11];
    for i in 0..11 {
        for j in 0..11 {
            p[i][j] = price_of(a[i], a[j]);
        }
    }

    for i in 0..11 {
        for j in 0..11 {
            let pr = p[i][j];
            if i == 0 {
                graphene_require_throw!(price_to_string(&p[i][j], 0, 0));
            } else if i == 1 {
                check_eq!(price_to_string(&p[i][j], 0, 0).unwrap(), "0");
                check_eq!(price_to_string(&p[i][j], 0, 19).unwrap(), "0");
                check_eq!(price_to_string(&p[i][j], 19, 0).unwrap(), "0");
                check_eq!(price_to_string(&p[i][j], 19, 19).unwrap(), "0");
                check_eq!(price_to_string(&p[i][j], 20, 20).unwrap(), "0");
            } else {
                graphene_require_throw!(price_to_string(&p[i][j], 20, 0));
                graphene_require_throw!(price_to_string(&p[i][j], 0, 20));
            }
            // The C++ wraps this part in try/catch to report the exception; here the
            // assertion macros panic with the same message, so no catch is needed.
            if pr.base.amount.get() == 0 || (pr.base.amount.get() > 0 && pr.quote.amount.get() >= 0)
            {
                check!(!price_to_string(&pr, 0, 0).unwrap().is_empty());
                check!(!price_to_string(&pr, 0, 1).unwrap().is_empty());
                check!(!price_to_string(&pr, 0, 2).unwrap().is_empty());
                check!(!price_to_string(&pr, 0, 8).unwrap().is_empty());
                check!(!price_to_string(&pr, 0, 19).unwrap().is_empty());
                check!(!price_to_string(&pr, 1, 0).unwrap().is_empty());
                check!(!price_to_string(&pr, 1, 15).unwrap().is_empty());
                check!(!price_to_string(&pr, 2, 6).unwrap().is_empty());
                check!(!price_to_string(&pr, 2, 10).unwrap().is_empty());
                check!(!price_to_string(&pr, 5, 0).unwrap().is_empty());
                check!(!price_to_string(&pr, 9, 1).unwrap().is_empty());
                check!(!price_to_string(&pr, 9, 9).unwrap().is_empty());
                check!(!price_to_string(&pr, 9, 19).unwrap().is_empty());
                check!(!price_to_string(&pr, 18, 10).unwrap().is_empty());
                check!(!price_to_string(&pr, 18, 13).unwrap().is_empty());
                check!(!price_to_string(&pr, 18, 19).unwrap().is_empty());
                check!(!price_to_string(&pr, 19, 0).unwrap().is_empty());
                check!(!price_to_string(&pr, 19, 7).unwrap().is_empty());
                check!(!price_to_string(&pr, 19, 19).unwrap().is_empty());
                let new_price = p[j][i];
                if pr.quote.amount.get() >= 0 {
                    check!(
                        !price_diff_percent_string(&pr, &new_price)
                            .unwrap()
                            .is_empty()
                    );
                } else {
                    graphene_require_throw!(price_diff_percent_string(&pr, &new_price));
                }
            } else {
                graphene_require_throw!(price_to_string(&pr, 0, 0));
            }
        }
    }
}

/// `app_util_tests/price_to_string_verify`.
#[test]
fn price_to_string_verify() {
    check_eq!(price_to_string(&price_of(1, 1), 0, 0).unwrap(), "1");
    check_eq!(price_to_string(&price_of(10, 10), 0, 0).unwrap(), "1");
    let mx = i64::MAX;
    check_eq!(price_to_string(&price_of(mx, mx), 0, 0).unwrap(), "1");
    check_eq!(
        price_to_string(&price_of(1, mx), 0, 0).unwrap(),
        "0.0000000000000000001"
    );
    check_eq!(
        price_to_string(&price_of(mx, 1), 0, 0).unwrap(),
        "9223372036854775807"
    );
}
