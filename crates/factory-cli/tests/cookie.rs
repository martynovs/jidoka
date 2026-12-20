//! The cookie's value, its name in the store and the text that gives it to a browser.

use http::{HeaderMap, HeaderValue, Method, header};
use jidoka_factory_cli::cookie::{NAME, clear, from_our_pages, id_of, new_value, set, value_of};

#[test]
fn a_value_is_random_and_is_named_in_the_store_by_its_hash_and_nothing_of_it() {
    let (first, second) = (new_value().unwrap(), new_value().unwrap());
    assert_eq!(first.len(), 64, "256 bits");
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first, second);
    let id = id_of(&first);
    assert_eq!(id.0.len(), 64);
    assert_eq!(id, id_of(&first));
    assert_ne!(id, id_of(&second));
    assert!(
        !id.0.contains(first.get(..16).unwrap()),
        "the name does not hold the value"
    );
    // The SHA-256 of "abc", from FIPS 180-2.
    assert_eq!(
        id_of("abc").0,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn the_cookie_is_host_prefixed_secure_http_only_and_strict() {
    let text = set("v");
    assert!(text.starts_with(&format!("{NAME}=v;")));
    for attribute in [
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(text.contains(attribute), "{text}");
    }
    assert!(!text.contains("Domain"), "a __Host- cookie has none");
    assert!(NAME.starts_with("__Host-"));
    assert!(clear().contains("Max-Age=0"));
}

#[test]
fn only_a_cookie_of_exactly_the_name_is_read() {
    let headers = |texts: &[&str]| {
        let mut map = HeaderMap::new();
        for text in texts {
            map.append(header::COOKIE, HeaderValue::from_str(text).unwrap());
        }
        map
    };
    assert_eq!(
        value_of(&headers(&["__Host-signin=a"])),
        Some("a".to_owned())
    );
    assert_eq!(
        value_of(&headers(&["x=y; __Host-signin=b ; z=w"])),
        Some("b".to_owned())
    );
    assert_eq!(
        value_of(&headers(&["x=y", "__Host-signin=c"])),
        Some("c".to_owned())
    );
    for none in [
        &[][..],
        &["__Host-signin="][..],
        &["x__Host-signin=a"][..],
        &["__Host-signin-attempt=a"][..],
        &["__host-signin=a"][..],
        &["nothing"][..],
    ] {
        assert_eq!(value_of(&headers(none)), None, "{none:?}");
    }
    let mut not_text = HeaderMap::new();
    not_text.append(
        header::COOKIE,
        HeaderValue::from_bytes(b"__Host-signin=\xff").unwrap(),
    );
    assert_eq!(value_of(&not_text), None);
}

#[test]
fn a_request_that_may_change_something_must_be_from_the_factorys_own_pages() {
    let with = |pairs: &[(&'static str, &str)]| {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    };
    let own = Some("https://factory.example");
    for safe in [Method::GET, Method::HEAD, Method::OPTIONS] {
        assert!(from_our_pages(
            &safe,
            &with(&[("sec-fetch-site", "cross-site")]),
            own
        ));
    }
    for (pairs, origin, allowed) in [
        (vec![("sec-fetch-site", "same-origin")], own, true),
        (vec![("sec-fetch-site", "none")], own, true),
        (vec![("sec-fetch-site", "same-site")], own, false),
        (vec![("sec-fetch-site", "cross-site")], own, false),
        (
            vec![
                ("sec-fetch-site", "cross-site"),
                ("origin", "https://factory.example"),
            ],
            own,
            false,
        ),
        (vec![("origin", "https://factory.example")], own, true),
        (vec![("origin", "https://evil.example")], own, false),
        (vec![("origin", "https://factory.example")], None, false),
        (vec![], own, true),
        (vec![], None, true),
    ] {
        assert_eq!(
            from_our_pages(&Method::POST, &with(&pairs), origin),
            allowed,
            "{pairs:?} {origin:?}"
        );
    }
    let mut not_text = HeaderMap::new();
    not_text.insert(header::ORIGIN, HeaderValue::from_bytes(b"\xff").unwrap());
    assert!(!from_our_pages(&Method::DELETE, &not_text, own));
}
