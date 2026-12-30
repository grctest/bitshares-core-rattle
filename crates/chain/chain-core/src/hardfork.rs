//! Hardfork activation times, the subset of the generated `hardfork.hpp` that
//! this wave needs.
//!
//! The C++ generates `hardfork.hpp` from `libraries/chain/hardfork.d/*.hf`.
//! These functions keep the macro names and values of the files they come
//! from; the rest of the header is added as the waves that need it are ported.

use crate::helpers::TimePointSec;

/// `HARDFORK_483_TIME` (`483.hf`): operation history numbering change.
pub fn hardfork_483_time() -> TimePointSec {
    TimePointSec::new(1_450_378_800)
}

/// `HARDFORK_CORE_584_TIME` (`CORE_584.hf`): owner keys of non-immediately
/// required accounts can authorize a transaction.
pub fn hardfork_core_584_time() -> TimePointSec {
    TimePointSec::new(1_556_028_120)
}

/// `HARDFORK_CORE_1270_TIME` (`CORE_1270.hf`): call price is inconsistent when
/// MCR changed.
pub fn hardfork_core_1270_time() -> TimePointSec {
    TimePointSec::new(1_556_028_120)
}

/// `HARDFORK_CORE_1573_TIME` (`CORE_1573.hf`): check transaction size.
pub fn hardfork_core_1573_time() -> TimePointSec {
    TimePointSec::new(1_556_028_120)
}

/// `HARDFORK_CORE_210_TIME` (`CORE_210.hf`): check authorities on
/// `custom_operation`.
pub fn hardfork_core_210_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `MUST_IGNORE_CUSTOM_OP_REQD_AUTHS(chain_time)`: before hardfork 210,
/// `custom_operation`'s `required_auths` field was ignored.
pub fn must_ignore_custom_op_reqd_auths(chain_time: TimePointSec) -> bool {
    chain_time <= hardfork_core_210_time()
}

/// `HARDFORK_533_TIME` (`533.hf`): witness voting authority change.
pub fn hardfork_533_time() -> TimePointSec {
    TimePointSec::new(1_456_250_400)
}

/// `HARDFORK_607_TIME` (`607.hf`): negative worker votes.
pub fn hardfork_607_time() -> TimePointSec {
    TimePointSec::new(1_458_752_400)
}

/// `HARDFORK_613_TIME` (`613.hf`): annual members are deprecated.
pub fn hardfork_613_time() -> TimePointSec {
    TimePointSec::new(1_458_752_400)
}

/// `HARDFORK_615_TIME` (`615.hf`): the price feed expiration check is fixed.
pub fn hardfork_615_time() -> TimePointSec {
    TimePointSec::new(1_458_752_400)
}

/// `HARDFORK_CORE_184_TIME` (`CORE_184.hf`): something-for-nothing force
/// settlement.
pub fn hardfork_core_184_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_342_TIME` (`CORE_342.hf`): better force-settlement
/// rounding.
pub fn hardfork_core_342_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_343_TIME` (`CORE_343.hf`): call order price recalculation.
pub fn hardfork_core_343_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_518_TIME` (`CORE_518.hf`): clear expired feeds.
pub fn hardfork_core_518_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_606_TIME` (`CORE_606.hf`): feed always triggers a call
/// check.
pub fn hardfork_core_606_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_868_890_TIME` (`CORE_868_890.hf`): inconsistent price feeds.
pub fn hardfork_core_868_890_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_1465_TIME` (`CORE_1465.hf`): correct `max_supply`.
pub fn hardfork_core_1465_time() -> TimePointSec {
    TimePointSec::new(1_556_028_120)
}

/// `HARDFORK_CORE_2103_TIME` (`CORE_2103.hf`): correct the supply of BTS.
pub fn hardfork_core_2103_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_2262_TIME` (`CORE_2262.hf`): remove the voting power of
/// liquid BTS and tickets.
pub fn hardfork_core_2262_time() -> TimePointSec {
    TimePointSec::new(1_601_312_520)
}

/// `HARDFORK_CORE_2281_TIME` (`CORE_2281.hf`): cancel collateral bids of
/// assets that disabled bidding.
pub fn hardfork_core_2281_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2290_TIME` (`CORE_2290.hf`): use the initial collateral
/// ratio when reviving a black-swanned asset.
pub fn hardfork_core_2290_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2481_TIME` (`CORE_2481.hf`): match call orders with force
/// settlements.
pub fn hardfork_core_2481_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2582_TIME` (`CORE_2582.hf`): price feed issues.
pub fn hardfork_core_2582_time() -> TimePointSec {
    TimePointSec::new(1_656_203_698)
}

