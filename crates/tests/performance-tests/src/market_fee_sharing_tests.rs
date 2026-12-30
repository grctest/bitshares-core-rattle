//! Port of `tests/performance/market_fee_sharing_tests.cpp`.
//!
//! One case, `mfs_performance_test`, a benchmark of market-fee sharing.

/// `market_fee_sharing_tests/mfs_performance_test`: 3,000 registrators, each
/// a lifetime member, one market-fee-charging USD asset, 3,000 traders, then
/// 20 iterations of matching sell orders; finally every registrator must have
/// earned a market-fee reward.
///
/// Not ported: it is a benchmark (it logs the elapsed milliseconds), it is
/// sized to run for minutes, and it needs fixture helpers the port does not
/// have (`create_user_issued_asset` with `additional_asset_options_t`,
/// `create_sell_order` without a fee core-exchange rate, and
/// `get_market_fee_reward`). The ported fixture has the simpler
/// `create_sell_order` and no market-fee reward helper outside the chain
/// tests.
#[test]
#[ignore = "benchmark: 3000 registrators x 20 iterations of order matching, and its fixture helpers (additional asset options, market-fee reward) are not in parity-vectors"]
fn mfs_performance_test() {
    // The C++:
    //
    //   ACTORS((issuer));
    //   const unsigned int accounts = 3000;
    //   const unsigned int iterations = 20;
    //   // create registrator0..2999, fund each with 1000000 CORE and upgrade
    //   // each to lifetime member
    //   additional_asset_options_t options;
    //   options.value.reward_percent = 2 * GRAPHENE_1_PERCENT;
    //   const auto usd = create_user_issued_asset( "USD", issuer,
    //         charge_market_fee, price(asset(1, asset_id_type(1)), asset(1)),
    //         1, 20 * GRAPHENE_1_PERCENT, options );
    //   issue_uia(issuer, usd.amount(iterations * accounts * 2000));
    //   // create account0..2999 with registrator_i as referrer and registrar,
    //   // fund each and give each iterations * 2000 USD
    //   for (i in 0..iterations)
    //      for (j in 0..accounts) {
    //         create_sell_order(traders[j], usd.amount(2000), asset(1));
    //         create_sell_order(traders[accounts - j - 1], asset(1), usd.amount(1000));
    //      }
    //   // the only assertion:
    //   for (i in 0..accounts)
    //      BOOST_CHECK_GT( get_market_fee_reward(registrators[i], usd), 0 );
}
