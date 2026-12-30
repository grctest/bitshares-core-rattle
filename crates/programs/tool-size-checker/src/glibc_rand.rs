//! The C library `rand()` sequence that the C++ program uses.
//!
//! `rand()` is not portable: each C library has its own generator. The
//! reference build is Linux, where `rand()` is glibc's `random()` with the
//! default seed 1 and the default 31-integer additive-feedback state, so this
//! module ports exactly that (`stdlib/random_r.c`).
//!
//! The state update is `*fptr += *rptr` over 32-bit words, and the result is
//! the updated word shifted right by one, which keeps it in `0..=i32::MAX`.
//! Seeding fills the 31 words with the classic Park-Miller recurrence
//! (`x = 16807 * x % 2147483647`, with the Schrage split to stay in 32 bits)
//! and then discards the first 310 outputs, as glibc does.
//!
//! This is only used to reproduce the C++ program's throw-away witness
//! simulation; nothing in the protocol depends on it.

/// `RAND_DEG`: the number of state words of glibc's default generator.
pub const RAND_DEG: usize = 31;
/// `RAND_SEP`: the distance between the front and rear pointers.
pub const RAND_SEP: usize = 3;

/// A `rand()` stream with glibc's default generator.
#[derive(Clone, Debug)]
pub struct GlibcRand {
    state: [i32; RAND_DEG],
    front: usize,
    rear: usize,
}

impl GlibcRand {
    /// `srand(seed)` / `srandom_r` for the default state type.
    pub fn new(seed: u32) -> Self {
        let mut state = [0i32; RAND_DEG];
        // glibc stores the seed in an int32_t; only 31 bits are used.
        state[0] = seed as u32 as i32;
        for index in 1..RAND_DEG {
            let previous = state[index - 1];
            let hi = previous / 127773;
            let lo = previous % 127773;
            let mut word = 16807 * lo - 2836 * hi;
            if word < 0 {
                word += 2147483647;
            }
            state[index] = word;
        }
        let mut generator = GlibcRand {
            state,
            front: RAND_SEP,
            rear: 0,
        };
        // `for (i = 0; i < 10 * rand_deg; ++i) random_r();`
        for _ in 0..10 * RAND_DEG {
            generator.next_i32();
        }
        generator
    }

    /// The generator `rand()` starts with: seed 1.
    pub fn with_default_seed() -> Self {
        GlibcRand::new(1)
    }

    /// `random_r()`: the next non-negative 31-bit value.
    pub fn next_i32(&mut self) -> i32 {
        let sum = (self.state[self.front] as u32).wrapping_add(self.state[self.rear] as u32);
        self.state[self.front] = sum as i32;
        let result = (sum >> 1) as i32;
        self.front += 1;
        if self.front >= RAND_DEG {
            self.front = 0;
        }
        self.rear += 1;
        if self.rear >= RAND_DEG {
            self.rear = 0;
        }
        result
    }

    /// `rand()`: the same value, as `int`.
    pub fn rand(&mut self) -> i32 {
        self.next_i32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first ten `rand()` values of a glibc process that never calls
    /// `srand`, i.e. with the default seed 1.
    #[test]
    fn matches_glibc_with_seed_one() {
        let mut generator = GlibcRand::with_default_seed();
        let expected = [
            1804289383, 846930886, 1681692777, 1714636915, 1957747793, 424238335, 719885386,
            1649760492, 596516649, 1189641421,
        ];
        for value in expected {
            assert_eq!(generator.rand(), value);
        }
    }

    #[test]
    fn explicit_seed_one_is_the_default() {
        let mut a = GlibcRand::new(1);
        let mut b = GlibcRand::with_default_seed();
        for _ in 0..100 {
            assert_eq!(a.rand(), b.rand());
        }
    }

    #[test]
    fn values_are_non_negative() {
        let mut generator = GlibcRand::new(7);
        for _ in 0..10_000 {
            assert!(generator.rand() >= 0);
        }
    }
}
