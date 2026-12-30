//! CityHash128, ported from `libraries/fc/src/crypto/city.cpp`.
//!
//! Lives in `platform-crypto` so both `fc-crypto` and `fc-base`'s GELF
//! appender can use it without a dependency cycle; `fc_crypto::city`
//! re-exports this module.
//!
//! `city_hash64`, `city_hash128` and `city_hash_crc_128` (including the
//! `CityHashCrc256` path for inputs above 900 bytes) are ported. The CRC-32C
//! step uses `crate::crc::crc32c_u64`, the same algorithm as the
//! SSE4.2 intrinsic. The vectors live in `net-peer`'s conformance tests.

const K0: u64 = 0xc3a5_c85c_97cb_3127;
const K1: u64 = 0xb492_b66f_be98_f273;
const K2: u64 = 0x9ae1_6a3b_2f90_404f;

/// Stands in for `fc::uint128_t`: `hi` is the high 64 bits, `lo` the low.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uint128 {
    pub hi: u64,
    pub lo: u64,
}

impl Uint128 {
    fn new(hi: u64, lo: u64) -> Self {
        Self { hi, lo }
    }
}

fn fetch64(s: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(s[at..at + 8].try_into().unwrap())
}

fn fetch32(s: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(s[at..at + 4].try_into().unwrap())
}

fn hash128_to_64(x: Uint128) -> u64 {
    const K_MUL: u64 = 0x9ddf_ea08_eb38_2d69;
    let mut a = (x.lo ^ x.hi).wrapping_mul(K_MUL);
    a ^= a >> 47;
    let mut b = (x.hi ^ a).wrapping_mul(K_MUL);
    b ^= b >> 47;
    b.wrapping_mul(K_MUL)
}

fn rotate(val: u64, shift: u32) -> u64 {
    if shift == 0 {
        val
    } else {
        (val >> shift) | (val << (64 - shift))
    }
}

fn shift_mix(val: u64) -> u64 {
    val ^ (val >> 47)
}

fn hash_len16(u: u64, v: u64) -> u64 {
    hash128_to_64(Uint128::new(u, v))
}

fn hash_len16_mul(u: u64, v: u64, mul: u64) -> u64 {
    let mut a = (u ^ v).wrapping_mul(mul);
    a ^= a >> 47;
    let mut b = (v ^ a).wrapping_mul(mul);
    b ^= b >> 47;
    b.wrapping_mul(mul)
}

fn hash_len0to16(s: &[u8]) -> u64 {
    let len = s.len();
    if len >= 8 {
        let mul = K2.wrapping_add((len as u64).wrapping_mul(2));
        let a = fetch64(s, 0).wrapping_add(K2);
        let b = fetch64(s, len - 8);
        let c = rotate(b, 37).wrapping_mul(mul).wrapping_add(a);
        let d = rotate(a, 25).wrapping_add(b).wrapping_mul(mul);
        hash_len16_mul(c, d, mul)
    } else if len >= 4 {
        let mul = K2.wrapping_add((len as u64).wrapping_mul(2));
        let a = u64::from(fetch32(s, 0));
        hash_len16_mul(
            (len as u64).wrapping_add(a << 3),
            u64::from(fetch32(s, len - 4)),
            mul,
        )
    } else if len > 0 {
        let a = u32::from(s[0]);
        let b = u32::from(s[len >> 1]);
        let c = u32::from(s[len - 1]);
        let y = a.wrapping_add(b << 8);
        let z = (len as u32).wrapping_add(c << 2);
        shift_mix(u64::from(y).wrapping_mul(K2) ^ u64::from(z).wrapping_mul(K0))
            .wrapping_mul(K2)
    } else {
        K2
    }
}

fn weak_hash_len32_with_seeds(w: u64, x: u64, y: u64, z: u64, a: u64, b: u64) -> (u64, u64) {
    let mut a = a.wrapping_add(w);
    let mut b = rotate(b.wrapping_add(a).wrapping_add(z), 21);
    let c = a;
    a = a.wrapping_add(x);
    a = a.wrapping_add(y);
    b = b.wrapping_add(rotate(a, 44));
    (a.wrapping_add(z), b.wrapping_add(c))
}

