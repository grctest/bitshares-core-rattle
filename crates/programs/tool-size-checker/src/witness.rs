//! The C++ program's throw-away witness simulation.
//!
//! It fills fifty buckets with 30 days of one-second blocks and prints the
//! spread, the expected count and the deviation of the least-used witness.
//! The result is random noise, but it is cheap to port and its arithmetic is
//! easy to test. The generator is [`GlibcRand`], i.e. the Linux `rand()`.

use crate::glibc_rand::GlibcRand;

/// One second per block, for 30 days.
pub const BLOCKS: u64 = 60 * 60 * 24 * 30;
/// The witness count of the C++ program.
pub const WITNESSES: usize = 50;

/// What the C++ `idump`s after the simulation.
#[derive(Clone, Debug, PartialEq)]
pub struct WitnessStats {
    /// The sorted bucket counts.
    pub witnesses: Vec<u64>,
    /// `witnesses.back() - witnesses.front()`.
    pub spread: u64,
    /// `BLOCKS / WITNESSES`, an integer division.
    pub expected: u64,
    /// `(expected - witnesses.front()) / (BLOCKS / WITNESSES as double)`.
    pub deviation: f64,
}

/// Run the simulation with the C library generator.
pub fn simulate() -> WitnessStats {
    simulate_with(&mut GlibcRand::with_default_seed())
}

/// Run the simulation with a given generator.
pub fn simulate_with(generator: &mut GlibcRand) -> WitnessStats {
    let mut witnesses = vec![0u64; WITNESSES];
    for _ in 0..BLOCKS {
        let index = (generator.rand() as u32 % WITNESSES as u32) as usize;
        witnesses[index] += 1;
    }
    witnesses.sort();
    let expected = BLOCKS / WITNESSES as u64;
    let spread = witnesses[witnesses.len() - 1] - witnesses[0];
    let deviation = (expected as f64 - witnesses[0] as f64) / expected as f64;
    WitnessStats {
        witnesses,
        spread,
        expected,
        deviation,
    }
}

/// `fc::variant(std::vector<uint64_t>).as_string()`: a compact JSON array.
pub fn format_witnesses(witnesses: &[u64]) -> String {
    let mut out = String::from("[");
    for (index, value) in witnesses.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push_str(&value.to_string());
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_block_lands_in_one_bucket() {
        let stats = simulate();
        assert_eq!(stats.witnesses.len(), WITNESSES);
        assert_eq!(stats.witnesses.iter().sum::<u64>(), BLOCKS);
    }

    #[test]
    fn the_buckets_are_sorted_and_the_derived_values_follow() {
        let stats = simulate();
        let mut sorted = stats.witnesses.clone();
        sorted.sort();
        assert_eq!(sorted, stats.witnesses);
        assert_eq!(stats.expected, 51840);
        assert_eq!(
            stats.spread,
            stats.witnesses[WITNESSES - 1] - stats.witnesses[0]
        );
        assert_eq!(
            stats.deviation,
            (stats.expected as f64 - stats.witnesses[0] as f64) / stats.expected as f64
        );
    }

    #[test]
    fn the_simulation_is_reproducible() {
        assert_eq!(simulate(), simulate());
    }

    #[test]
    fn a_vector_formats_as_json() {
        assert_eq!(format_witnesses(&[]), "[]");
        assert_eq!(format_witnesses(&[1]), "[1]");
        assert_eq!(format_witnesses(&[1, 2, 3]), "[1,2,3]");
    }
}
