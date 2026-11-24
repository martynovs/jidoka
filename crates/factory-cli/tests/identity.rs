//! The Factory's identity on the link: made at the first call, kept sealed in the store, and the same at every other.

use std::sync::Arc;

use jidoka_factory_cli::identity::{NAME, node_key};
use jidoka_factory_store::Registry as _;
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_secrets::{Secret, Seed, Vault};

fn vault_of(seed: &str) -> Vault {
    Vault::new(Arc::new(Seed::new(&[Secret::new(seed)]).expect("a seed")))
}

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

#[test]
fn the_key_of_the_link_is_made_once_kept_sealed_and_read_at_every_start() {
    let store = Sqlite::memory().unwrap();
    let vault = vault_of(SEED);
    let first = node_key(&store, &vault).unwrap();
    let again = node_key(&store, &vault).unwrap();
    assert_eq!(first.public(), again.public());

    // What is kept is sealed: the text of the key is not in it.
    let sealed = store.secret(NAME).unwrap().unwrap();
    let hex: String = first
        .to_bytes()
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    assert!(
        !sealed
            .ciphertext
            .windows(8)
            .any(|part| part == &hex.as_bytes()[..8])
    );

    // Another database has another key, and a seed that is not the one it was sealed under cannot open it.
    let other = Sqlite::memory().unwrap();
    assert_ne!(node_key(&other, &vault).unwrap().public(), first.public());
    let strange = vault_of("T6vN0oXb2RiW9hQe3ZkMp7DyAcF5uLj8");
    node_key(&store, &strange).unwrap_err();
}

#[test]
fn what_is_kept_as_the_key_but_is_not_one_is_refused() {
    let vault = vault_of(SEED);
    for text in ["not a key", &"zz".repeat(32), &"ab".repeat(31)] {
        let store = Sqlite::memory().unwrap();
        let sealed = vault.seal(NAME, &Secret::new(text)).unwrap();
        assert!(store.keep_secret(NAME, &sealed).unwrap());
        let error = node_key(&store, &vault).unwrap_err();
        assert!(error.to_string().contains("not a key"), "{text}: {error}");
    }
}
