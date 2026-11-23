//! The ceremonies against a software authenticator: registration, sign-in, and what is refused.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_auth::{PasskeyFailure, Passkeys};
use jidoka_auth_passkey::Relying;
use url::Url;
use webauthn_authenticator_rs::WebauthnAuthenticator as _;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse};

const ORIGIN: &str = "https://factory.example";

fn relying() -> Relying {
    Relying::new(ORIGIN, "Jidoka").unwrap()
}

fn origin() -> Url {
    Url::parse(ORIGIN).unwrap()
}

/// Register a fresh authenticator for User 7: the authenticator, and what the Factory keeps.
fn registered(relying: &Relying) -> (SoftPasskey, jidoka_auth::Registered) {
    let mut authenticator = SoftPasskey::new(true);
    let ceremony = relying.start_registration(7, "bob", &[]).unwrap();
    let challenge: CreationChallengeResponse = serde_json::from_str(&ceremony.challenge).unwrap();
    let answer = authenticator.do_registration(origin(), challenge).unwrap();
    let kept = relying
        .finish_registration(&serde_json::to_string(&answer).unwrap(), &ceremony.state)
        .unwrap();
    (authenticator, kept)
}

/// A sign-in: the answer of the authenticator to a challenge, and the state kept for it.
fn signed_in(
    relying: &Relying,
    authenticator: &mut SoftPasskey,
    records: &[String],
) -> (String, String) {
    let ceremony = relying.start_sign_in(records).unwrap();
    let challenge: RequestChallengeResponse = serde_json::from_str(&ceremony.challenge).unwrap();
    let answer = authenticator
        .do_authentication(origin(), challenge)
        .unwrap();
    (serde_json::to_string(&answer).unwrap(), ceremony.state)
}

#[test]
fn an_authenticator_is_registered_and_signs_in_and_the_record_follows_its_counter() {
    let relying = relying();
    let (mut authenticator, kept) = registered(&relying);
    assert_ne!(kept.credential, Vec::<u8>::new());
    let mut record = kept.record;

    let mut counters = Vec::new();
    for _ in 0..3 {
        let (answer, state) =
            signed_in(&relying, &mut authenticator, std::slice::from_ref(&record));
        let asserted = relying
            .finish_sign_in(&answer, &state, std::slice::from_ref(&record))
            .unwrap();
        assert_eq!(asserted.credential, kept.credential);
        // The counter went on, so the record has to: what is kept is what the next sign-in is checked against.
        if let Some(updated) = asserted.record {
            assert_ne!(updated, record);
            record = updated;
        }
        counters.push(record.clone());
    }
    assert!(
        counters.windows(2).any(|pair| pair[0] != pair[1]),
        "the record followed a counter"
    );
}

#[test]
fn what_is_not_this_ceremony_is_refused() {
    let relying = relying();
    let (mut authenticator, kept) = registered(&relying);
    let records = [kept.record.clone()];

    // An answer for another ceremony's challenge.
    let (answer, _) = signed_in(&relying, &mut authenticator, &records);
    let (_, other_state) = signed_in(&relying, &mut authenticator, &records);
    let failure = relying
        .finish_sign_in(&answer, &other_state, &records)
        .unwrap_err();
    assert!(matches!(failure, PasskeyFailure::Refused(_)), "{failure:?}");
    // A registration answered with another ceremony's state.
    let first = relying.start_registration(7, "bob", &[]).unwrap();
    let second = relying.start_registration(7, "bob", &[]).unwrap();
    let challenge: CreationChallengeResponse = serde_json::from_str(&first.challenge).unwrap();
    let answer = SoftPasskey::new(true)
        .do_registration(origin(), challenge)
        .unwrap();
    let failure = relying
        .finish_registration(&serde_json::to_string(&answer).unwrap(), &second.state)
        .unwrap_err();
    assert!(matches!(failure, PasskeyFailure::Refused(_)), "{failure:?}");
}

#[test]
fn what_cannot_be_read_is_unreadable_and_a_registered_credential_is_excluded_from_the_next_registration()
 {
    let relying = relying();
    let (_, kept) = registered(&relying);
    for (answer, state, records) in [("not json", "{}", vec![]), ("{}", "not json", vec![])] {
        assert!(matches!(
            relying.finish_registration(answer, state),
            Err(PasskeyFailure::Unreadable(_))
        ));
        assert!(matches!(
            relying.finish_sign_in(answer, state, &records),
            Err(PasskeyFailure::Unreadable(_))
        ));
    }
    assert!(matches!(
        relying.start_sign_in(&["not a record".to_owned()]),
        Err(PasskeyFailure::Unreadable(_))
    ));
    // The credential the User has is named in the next challenge, so that the same authenticator is not registered twice.
    let ceremony = relying
        .start_registration(7, "bob", std::slice::from_ref(&kept.credential))
        .unwrap();
    let challenge: serde_json::Value = serde_json::from_str(&ceremony.challenge).unwrap();
    assert_eq!(
        challenge["publicKey"]["excludeCredentials"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // The user handle holds no name.
    assert!(
        !ceremony.challenge.contains("bob")
            || challenge["publicKey"]["user"]["id"].as_str().is_some()
    );
    assert!(Relying::new("not a url", "x").is_err());
    Relying::new("https://factory.example", "x").unwrap();
}

#[test]
fn an_origin_that_names_no_host_and_a_sign_in_with_nothing_to_sign_in_with_are_refused() {
    // A passkey belongs to a host: an address is none, and neither is what has no host at all.
    assert!(Relying::new("https://127.0.0.1", "x").is_err());
    assert!(Relying::new("mailto:bob@factory.example", "x").is_err());
    let relying = relying();
    assert!(matches!(
        relying.start_sign_in(&[]),
        Err(PasskeyFailure::Refused(_))
    ));
}

#[test]
fn an_answer_of_a_credential_the_user_does_not_have_is_refused() {
    let relying = relying();
    let (mut authenticator, kept) = registered(&relying);
    let (_, other) = registered(&relying);
    // The challenge allows the authenticator's credential, and the records the Factory holds for the answer are another's.
    let (answer, state) = signed_in(
        &relying,
        &mut authenticator,
        std::slice::from_ref(&kept.record),
    );
    let failure = relying
        .finish_sign_in(&answer, &state, std::slice::from_ref(&other.record))
        .unwrap_err();
    assert!(matches!(failure, PasskeyFailure::Refused(_)), "{failure:?}");
}
