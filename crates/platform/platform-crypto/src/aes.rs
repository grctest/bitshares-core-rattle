//! Pure AES (FIPS-197) with CBC mode, supporting 128/192/256-bit keys.
//!
//! BitShares uses AES for wallet encryption through fc and OpenSSL
//! (trust-ledger entry TL-0001). This is a straightforward portable
//! implementation; table-free constant-time work is a later optimization.

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

fn xtime(x: u8) -> u8 {
    (x << 1) ^ (0x1b & (((x as i8) >> 7) as u8))
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0u8;
    let mut i = 0;
    while i < 8 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = xtime(a);
        b >>= 1;
        i += 1;
    }
    product
}

fn read_u32_be(bytes: &[u8], at: usize) -> u32 {
    ((bytes[at] as u32) << 24)
        | ((bytes[at + 1] as u32) << 16)
        | ((bytes[at + 2] as u32) << 8)
        | (bytes[at + 3] as u32)
}

fn sub_word(w: u32) -> u32 {
    ((SBOX[(w >> 24) as usize] as u32) << 24)
        | ((SBOX[((w >> 16) & 0xff) as usize] as u32) << 16)
        | ((SBOX[((w >> 8) & 0xff) as usize] as u32) << 8)
        | (SBOX[(w & 0xff) as usize] as u32)
}

fn inv_sub_word(w: u32) -> u32 {
    ((INV_SBOX[(w >> 24) as usize] as u32) << 24)
        | ((INV_SBOX[((w >> 16) & 0xff) as usize] as u32) << 16)
        | ((INV_SBOX[((w >> 8) & 0xff) as usize] as u32) << 8)
        | (INV_SBOX[(w & 0xff) as usize] as u32)
}

fn shift_rows(s: &mut [u32; 4]) {
    let w0 = s[0];
    let w1 = s[1];
    let w2 = s[2];
    let w3 = s[3];
    s[0] = (w0 & 0xff00_0000) | (w1 & 0x00ff_0000) | (w2 & 0x0000_ff00) | (w3 & 0x0000_00ff);
    s[1] = (w1 & 0xff00_0000) | (w2 & 0x00ff_0000) | (w3 & 0x0000_ff00) | (w0 & 0x0000_00ff);
    s[2] = (w2 & 0xff00_0000) | (w3 & 0x00ff_0000) | (w0 & 0x0000_ff00) | (w1 & 0x0000_00ff);
    s[3] = (w3 & 0xff00_0000) | (w0 & 0x00ff_0000) | (w1 & 0x0000_ff00) | (w2 & 0x0000_00ff);
}

fn inv_shift_rows(s: &mut [u32; 4]) {
    let w0 = s[0];
    let w1 = s[1];
    let w2 = s[2];
    let w3 = s[3];
    s[0] = (w0 & 0xff00_0000) | (w3 & 0x00ff_0000) | (w2 & 0x0000_ff00) | (w1 & 0x0000_00ff);
    s[1] = (w1 & 0xff00_0000) | (w0 & 0x00ff_0000) | (w3 & 0x0000_ff00) | (w2 & 0x0000_00ff);
    s[2] = (w2 & 0xff00_0000) | (w1 & 0x00ff_0000) | (w0 & 0x0000_ff00) | (w3 & 0x0000_00ff);
    s[3] = (w3 & 0xff00_0000) | (w2 & 0x00ff_0000) | (w1 & 0x0000_ff00) | (w0 & 0x0000_00ff);
}

fn mix_column(w: u32) -> u32 {
    let a0 = (w >> 24) as u8;
    let a1 = (w >> 16) as u8;
    let a2 = (w >> 8) as u8;
    let a3 = w as u8;
    let b0 = xtime(a0) ^ (xtime(a1) ^ a1) ^ a2 ^ a3;
    let b1 = a0 ^ xtime(a1) ^ (xtime(a2) ^ a2) ^ a3;
    let b2 = a0 ^ a1 ^ xtime(a2) ^ (xtime(a3) ^ a3);
    let b3 = (xtime(a0) ^ a0) ^ a1 ^ a2 ^ xtime(a3);
    ((b0 as u32) << 24) | ((b1 as u32) << 16) | ((b2 as u32) << 8) | (b3 as u32)
}