fn weak_hash_len32_with_seeds_slice(s: &[u8], at: usize, a: u64, b: u64) -> (u64, u64) {
    weak_hash_len32_with_seeds(
        fetch64(s, at),
        fetch64(s, at + 8),
        fetch64(s, at + 16),
        fetch64(s, at + 24),
        a,
        b,
    )
}

fn city_murmur(s: &[u8], seed: Uint128) -> Uint128 {
    let mut a = seed.lo;
    let mut b = seed.hi;
    let mut c;
    let mut d;
    let mut l = s.len() as i64 - 16;
    if l <= 0 {
        a = shift_mix(a.wrapping_mul(K1)).wrapping_mul(K1);
        c = b.wrapping_mul(K1).wrapping_add(hash_len0to16(s));
        d = shift_mix(a.wrapping_add(if s.len() >= 8 { fetch64(s, 0) } else { c }));
    } else {
        c = hash_len16(fetch64(s, s.len() - 8).wrapping_add(K1), a);
        d = hash_len16(
            b.wrapping_add(s.len() as u64),
            c.wrapping_add(fetch64(s, s.len() - 16)),
        );
        a = a.wrapping_add(d);
        let mut at = 0;
        loop {
            a ^= shift_mix(fetch64(s, at).wrapping_mul(K1)).wrapping_mul(K1);
            a = a.wrapping_mul(K1);
            b ^= a;
            c ^= shift_mix(fetch64(s, at + 8).wrapping_mul(K1)).wrapping_mul(K1);
            c = c.wrapping_mul(K1);
            d ^= c;
            at += 16;
            l -= 16;
            if l <= 0 {
                break;
            }
        }
    }
    a = hash_len16(a, c);
    b = hash_len16(d, b);
    Uint128::new(a ^ b, hash_len16(b, a))
}

