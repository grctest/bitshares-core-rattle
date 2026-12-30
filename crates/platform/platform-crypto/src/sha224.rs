//! Pure SHA-224 (FIPS 180-4): SHA-256's compression with different initial
//! values and a 28-byte output.

use super::sha256::compress;

const H0: [u32; 8] = [
    0xc1059ed8, 0x367cd507, 0x3070dd17, 0xf70e5939, 0xffc00b31, 0x68581511, 0x64f98fa7,
    0xbefa4fa4,
];

fn read_u32_be(bytes: &[u8], at: usize) -> u32 {
    ((bytes[at] as u32) << 24)
        | ((bytes[at + 1] as u32) << 16)
        | ((bytes[at + 2] as u32) << 8)
        | (bytes[at + 3] as u32)
}

/// Incremental SHA-224 hasher.
#[derive(Clone)]
pub struct Sha224 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length_bits: u64,
}

impl Default for Sha224 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha224 {
    pub fn new() -> Self {
        Self {
            state: H0,
            buffer: [0u8; 64],
            buffered: 0,
            length_bits: 0,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.length_bits = self.length_bits.wrapping_add((data.len() as u64) * 8);
        let mut at = 0;
        while at < data.len() {
            let take = core::cmp::min(64 - self.buffered, data.len() - at);
            self.buffer[self.buffered..self.buffered + take]
                .copy_from_slice(&data[at..at + take]);
            self.buffered += take;
            at += take;
            if self.buffered == 64 {
                let block = self.buffer;
                compress(&mut self.state, &block);
                self.buffered = 0;
            }
        }
    }

    pub fn finalize(mut self) -> [u8; 28] {
        let bit_len = self.length_bits;
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let zeros = if self.buffered < 56 {
            55 - self.buffered
        } else {
            119 - self.buffered
        };
        let total = 1 + zeros + 8;
        let mut i = 0;
        while i < 8 {
            pad[total - 8 + i] = ((bit_len >> (56 - 8 * i)) & 0xff) as u8;
            i += 1;
        }
        let mut at = 0;
        let mut left = total;
        while left > 0 {
            let take = core::cmp::min(64 - self.buffered, left);
            self.buffer[self.buffered..self.buffered + take]
                .copy_from_slice(&pad[at..at + take]);
            self.buffered += take;
            at += take;
            left -= take;
            if self.buffered == 64 {
                let block = self.buffer;
                compress(&mut self.state, &block);
                self.buffered = 0;
            }
        }

        let mut out = [0u8; 28];
        let mut word = 0;
        while word < 7 {
            out[word * 4] = (self.state[word] >> 24) as u8;
            out[word * 4 + 1] = (self.state[word] >> 16) as u8;
            out[word * 4 + 2] = (self.state[word] >> 8) as u8;
            out[word * 4 + 3] = self.state[word] as u8;
            word += 1;
        }
        out
    }

    pub fn digest(data: &[u8]) -> [u8; 28] {
        let mut hasher = Self::new();
        hasher.update(data);
        hasher.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        const D: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::new();
        for &b in bytes {
            out.push(D[(b >> 4) as usize] as char);
            out.push(D[(b & 0xf) as usize] as char);
        }
        out
    }

    #[test]
    fn fips_vectors() {
        assert_eq!(
            hex(&Sha224::digest(b"")),
            "d14a028c2a3a2bc9476102bb288234c415a2b01f828ea62ac5b3e42f"
        );
        assert_eq!(
            hex(&Sha224::digest(b"abc")),
            "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"
        );
        assert_eq!(
            hex(&Sha224::digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "75388b16512776cc5dba5da1fd890150b0c6455cb4f58b1952522525"
        );
    }

    #[test]
    fn incremental_matches_oneshot() {
        let data: Vec<u8> = (0..=255).cycle().take(10_000).collect();
        let one = Sha224::digest(&data);
        for chunk in [1usize, 7, 55, 56, 63, 64, 65, 1000] {
            let mut hasher = Sha224::new();
            for part in data.chunks(chunk) {
                hasher.update(part);
            }
            assert_eq!(hasher.finalize(), one, "chunk size {chunk}");
        }
    }
}
