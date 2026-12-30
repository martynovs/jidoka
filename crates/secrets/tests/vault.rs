//! What is sealed opens for its row and for no other, and a key is rotated without touching the secret.

use std::sync::Arc;

use jidoka_secrets::{Error, Keys, Secret, Seed, Vault};

const OLD: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";
const NEW: &str = "T6vN0oXb2RiW9hQe3ZkMp7DyAcF5uLj8";

fn vault_of(seeds: &[&str]) -> Vault {
    let seeds: Vec<Secret> = seeds.iter().map(|seed| Secret::new(seed)).collect();
    Vault::new(Arc::new(Seed::new(&seeds).expect("seeds")))
}

#[test]
fn a_secret_opens_for_its_row_and_shows_only_its_last_four_characters() {
    let vault = vault_of(&[OLD]);
    let secret = Secret::new("ghp_0123456789abcdefWXYZ");
    let sealed = vault.seal("project/widgets/token", &secret).expect("seals");
    assert_eq!(sealed.last_four, "WXYZ");
    assert!(
        !sealed.ciphertext.windows(8).any(|part| part == b"ghp_0123"),
        "what is kept is not the text"
    );
    let opened = vault.open("project/widgets/token", &sealed).expect("opens");
    assert_eq!(opened.expose(), "ghp_0123456789abcdefWXYZ");
    // A secret too short to show a part of is shown none of.
    let short = vault.seal("x", &Secret::new("short")).expect("seals");
    assert_eq!(short.last_four, "");
}

#[test]
fn what_was_sealed_for_one_row_does_not_open_for_another_or_when_changed() {
    let vault = vault_of(&[OLD]);
    let sealed = vault
        .seal(
            "project/widgets/token",
            &Secret::new("a secret that is long"),
        )
        .expect("seals");
    assert_eq!(
        vault.open("project/gadgets/token", &sealed).unwrap_err(),
        Error::Unsealed,
        "moved to another row"
    );
    for change in 0..3 {
        let mut changed = sealed.clone();
        match change {
            0 => changed.ciphertext[0] ^= 1,
            1 => changed.wrapped[20] ^= 1,
            _ => changed.nonce[0] ^= 1,
        }
        assert_eq!(
            vault.open("project/widgets/token", &changed).unwrap_err(),
            Error::Unsealed,
            "change {change}"
        );
    }
    let mut short = sealed.clone();
    short.nonce.truncate(3);
    assert_eq!(
        vault.open("project/widgets/token", &short).unwrap_err(),
        Error::Unsealed
    );
    short.wrapped.truncate(3);
    short.nonce = sealed.nonce;
    assert_eq!(
        vault.open("project/widgets/token", &short).unwrap_err(),
        Error::Unsealed
    );
}

// r[verify adr-0010]
#[test]
fn each_secret_has_a_data_key_and_a_nonce_of_its_own() {
    let vault = vault_of(&[OLD]);
    let secret = Secret::new("the same secret, twice over");
    let one = vault.seal("row", &secret).expect("seals");
    let two = vault.seal("row", &secret).expect("seals");
    assert_ne!(one.wrapped, two.wrapped);
    assert_ne!(one.nonce, two.nonce);
    assert_ne!(one.ciphertext, two.ciphertext);
    assert_eq!(one.key, two.key);
}

#[test]
fn a_key_is_rotated_by_wrapping_the_data_keys_again_and_the_secrets_are_left_as_they_are() {
    let before = vault_of(&[OLD]);
    let sealed = before
        .seal("row", &Secret::new("a secret that is long"))
        .expect("seals");

    // The new seed is current and the old one is kept for what was sealed under it.
    let during = vault_of(&[NEW, OLD]);
    assert_ne!(during.current(), before.current());
    assert_eq!(
        during.open("row", &sealed).expect("opens").expose(),
        "a secret that is long"
    );
    let rotated = during.rewrap("row", &sealed).expect("rewraps");
    assert_eq!(rotated.key, during.current());
    assert_ne!(rotated.wrapped, sealed.wrapped);
    assert_eq!(rotated.nonce, sealed.nonce);
    assert_eq!(rotated.ciphertext, sealed.ciphertext);
    assert_eq!(rotated.last_four, sealed.last_four);
    assert_eq!(during.rewrap("row", &rotated).expect("again"), rotated);

    // With the old seed gone the rotated secret opens, and the one that was not rotated says which key it lacks.
    let after = vault_of(&[NEW]);
    assert_eq!(
        after.open("row", &rotated).expect("opens").expose(),
        "a secret that is long"
    );
    assert_eq!(
        after.open("row", &sealed).unwrap_err(),
        Error::UnknownKey(sealed.key.clone())
    );
    assert_eq!(
        after.rewrap("row", &sealed).unwrap_err(),
        Error::UnknownKey(sealed.key)
    );
}

#[test]
fn a_seed_that_says_nothing_is_refused_and_a_secret_is_never_shown_by_debug() {
    assert_eq!(Seed::new(&[]).err(), Some(Error::EmptySeed));
    assert_eq!(
        Seed::new(&[Secret::new("  \n")]).err(),
        Some(Error::EmptySeed)
    );
    assert_eq!(format!("{:?}", Secret::new("hunter2hunter2")), "Secret(..)");
    let parsed: Secret = "from an environment variable"
        .parse()
        .expect("any text is a secret");
    assert_eq!(parsed.expose(), "from an environment variable");
    let seed = Seed::new(&[Secret::new(OLD)]).expect("a seed");
    assert_eq!(seed.current().len(), 16);
    assert_eq!(
        seed.wrap("nobody", b"key", b"row").unwrap_err(),
        Error::UnknownKey("nobody".to_owned())
    );
    assert_eq!(
        seed.unwrap(seed.current(), b"short", b"row").unwrap_err(),
        Error::Unsealed
    );
}
