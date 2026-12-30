//! CityHash, re-exported from `platform-crypto`.
//!
//! The implementation moved to `platform_crypto::city` so `fc-base` can use
//! `city_hash64` for GELF chunk ids without depending on `fc-crypto`
//! (which already depends on `fc-io` and therefore on `fc-base`).

pub use platform_crypto::city::*;
