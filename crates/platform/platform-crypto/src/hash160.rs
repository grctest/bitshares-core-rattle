//! Composite digests used by BitShares keys and addresses.

use super::ripemd160::Ripemd160;
use super::sha256::Sha256;

/// RIPEMD-160(SHA-256(data)), the Bitcoin/Graphene "hash160".
pub fn hash160(data: &[u8]) -> [u8; 20] {
    Ripemd160::digest(&Sha256::digest(data))
}

/// SHA-256(SHA-256(data)), the double SHA-256 used for checksums.
pub fn sha256d(data: &[u8]) -> [u8; 32] {
    Sha256::digest(&Sha256::digest(data))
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
    fn hash160_vectors() {
        assert_eq!(
            hex(&hash160(b"")),
            "b472a266d0bd89c13706a4132ccfb16f7c3b9fcb"
        );
        assert_eq!(
            hex(&hash160(b"hello")),
            "b6a9c8c230722b7c748331a8b450f05566dc7d0f"
        );
    }

    #[test]
    fn sha256d_vectors() {
        assert_eq!(
            hex(&sha256d(b"")),
            "5df6e0e2761359d30a8275058e299fcc0381534545f55cf43e41983f5d4c9456"
        );
        assert_eq!(
            hex(&sha256d(b"hello")),
            "9595c9df90075148eb06860365df33584b75bff782a510c6cd4883a419833d50"
        );
    }
}
