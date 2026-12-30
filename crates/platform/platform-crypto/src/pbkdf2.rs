//! PBKDF2 (RFC 8018) with HMAC-SHA-256, as used for wallet key derivation.

use super::hmac::hmac_sha256;

/// PBKDF2-HMAC-SHA256.
///
/// # Panics
/// If `iterations` is zero or `dk_len` overflows the block counter.
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, dk_len: usize) -> Vec<u8> {
    assert!(iterations > 0, "PBKDF2 needs at least one iteration");
    let mut out = Vec::new();
    let mut block_index: u32 = 1;
    while out.len() < dk_len {
        let mut message = Vec::new();
        message.extend_from_slice(salt);
        message.push((block_index >> 24) as u8);
        message.push((block_index >> 16) as u8);
        message.push((block_index >> 8) as u8);
        message.push(block_index as u8);

        let mut u = hmac_sha256(password, &message);
        let mut t = u;
        let mut j = 1;
        while j < iterations {
            u = hmac_sha256(password, &u);
            let mut i = 0;
            while i < t.len() {
                t[i] ^= u[i];
                i += 1;
            }
            j += 1;
        }
        out.extend_from_slice(&t);
        block_index += 1;
    }
    out.truncate(dk_len);
    out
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
    fn known_vectors() {
        // password="password", salt="salt", dkLen=32.
        assert_eq!(
            hex(&pbkdf2_hmac_sha256(b"password", b"salt", 1, 32)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(&pbkdf2_hmac_sha256(b"password", b"salt", 2, 32)),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        assert_eq!(
            hex(&pbkdf2_hmac_sha256(b"password", b"salt", 4096, 32)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    #[test]
    fn multi_block_output() {
        // 40 bytes needs two blocks; the first 32 bytes must match the
        // single-block result.
        let short = pbkdf2_hmac_sha256(b"password", b"salt", 2, 32);
        let long = pbkdf2_hmac_sha256(b"password", b"salt", 2, 40);
        assert_eq!(&long[..32], &short[..]);
        assert_eq!(long.len(), 40);
    }
}
