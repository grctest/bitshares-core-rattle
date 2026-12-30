//! The actor macros of `database_fixture.hpp`, ported.
//!
//! The C++ macros declare several variables at once with token pasting:
//!
//! | C++ | Here |
//! |---|---|
//! | `PREP_ACTOR(name)` | [`prep_actor!`]: binds `(private_key, public_key)` |
//! | `ACTOR(name)` | [`actor!`]: binds an [`Actor`] |
//! | `GET_ACTOR(name)` | [`get_actor!`]: binds an [`Actor`] for an existing account |
//! | `ACTORS(names)` | [`actors!`]: runs [`actor!`] for a sequence |
//!
//! Rust macros cannot paste identifiers (`name ## _private_key`), so each
//! macro binds one variable, an [`Actor`] with named fields. The key
//! generation and the account creation are the same: a key from the actor's
//! name as the seed, and a `create_account` with it.

use platform_crypto::ecc::PrivateKey;
use protocol::auth::compat::PublicKey;
use protocol::types::ids::AccountId;

use crate::database_fixture::DatabaseFixture;
use crate::keys;

/// What `ACTOR(name)` declares in the C++: a private key, its public key and
/// the created account.
#[derive(Clone, Debug)]
pub struct Actor {
    /// `name_private_key`.
    pub private_key: PrivateKey,
    /// `name_public_key`.
    pub public_key: PublicKey,
    /// `name` and `name_id`.
    pub id: AccountId,
}

impl Actor {
    /// `PREP_ACTOR(name)`: the deterministic key pair, without an account.
    pub fn prepared(name: &str) -> (PrivateKey, PublicKey) {
        let private_key = keys::generate_private_key(name);
        let public_key = keys::public_key_of(&private_key);
        (private_key, public_key)
    }

    /// `ACTOR(name)`: the key pair and the created account.
    pub fn create(fixture: &mut DatabaseFixture, name: &str) -> Actor {
        let (private_key, public_key) = Actor::prepared(name);
        let id = fixture
            .create_account(name, public_key)
            .unwrap_or_else(|error| panic!("cannot create actor {name}: {error}"));
        Actor {
            private_key,
            public_key,
            id,
        }
    }

    /// `GET_ACTOR(name)`: the key pair and the existing account.
    pub fn existing(fixture: &DatabaseFixture, name: &str) -> Actor {
        let (private_key, public_key) = Actor::prepared(name);
        let id = fixture
            .get_account(name)
            .unwrap_or_else(|error| panic!("cannot find actor {name}: {error}"));
        Actor {
            private_key,
            public_key,
            id,
        }
    }
}

/// `PREP_ACTOR(name)`: bind `name` to `(private_key, public_key)`.
#[macro_export]
macro_rules! prep_actor {
    ($name:ident) => {
        let $name = $crate::actors::Actor::prepared(stringify!($name));
    };
}

/// `ACTOR(name)`: bind `name` to the created [`Actor`].
#[macro_export]
macro_rules! actor {
    ($fixture:expr, $name:ident) => {
        let $name = $crate::actors::Actor::create(&mut $fixture, stringify!($name));
    };
}

/// `GET_ACTOR(name)`: bind `name` to the [`Actor`] of an existing account.
#[macro_export]
macro_rules! get_actor {
    ($fixture:expr, $name:ident) => {
        let $name = $crate::actors::Actor::existing(&$fixture, stringify!($name));
    };
}

/// `ACTORS(names)`: run [`actor!`] for each name. `$fixture` is evaluated
/// once per name, so pass a variable.
#[macro_export]
macro_rules! actors {
    ($fixture:expr, $($name:ident),* $(,)?) => {
        $( $crate::actor!($fixture, $name); )*
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database_fixture::DatabaseFixture;

    #[test]
    fn actor_macros_create_and_find() {
        let mut fixture = DatabaseFixture::new();
        actors!(fixture, alice, bob);
        assert_eq!(alice.id.to_string(), "1.2.16");
        assert_eq!(bob.id.to_string(), "1.2.17");
        assert_eq!(fixture.get_account("alice").unwrap(), alice.id);
        assert_eq!(
            fixture.get_account("bob").unwrap(),
            bob.id
        );
        assert_ne!(alice.private_key.get_secret(), bob.private_key.get_secret());

        get_actor!(fixture, alice);
        assert_eq!(alice.id, fixture.get_account("alice").unwrap());

        prep_actor!(carol);
        assert_eq!(carol.0.get_secret(), keys::generate_private_key("carol").get_secret());
        assert_eq!(carol.1, keys::generate_public_key("carol"));
        assert!(fixture.shutdown().is_ok());
    }
}