fn city_hash128_with_seed(s: &[u8], seed: Uint128) -> Uint128 {
    if s.len() < 128 {
        return city_murmur(s, seed);
    }

    let mut v: (u64, u64) = (0, 0);
    let mut w: (u64, u64) = (0, 0);
    let mut x = seed.lo;
    let mut y = seed.hi;
    let mut z = (s.len() as u64).wrapping_mul(K1);
    v.0 = rotate(y ^ K1, 49).wrapping_mul(K1).wrapping_add(fetch64(s, 0));
    v.1 = rotate(v.0, 42).wrapping_mul(K1).wrapping_add(fetch64(s, 8));
    w.0 = rotate(y.wrapping_add(z), 35).wrapping_mul(K1).wrapping_add(x);
    w.1 = rotate(x.wrapping_add(fetch64(s, 88)), 53).wrapping_mul(K1);

    let mut at = 0;
    let mut remaining = s.len();
    loop {
        x = rotate(
            x.wrapping_add(y)
                .wrapping_add(v.0)
                .wrapping_add(fetch64(s, at + 8)),
            37,
        )
        .wrapping_mul(K1);
        y = rotate(y.wrapping_add(v.1).wrapping_add(fetch64(s, at + 48)), 42)
            .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(fetch64(s, at + 40));
        z = rotate(z.wrapping_add(w.0), 33).wrapping_mul(K1);
        v = weak_hash_len32_with_seeds_slice(s, at, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len32_with_seeds_slice(
            s,
            at + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(fetch64(s, at + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        at += 64;
        x = rotate(
            x.wrapping_add(y)
                .wrapping_add(v.0)
                .wrapping_add(fetch64(s, at + 8)),
            37,
        )
        .wrapping_mul(K1);
        y = rotate(y.wrapping_add(v.1).wrapping_add(fetch64(s, at + 48)), 42)
            .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(fetch64(s, at + 40));
        z = rotate(z.wrapping_add(w.0), 33).wrapping_mul(K1);
        v = weak_hash_len32_with_seeds_slice(s, at, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len32_with_seeds_slice(
            s,
            at + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(fetch64(s, at + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        at += 64;
        remaining -= 128;
        if remaining < 128 {
            break;
        }
    }
    x = x.wrapping_add(rotate(v.0.wrapping_add(z), 49).wrapping_mul(K0));
    y = y.wrapping_mul(K0).wrapping_add(rotate(w.1, 37));
    z = z.wrapping_mul(K0).wrapping_add(rotate(w.0, 27));
    w.0 = w.0.wrapping_mul(9);
    v.0 = v.0.wrapping_mul(K0);
    let mut tail_done = 0;
    while tail_done < remaining {
        tail_done += 32;
        y = rotate(x.wrapping_add(y), 42).wrapping_mul(K0).wrapping_add(v.1);
        w.0 = w
            .0
            .wrapping_add(fetch64(s, at + remaining - tail_done + 16));
        x = x.wrapping_mul(K0).wrapping_add(w.0);
        z = z
            .wrapping_add(w.1)
            .wrapping_add(fetch64(s, at + remaining - tail_done));
        w.1 = w.1.wrapping_add(v.0);
        v = weak_hash_len32_with_seeds_slice(
            s,
            at + remaining - tail_done,
            v.0.wrapping_add(z),
            v.1,
        );
        v.0 = v.0.wrapping_mul(K0);
    }
    x = hash_len16(x, v.0);
    y = hash_len16(y.wrapping_add(z), w.0);
    Uint128::new(
        hash_len16(x.wrapping_add(v.1), w.1).wrapping_add(y),
        hash_len16(x.wrapping_add(w.1), y.wrapping_add(v.1)),
    )
}

fn city_hash128(s: &[u8]) -> Uint128 {
    if s.len() >= 16 {
        city_hash128_with_seed(
            &s[16..],
            Uint128::new(fetch64(s, 0), fetch64(s, 8).wrapping_add(K0)),
        )
    } else {
        city_hash128_with_seed(s, Uint128::new(K0, K1))
    }
}

fn hash_len17_to_32(s: &[u8]) -> u64 {
    let len = s.len();
    let mul = K2.wrapping_add((len as u64).wrapping_mul(2));
    let a = fetch64(s, 0).wrapping_mul(K1);
    let b = fetch64(s, 8);
    let c = fetch64(s, len - 8).wrapping_mul(mul);
    let d = fetch64(s, len - 16).wrapping_mul(K2);
    hash_len16_mul(
        rotate(a.wrapping_add(b), 43)
            .wrapping_add(rotate(c, 30))
            .wrapping_add(d),
        a.wrapping_add(rotate(b.wrapping_add(K2), 18)).wrapping_add(c),
        mul,
    )
}

fn hash_len33_to_64(s: &[u8]) -> u64 {
    let len = s.len();
    let mul = K2.wrapping_add((len as u64).wrapping_mul(2));
    let a = fetch64(s, 0).wrapping_mul(K2);
    let b = fetch64(s, 8);
    let c = fetch64(s, len - 24);
    let d = fetch64(s, len - 32);
    let e = fetch64(s, 16).wrapping_mul(K2);
    let f = fetch64(s, 24).wrapping_mul(9);
    let g = fetch64(s, len - 8);
    let h = fetch64(s, len - 16).wrapping_mul(mul);
    let u = rotate(a.wrapping_add(g), 43)
        .wrapping_add(rotate(b, 30).wrapping_add(c).wrapping_mul(9));
    let v = ((a.wrapping_add(g)) ^ d).wrapping_add(f).wrapping_add(1);
    let w = (u.wrapping_add(v).wrapping_mul(mul)).swap_bytes().wrapping_add(h);
    let x = rotate(e.wrapping_add(f), 42).wrapping_add(c);
    let y = (v.wrapping_add(w).wrapping_mul(mul))
        .swap_bytes()
        .wrapping_add(g)
        .wrapping_mul(mul);
    let z = e.wrapping_add(f).wrapping_add(c);
    let a = (x.wrapping_add(z).wrapping_mul(mul).wrapping_add(y))
        .swap_bytes()
        .wrapping_add(b);
    let b = shift_mix(z.wrapping_add(a).wrapping_mul(mul).wrapping_add(d).wrapping_add(h))
        .wrapping_mul(mul);
    b.wrapping_add(x)
}

/// `fc::city_hash64`.
pub fn city_hash64(s: &[u8]) -> u64 {
    let len = s.len();
    if len <= 32 {
        if len <= 16 {
            return hash_len0to16(s);
        }
        return hash_len17_to_32(s);
    }
    if len <= 64 {
        return hash_len33_to_64(s);
    }

    let mut x = fetch64(s, len - 40);
    let mut y = fetch64(s, len - 16).wrapping_add(fetch64(s, len - 56));
    let mut z = hash_len16(
        fetch64(s, len - 48).wrapping_add(len as u64),
        fetch64(s, len - 24),
    );
    let mut v = weak_hash_len32_with_seeds_slice(s, len - 64, len as u64, z);
    let mut w = weak_hash_len32_with_seeds_slice(s, len - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(fetch64(s, 0));

    let mut at = 0usize;
    let mut remaining = (len - 1) & !63usize;
    loop {
        x = rotate(
            x.wrapping_add(y)
                .wrapping_add(v.0)
                .wrapping_add(fetch64(s, at + 8)),
            37,
        )
        .wrapping_mul(K1);
        y = rotate(
            y.wrapping_add(v.1).wrapping_add(fetch64(s, at + 48)),
            42,
        )
        .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(fetch64(s, at + 40));
        z = rotate(z.wrapping_add(w.0), 33).wrapping_mul(K1);
        v = weak_hash_len32_with_seeds_slice(s, at, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len32_with_seeds_slice(
            s,
            at + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(fetch64(s, at + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        at += 64;
        remaining -= 64;
        if remaining == 0 {
            break;
        }
    }
    hash_len16(
        hash_len16(v.0, w.0)
            .wrapping_add(shift_mix(y).wrapping_mul(K1))
            .wrapping_add(z),
        hash_len16(v.1, w.1).wrapping_add(x),
    )
}

fn crc32c_u64(seed: u64, value: u64) -> u64 {
    crate::crc::crc32c_u64(seed, value)
}

fn crc256_long(s: &[u8], len: usize, seed: u32, result: &mut [u64; 4]) {
    let mut a = fetch64(s, 56).wrapping_add(K0);
    let mut b = fetch64(s, 96).wrapping_add(K0);
    let mut c = hash_len16(b, len as u64);
    let mut d = fetch64(s, 120).wrapping_mul(K0).wrapping_add(len as u64);
    let mut e = fetch64(s, 184).wrapping_add(u64::from(seed));
    let mut f = 0u64;
    let mut g = 0u64;
    let mut h = c.wrapping_add(d);
    let mut x = u64::from(seed);
    let mut y = 0u64;
    let mut z = 0u64;
    result[0] = c;
    result[1] = d;
    let mut at = 0usize;
    let mut remaining = len;
    let mut iters = remaining / 240;
    remaining -= iters * 240;

    macro_rules! chunk {
        ($r:expr) => {{
            // PERMUTE3(x, z, y): temp = x; x = y; y = z; z = temp.
            let temp = x;
            x = y;
            y = z;
            z = temp;
            b = b.wrapping_add(fetch64(s, at));
            c = c.wrapping_add(fetch64(s, at + 8));
            d = d.wrapping_add(fetch64(s, at + 16));
            e = e.wrapping_add(fetch64(s, at + 24));
            f = f.wrapping_add(fetch64(s, at + 32));
            a = a.wrapping_add(b);
            h = h.wrapping_add(f);
            b = b.wrapping_add(c);
            f = f.wrapping_add(d);
            g = g.wrapping_add(e);
            e = e.wrapping_add(z);
            g = g.wrapping_add(x);
            z = crc32c_u64(z, b.wrapping_add(g));
            y = crc32c_u64(y, e.wrapping_add(h));
            x = crc32c_u64(x, f.wrapping_add(a));
            e = rotate(e, $r);
            c = c.wrapping_add(e);
            at += 40;
        }};
    }
    // C++ `PERMUTE3(a, b, c)` is `swap(a,b); swap(a,c)`, yielding
    // `(a,b,c) = (c_old, a_old, b_old)`.
    macro_rules! permute3 {
        ($p:ident, $q:ident, $r:ident) => {{
            let temp = $r;
            $r = $q;
            $q = $p;
            $p = temp;
        }};
    }

    loop {
        chunk!(0);
        permute3!(a, h, c);
        chunk!(33);
        permute3!(a, h, f);
        chunk!(0);
        permute3!(b, h, f);
        chunk!(42);
        permute3!(b, h, d);
        chunk!(0);
        permute3!(b, h, e);
        chunk!(33);
        permute3!(a, h, e);
        iters -= 1;
        if iters == 0 {
            break;
        }
    }
    while remaining >= 40 {
        chunk!(29);
        e ^= rotate(a, 20);
        h = h.wrapping_add(rotate(b, 30));
        g ^= rotate(c, 40);
        f = f.wrapping_add(rotate(d, 34));
        permute3!(c, h, g);
        remaining -= 40;
    }
    if remaining > 0 {
        at = at + remaining - 40;
        chunk!(33);
        e ^= rotate(a, 43);
        h = h.wrapping_add(rotate(b, 42));
        g ^= rotate(c, 41);
        f = f.wrapping_add(rotate(d, 40));
    }
    result[0] ^= h;
    result[1] ^= g;
    g = g.wrapping_add(h);
    a = hash_len16(a, g.wrapping_add(z));
    x = x.wrapping_add(y << 32);
    b = b.wrapping_add(x);
    c = hash_len16(c, z).wrapping_add(h);
    d = hash_len16(d, e.wrapping_add(result[0]));
    g = g.wrapping_add(e);
    h = h.wrapping_add(hash_len16(x, f));
    e = hash_len16(a, d).wrapping_add(g);
    z = hash_len16(b, c).wrapping_add(a);
    y = hash_len16(g, h).wrapping_add(c);
    result[0] = e.wrapping_add(z).wrapping_add(y).wrapping_add(x);
    a = shift_mix(a.wrapping_add(y).wrapping_mul(K0))
        .wrapping_mul(K0)
        .wrapping_add(b);
    result[1] = result[1].wrapping_add(a).wrapping_add(result[0]);
    a = shift_mix(a.wrapping_mul(K0))
        .wrapping_mul(K0)
        .wrapping_add(c);
    result[2] = a.wrapping_add(result[1]);
    a = shift_mix(a.wrapping_add(e).wrapping_mul(K0)).wrapping_mul(K0);
    result[3] = a.wrapping_add(result[2]);
}

/// `fc::city_hash_crc_256`.
pub fn city_hash_crc_256(s: &[u8]) -> [u64; 4] {
    let mut result = [0u64; 4];
    if s.len() >= 240 {
        crc256_long(s, s.len(), 0, &mut result);
    } else {
        let mut buffer = [0u8; 240];
        buffer[..s.len()].copy_from_slice(s);
        crc256_long(&buffer, 240, !(s.len() as u32), &mut result);
    }
    result
}

/// `fc::city_hash_crc_128`. The C++ switches to `CityHashCrc256` above
/// 900 bytes.
pub fn city_hash_crc_128(s: &[u8]) -> Uint128 {
    if s.len() <= 900 {
        city_hash128(s)
    } else {
        let result = city_hash_crc_256(s);
        Uint128::new(result[2], result[3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i * 37 + 11) & 0xff) as u8).collect()
    }

    #[test]
    fn city_hash64_matches_the_cpp() {
        // Oracle values from libraries/fc/src/crypto/city.cpp.
        assert_eq!(city_hash64(&sample(900)), 0x81e9920b_d2adeeca);
        assert_eq!(city_hash64(&sample(901)), 0xd257388b_f19d7f95);
        assert_eq!(city_hash64(&sample(1200)), 0x3195ec16_557ee81a);
    }

    #[test]
    fn crc256_path_matches_the_cpp_above_900_bytes() {
        let at_900 = city_hash_crc_128(&sample(900));
        assert_eq!(at_900.hi, 0x59fc0be8_6fc5b6bb);
        assert_eq!(at_900.lo, 0xe076ca0a_f34dda64);
        let at_901 = city_hash_crc_128(&sample(901));
        assert_eq!(at_901.hi, 0xbd15cbe5_ed148408);
        assert_eq!(at_901.lo, 0x60d0e9df_d8e48bca);
        let at_1200 = city_hash_crc_128(&sample(1200));
        assert_eq!(at_1200.hi, 0x4bc46e2a_ff037c93);
        assert_eq!(at_1200.lo, 0xf4fcf5d2_83f6b035);
        let raw = city_hash_crc_256(&sample(901));
        assert_eq!(raw[2], 0xbd15cbe5_ed148408);
        assert_eq!(raw[3], 0x60d0e9df_d8e48bca);
    }
}