/// `HARDFORK_CORE_2591_TIME` (`CORE_2591.hf`): tighter peg when the
/// collateral price rises and a settlement fund or order exists.
pub fn hardfork_core_2591_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_436_TIME` (`436.hf`): prevent a margin call from being triggered
/// unless the feed is below the call price.
pub fn hardfork_436_time() -> TimePointSec {
    TimePointSec::new(1_450_288_800)
}

/// `HARDFORK_445_TIME` (`445.hf`): refund create-order fees on cancel.
pub fn hardfork_445_time() -> TimePointSec {
    TimePointSec::new(1_450_288_800)
}

/// `HARDFORK_453_TIME` (`453.hf`): retroactively correct referral percentages.
pub fn hardfork_453_time() -> TimePointSec {
    TimePointSec::new(1_450_288_800)
}

/// `HARDFORK_555_TIME` (`555.hf`): buyback accounts and deferred culling.
pub fn hardfork_555_time() -> TimePointSec {
    TimePointSec::new(1_456_250_400)
}

/// `HARDFORK_CORE_583_TIME` (`CORE_583.hf`): allow increasing collateral
/// without a margin call.
pub fn hardfork_core_583_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_216_TIME` (`CORE_216.hf`): process to reset a smartcoin
/// after a black swan.
pub fn hardfork_core_216_time() -> TimePointSec {
    TimePointSec::new(1_512_747_600)
}

/// `HARDFORK_CORE_338_TIME` (`CORE_338.hf`): better rounding when matching.
pub fn hardfork_core_338_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_604_TIME` (`CORE_604.hf`): fees can be paid in other assets.
pub fn hardfork_core_604_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_625_TIME` (`CORE_625.hf`): apply_order after 338/625.
pub fn hardfork_core_625_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_834_TIME` (`CORE_834.hf`): target collateral ratio option.
pub fn hardfork_core_834_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_973_TIME` (`CORE_973.hf`): asset authorization checks in
/// evaluators.
pub fn hardfork_core_973_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_1604_TIME` (`CORE_1604.hf`): the limit-order-update
/// operation.
pub fn hardfork_core_1604_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_CORE_1669_TIME` (`CORE_1669.hf`): stop using call price when
/// globally settling.
pub fn hardfork_core_1669_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_1692_TIME` (`CORE_1692.hf`): bid-collateral validation.
pub fn hardfork_core_1692_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_1774_TIME` (`CORE_1774.hf`): a less restrictive market-fee check.
pub fn hardfork_core_1774_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_1780_TIME` (`CORE_1780.hf`): settle-order market fees are
/// shared with the referral program.
pub fn hardfork_core_1780_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_1800_TIME` (`CORE_1800.hf`): temp-account market-fee
/// sharing.
pub fn hardfork_core_1800_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_BSIP_86_TIME` (`BSIP_86.hf`): share market fees with the
/// network.
pub fn hardfork_bsip_86_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_453_TIME` (`CORE_453.hf`): multiple limit order and call
/// order matching issue.
pub fn hardfork_core_453_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_460_TIME` (`CORE_460.hf`): price feeds can cause black
/// swans in prediction markets.
pub fn hardfork_core_460_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_2467_TIME` (`CORE_2467.hf`): alternative black-swan
/// response methods.
pub fn hardfork_core_2467_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2535_TIME` (`CORE_2535.hf`): the `on_fill` extension of
/// limit order operations.
pub fn hardfork_core_2535_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_385_TIME` (`385.hf`): asset symbols with a dot.
pub fn hardfork_385_time() -> TimePointSec {
    TimePointSec::new(1_445_558_400)
}

/// `HARDFORK_480_TIME` (`480.hf`): validate the core exchange rate of feeds.
pub fn hardfork_480_time() -> TimePointSec {
    TimePointSec::new(1_450_378_800)
}

/// `HARDFORK_563_TIME` (`563.hf`): route confidential fees to FBA accumulators.
pub fn hardfork_563_time() -> TimePointSec {
    TimePointSec::new(1_456_250_400)
}

/// `HARDFORK_CORE_143_TIME` (`core-143.hf`): vote for existing objects only.
pub fn hardfork_core_143_time() -> TimePointSec {
    TimePointSec::new(1_512_747_600)
}

/// `HARDFORK_CORE_1468_TIME` (`core-1468.hf`): HTLC operations.
pub fn hardfork_core_1468_time() -> TimePointSec {
    TimePointSec::new(1_556_028_120)
}