fn inv_mix_column(w: u32) -> u32 {
    let a0 = (w >> 24) as u8;
    let a1 = (w >> 16) as u8;
    let a2 = (w >> 8) as u8;
    let a3 = w as u8;
    let b0 = gf_mul(a0, 14) ^ gf_mul(a1, 11) ^ gf_mul(a2, 13) ^ gf_mul(a3, 9);
    let b1 = gf_mul(a0, 9) ^ gf_mul(a1, 14) ^ gf_mul(a2, 11) ^ gf_mul(a3, 13);
    let b2 = gf_mul(a0, 13) ^ gf_mul(a1, 9) ^ gf_mul(a2, 14) ^ gf_mul(a3, 11);
    let b3 = gf_mul(a0, 11) ^ gf_mul(a1, 13) ^ gf_mul(a2, 9) ^ gf_mul(a3, 14);
    ((b0 as u32) << 24) | ((b1 as u32) << 16) | ((b2 as u32) << 8) | (b3 as u32)
}

fn add_round_key(s: &mut [u32; 4], key: &[u32]) {
    let mut i = 0;
    while i < 4 {
        s[i] ^= key[i];
        i += 1;
    }
}

/// An AES cipher instance for one key.
#[derive(Clone)]
pub struct Aes {
    round_keys: [u32; 60],
    rounds: usize,
}

