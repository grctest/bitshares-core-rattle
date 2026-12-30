//! `vote_counter`: scaled vote totals for an authority, from
//! `libraries/chain/include/graphene/chain/vote_count.hpp`.
//!
//! The counter scales every weight by the same power of two, chosen from the
//! largest weight so that the total fits a `uint32_t` and each weight fits a
//! `weight_type` (`uint16_t`). The scaled weights are what the authority stores.

use protocol::auth::authority::{Authority, AuthorityMember};
use protocol::types::hash_types::WeightType;

/// `vote_counter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoteCounter {
    /// The last weight added, for the scaling invariant.
    pub last_votes: u64,
    /// The sum of the scaled weights.
    pub total_votes: u64,
    /// The right shift applied to weights, or -1 before the first one.
    pub bitshift: i8,
    /// The authority being built.
    pub auth: Authority,
}

impl Default for VoteCounter {
    fn default() -> Self {
        VoteCounter {
            last_votes: u64::MAX,
            total_votes: 0,
            bitshift: -1,
            auth: Authority::default(),
        }
    }
}

/// `boost::multiprecision::detail::find_msb`: the index of the highest set bit.
fn find_msb(value: u64) -> u32 {
    63 - value.leading_zeros()
}

impl VoteCounter {
    pub fn new() -> Self {
        VoteCounter::default()
    }

    /// `add(who, votes)`: scale the weight and add it to the authority.
    ///
    /// The C++ `assert`s become panics: they are invariants of the algorithm,
    /// not consensus errors. Weights must arrive in non-increasing order.
    pub fn add(&mut self, who: AuthorityMember, votes: u64) {
        if votes == 0 {
            return;
        }
        assert!(votes <= self.last_votes, "votes are added in descending order");
        self.last_votes = votes;
        if self.bitshift == -1 {
            self.bitshift = (find_msb(votes) as i32 - 15).max(0) as i8;
        }
        let scaled_votes = (votes >> self.bitshift as u8).max(1);
        assert!(
            scaled_votes <= WeightType::MAX as u64,
            "a scaled weight does not fit weight_type"
        );
        self.total_votes += scaled_votes;
        assert!(
            self.total_votes <= u32::MAX as u64,
            "the total vote weight does not fit uint32_t"
        );
        let weight = scaled_votes as WeightType;
        match who {
            AuthorityMember::Account(account) => self.auth.add_account_authority(account, weight),
            AuthorityMember::Key(key) => self.auth.add_key_authority(key, weight),
            AuthorityMember::Address(address) => self.auth.add_address_authority(address, weight),
        }
    }

    /// `finish(out_auth)`: write the authority if there is at least one vote.
    ///
    /// The threshold is more than half of the total weight.
    pub fn finish(&self, out_auth: &mut Authority) {
        if self.total_votes == 0 {
            return;
        }
        assert!(self.total_votes <= u32::MAX as u64);
        let weight = self.total_votes as u32;
        let weight = (weight >> 1) + 1;
        let mut auth = self.auth.clone();
        auth.weight_threshold = weight;
        *out_auth = auth;
    }

    /// `is_empty()`.
    pub fn is_empty(&self) -> bool {
        self.total_votes == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::types::ids::AccountId;

    fn account(instance: u64) -> AuthorityMember {
        AuthorityMember::Account(AccountId::new(instance).unwrap())
    }

    #[test]
    fn weights_are_scaled_once_from_the_largest() {
        let mut counter = VoteCounter::new();
        assert!(counter.is_empty());
        // 100_000 has its msb at 16, so the shift is 1.
        counter.add(account(1), 100_000);
        assert_eq!(counter.bitshift, 1);
        assert_eq!(counter.total_votes, 50_000);
        // A smaller weight is shifted by the same amount, and at least 1.
        counter.add(account(2), 3);
        assert_eq!(counter.total_votes, 50_001);
        counter.add(account(3), 0);
        assert_eq!(counter.total_votes, 50_001, "zero weights are ignored");

        let mut auth = Authority::default();
        counter.finish(&mut auth);
        assert_eq!(auth.weight_threshold, 25_001);
        assert_eq!(auth.account_auths.len(), 2);
    }

    #[test]
    fn small_weights_do_not_shift() {
        let mut counter = VoteCounter::new();
        counter.add(account(1), 1 << 15);
        assert_eq!(counter.bitshift, 0);
        assert_eq!(counter.total_votes, 1 << 15);

        // Below 2^15 the shift stays 0 and the weight is kept as is.
        let mut counter = VoteCounter::new();
        counter.add(account(1), 10);
        assert_eq!(counter.bitshift, 0);
        assert_eq!(counter.total_votes, 10);
    }

    #[test]
    fn finishing_an_empty_counter_leaves_the_authority() {
        let mut auth = Authority::with_threshold(7);
        VoteCounter::new().finish(&mut auth);
        assert_eq!(auth.weight_threshold, 7);
    }
}