/// `HARDFORK_CORE_429_TIME` (`CORE_429.hf`): odd asset-create fees.
pub fn hardfork_core_429_time() -> TimePointSec {
    TimePointSec::new(1_512_747_600)
}

/// `HARDFORK_CORE_199_TIME` (`CORE_199.hf`): issuer updates go through
/// `asset_update_issuer_operation`.
pub fn hardfork_core_199_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_214_TIME` (`CORE_214.hf`): nested proposal updates.
pub fn hardfork_core_214_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_1479_TIME` (`CORE_1479.hf`): proposal update/delete of a
/// future id.
pub fn hardfork_core_1479_time() -> TimePointSec {
    TimePointSec::new(1_545_436_800)
}

/// `HARDFORK_CORE_922_931_TIME` (`CORE_922_931.hf`): backing asset checks.
pub fn hardfork_core_922_931_time() -> TimePointSec {
    TimePointSec::new(1_532_008_920)
}

/// `HARDFORK_CORE_2282_TIME` (`CORE_2282.hf`): bitasset update after a global
/// settlement.
pub fn hardfork_core_2282_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2295_TIME` (`CORE_2295.hf`): no `from` authorization check
/// in `override_transfer`.
pub fn hardfork_core_2295_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2350_TIME` (`CORE_2350.hf`): liquidity pool market
/// whitelist checks.
pub fn hardfork_core_2350_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2351_TIME` (`CORE_2351.hf`): SameT fund operations.
pub fn hardfork_core_2351_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2362_TIME` (`CORE_2362.hf`): credit offer operations.
pub fn hardfork_core_2362_time() -> TimePointSec {
    TimePointSec::new(1_641_909_720)
}

/// `HARDFORK_CORE_2587_TIME` (`CORE_2587.hf`): force settlement with a null
/// feed.
pub fn hardfork_core_2587_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_CORE_2595_TIME` (`CORE_2595.hf`): credit deal update and
/// auto-repay.
pub fn hardfork_core_2595_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_CORE_2604_TIME` (`CORE_2604.hf`): liquidity pool update.
pub fn hardfork_core_2604_time() -> TimePointSec {
    TimePointSec::new(1_700_143_200)
}

/// `HARDFORK_LIQUIDITY_POOL_TIME` (`LIQUIDITY_POOL.hf`): liquidity pools.
pub fn hardfork_liquidity_pool_time() -> TimePointSec {
    TimePointSec::new(1_601_312_520)
}

/// `HARDFORK_BSIP_40_TIME` (`BSIP_40.hf`): custom active authorities.
pub fn hardfork_bsip_40_time() -> TimePointSec {
    TimePointSec::new(1_893_456_000)
}

/// `HARDFORK_BSIP_48_75_TIME` (`BSIP_48_75.hf`): new issuer permissions.
pub fn hardfork_bsip_48_75_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_BSIP_77_TIME` (`BSIP_77.hf`): initial collateral ratio in feeds.
pub fn hardfork_bsip_77_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_BSIP_81_TIME` (`BSIP_81.hf`): taker fee percent.
pub fn hardfork_bsip_81_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_BSIP_85_TIME` (`BSIP_85.hf`): maker fee discount.
pub fn hardfork_bsip_85_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_BSIP64_TIME` (`CORE_BSIP64.hf`): HTLC memo and HASH160.
pub fn hardfork_core_bsip64_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_BSIP74_TIME` (`CORE_BSIP74.hf`): margin call fee ratio.
pub fn hardfork_core_bsip74_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_BSIP87_TIME` (`CORE_BSIP87.hf`): force settle fee percent.
pub fn hardfork_core_bsip87_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

/// `HARDFORK_CORE_BSIP_87_74_COLLATFEE_TIME` (`CORE_BSIP_87_74_COLLATFEE.hf`):
/// collateral-denominated fee claiming.
pub fn hardfork_core_bsip_87_74_collatfee_time() -> TimePointSec {
    TimePointSec::new(1_596_117_300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_the_hf_files() {
        assert_eq!(hardfork_483_time(), TimePointSec::new(1_450_378_800));
        assert_eq!(hardfork_core_584_time(), TimePointSec::new(1_556_028_120));
        assert_eq!(hardfork_core_1270_time(), TimePointSec::new(1_556_028_120));
        assert_eq!(hardfork_core_1573_time(), TimePointSec::new(1_556_028_120));
        assert_eq!(hardfork_core_210_time(), TimePointSec::new(1_596_117_300));
        assert!(must_ignore_custom_op_reqd_auths(hardfork_core_210_time()));
        assert!(!must_ignore_custom_op_reqd_auths(TimePointSec::new(
            1_596_117_301
        )));
    }
}