impl Aes {
    /// Build a cipher from a 16-, 24- or 32-byte key.
    pub fn new(key: &[u8]) -> Self {
        assert!(key.len() == 16 || key.len() == 24 || key.len() == 32);
        let nk = key.len() / 4;
        let rounds = nk + 6;
        let total = 4 * (rounds + 1);
        let mut round_keys = [0u32; 60];
        let mut i = 0;
        while i < nk {
            round_keys[i] = read_u32_be(key, i * 4);
            i += 1;
        }
        let mut rcon = 1u8;
        while i < total {
            let mut temp = round_keys[i - 1];
            if i % nk == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ ((rcon as u32) << 24);
                rcon = xtime(rcon);
            } else if nk > 6 && i % nk == 4 {
                temp = sub_word(temp);
            }
            round_keys[i] = round_keys[i - nk] ^ temp;
            i += 1;
        }
        Self { round_keys, rounds }
    }

    pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut s = [
            read_u32_be(block, 0),
            read_u32_be(block, 4),
            read_u32_be(block, 8),
            read_u32_be(block, 12),
        ];
        add_round_key(&mut s, &self.round_keys[0..4]);
        let mut round = 1;
        while round < self.rounds {
            let mut i = 0;
            while i < 4 {
                s[i] = sub_word(s[i]);
                i += 1;
            }
            shift_rows(&mut s);
            let mut i = 0;
            while i < 4 {
                s[i] = mix_column(s[i]);
                i += 1;
            }
            add_round_key(&mut s, &self.round_keys[4 * round..4 * round + 4]);
            round += 1;
        }
        let mut i = 0;
        while i < 4 {
            s[i] = sub_word(s[i]);
            i += 1;
        }
        shift_rows(&mut s);
        add_round_key(&mut s, &self.round_keys[4 * self.rounds..4 * self.rounds + 4]);

        let mut out = [0u8; 16];
        let mut i = 0;
        while i < 4 {
            out[i * 4] = (s[i] >> 24) as u8;
            out[i * 4 + 1] = (s[i] >> 16) as u8;
            out[i * 4 + 2] = (s[i] >> 8) as u8;
            out[i * 4 + 3] = s[i] as u8;
            i += 1;
        }
        out
    }

    pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut s = [
            read_u32_be(block, 0),
            read_u32_be(block, 4),
            read_u32_be(block, 8),
            read_u32_be(block, 12),
        ];
        add_round_key(&mut s, &self.round_keys[4 * self.rounds..4 * self.rounds + 4]);
        let mut round = self.rounds;
        while round > 1 {
            round -= 1;
            inv_shift_rows(&mut s);
            let mut i = 0;
            while i < 4 {
                s[i] = inv_sub_word(s[i]);
                i += 1;
            }
            add_round_key(&mut s, &self.round_keys[4 * round..4 * round + 4]);
            let mut i = 0;
            while i < 4 {
                s[i] = inv_mix_column(s[i]);
                i += 1;
            }
        }
        inv_shift_rows(&mut s);
        let mut i = 0;
        while i < 4 {
            s[i] = inv_sub_word(s[i]);
            i += 1;
        }
        add_round_key(&mut s, &self.round_keys[0..4]);

        let mut out = [0u8; 16];
        let mut i = 0;
        while i < 4 {
            out[i * 4] = (s[i] >> 24) as u8;
            out[i * 4 + 1] = (s[i] >> 16) as u8;
            out[i * 4 + 2] = (s[i] >> 8) as u8;
            out[i * 4 + 3] = s[i] as u8;
            i += 1;
        }
        out
    }

    /// Build the IV exactly as fc's `aes_encoder::init` does from a
    /// `uint128_t`: little-endian high 64 bits, then little-endian low 64.
    pub fn iv_from_uint128(high: u64, low: u64) -> [u8; 16] {
        let mut iv = [0u8; 16];
        let hi = high.to_le_bytes();
        let lo = low.to_le_bytes();
        let mut i = 0;
        while i < 8 {
            iv[i] = hi[i];
            iv[i + 8] = lo[i];
            i += 1;
        }
        iv
    }

    /// CBC with PKCS#7 padding, matching OpenSSL's default for
    /// `aes_encrypt`.
    pub fn cbc_encrypt_pkcs7(&self, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        let mut padded = data.to_vec();
        let pad = 16 - (data.len() % 16);
        let mut i = 0;
        while i < pad {
            padded.push(pad as u8);
            i += 1;
        }
        self.cbc_encrypt(iv, &padded)
    }

    /// CBC with PKCS#7 padding removed. Returns `None` for invalid padding,
    /// where OpenSSL's `EVP_DecryptFinal_ex` would fail.
    pub fn cbc_decrypt_pkcs7(&self, iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() || data.len() % 16 != 0 {
            return None;
        }
        let mut plain = self.cbc_decrypt(iv, data);
        let pad = *plain.last()? as usize;
        if pad == 0 || pad > 16 || pad > plain.len() {
            return None;
        }
        let mut i = plain.len() - pad;
        while i < plain.len() {
            if plain[i] != pad as u8 {
                return None;
            }
            i += 1;
        }
        plain.truncate(plain.len() - pad);
        Some(plain)
    }

    /// CBC without padding. `data` must be a whole number of blocks.
    pub fn cbc_encrypt(&self, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        assert!(data.len() % 16 == 0);
        let mut out = Vec::new();
        let mut chain = *iv;
        let mut at = 0;
        while at < data.len() {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[at..at + 16]);
            let mut i = 0;
            while i < 16 {
                block[i] ^= chain[i];
                i += 1;
            }
            chain = self.encrypt_block(&block);
            out.extend_from_slice(&chain);
            at += 16;
        }
        out
    }

    /// CBC without padding. `data` must be a whole number of blocks.
    pub fn cbc_decrypt(&self, iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        assert!(data.len() % 16 == 0);
        let mut out = Vec::new();
        let mut chain = *iv;
        let mut at = 0;
        while at < data.len() {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[at..at + 16]);
            let plain = self.decrypt_block(&block);
            let mut i = 0;
            while i < 16 {
                out.push(plain[i] ^ chain[i]);
                i += 1;
            }
            chain = block;
            at += 16;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        let clean: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i + 1 < clean.len() {
            let hi = (clean[i] as char).to_digit(16).unwrap() as u8;
            let lo = (clean[i + 1] as char).to_digit(16).unwrap() as u8;
            out.push((hi << 4) | lo);
            i += 2;
        }
        out
    }

    fn block(data: &[u8]) -> [u8; 16] {
        let mut out = [0u8; 16];
        out.copy_from_slice(data);
        out
    }

    #[test]
    fn fips197_block_vectors() {
        let plaintext = block(&bytes("00112233445566778899aabbccddeeff"));
        let cases = [
            (
                "000102030405060708090a0b0c0d0e0f",
                "69c4e0d86a7b0430d8cdb78070b4c55a",
            ),
            (
                "000102030405060708090a0b0c0d0e0f1011121314151617",
                "dda97ca4864cdfe06eaf70a0ec0d7191",
            ),
            (
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "8ea2b7ca516745bfeafc49904b496089",
            ),
        ];
        for (key, expected) in cases {
            let aes = Aes::new(&bytes(key));
            let encrypted = aes.encrypt_block(&plaintext);
            assert_eq!(encrypted.to_vec(), bytes(expected));
            assert_eq!(aes.decrypt_block(&encrypted), plaintext);
        }
    }

    #[test]
    fn nist_cbc_aes256() {
        let key = bytes("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4");
        let iv = block(&bytes("000102030405060708090a0b0c0d0e0f"));
        let plaintext = bytes(
            "6bc1bee22e409f96e93d7e117393172a\
             ae2d8a571e03ac9c9eb76fac45af8e51\
             30c81c46a35ce411e5fbc1191a0a52ef\
             f69f2445df4f9b17ad2b417be66c3710",
        );
        let expected = bytes(
            "f58c4c04d6e5f1ba779eabfb5f7bfbd6\
             9cfc4e967edb808d679f777bc6702c7d\
             39f23369a9d9bacfa530e26304231461\
             b2eb05e2c39be9fcda6c19078c6a9d1b",
        );
        let aes = Aes::new(&key);
        let encrypted = aes.cbc_encrypt(&iv, &plaintext);
        assert_eq!(encrypted, expected);
        assert_eq!(aes.cbc_decrypt(&iv, &encrypted), plaintext);
    }

    #[test]
    fn cbc_round_trips_many_blocks() {
        let aes = Aes::new(&bytes("000102030405060708090a0b0c0d0e0f"));
        let data: Vec<u8> = (0..=255).cycle().take(16 * 100).collect();
        let iv = block(&bytes("ffeeddccbbaa99887766554433221100"));
        let ciphertext = aes.cbc_encrypt(&iv, &data);
        assert_eq!(ciphertext.len(), data.len());
        assert_eq!(aes.cbc_decrypt(&iv, &ciphertext), data);
    }

    #[test]
    fn pkcs7_round_trips_every_residue() {
        let aes = Aes::new(&bytes(
            "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
        ));
        let iv = Aes::iv_from_uint128(0x0001020304050607, 0x08090a0b0c0d0e0f);
        assert_eq!(
            iv.to_vec(),
            bytes("07060504030201000f0e0d0c0b0a0908")
        );
        let mut len = 0;
        while len <= 33 {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let ciphertext = aes.cbc_encrypt_pkcs7(&iv, &data);
            assert_eq!(ciphertext.len(), (len / 16 + 1) * 16);
            assert_eq!(aes.cbc_decrypt_pkcs7(&iv, &ciphertext), Some(data));
            len += 1;
        }
    }

    #[test]
    fn pkcs7_rejects_bad_padding() {
        let aes = Aes::new(&bytes("000102030405060708090a0b0c0d0e0f"));
        let iv = [0u8; 16];
        assert_eq!(aes.cbc_decrypt_pkcs7(&iv, &[]), None);
        // Encrypt 16 zero bytes with no padding: the last byte is 0, an
        // invalid PKCS#7 pad value.
        let ciphertext = aes.cbc_encrypt(&iv, &[0u8; 16]);
        assert_eq!(aes.cbc_decrypt_pkcs7(&iv, &ciphertext), None);
    }
}
