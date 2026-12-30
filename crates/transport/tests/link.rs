//! Two endpoints on loopback, no relay: a call crosses, a peer that is not admitted is refused, and a client dials again after the
//! server's connection is gone.

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use irpc::channel::oneshot;
use irpc::rpc::Handler;
use irpc::{WithChannels, rpc_requests};
use jidoka_transport::{Config, EndpointId, bind, client, serve};
use serde::{Deserialize, Serialize};

const ALPN: &[u8] = b"jidoka-test/0";

#[derive(Debug, Serialize, Deserialize)]
struct Echo(String);

#[rpc_requests(message = EchoMessage)]
#[derive(Debug, Serialize, Deserialize)]
enum EchoProtocol {
    #[rpc(tx = oneshot::Sender<String>)]
    Echo(Echo),
}

fn config() -> Config {
    Config {
        alpn: ALPN.to_vec(),
        bind: Some("127.0.0.1:0".to_owned()),
        ..Config::default()
    }
}

/// A handler that answers every echo with the text and the peer it served.
fn handler(peer: EndpointId) -> Handler<EchoProtocol> {
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<EchoMessage>(8);
    tokio::spawn(async move {
        while let Some(EchoMessage::Echo(WithChannels { inner, tx, .. })) = receiver.recv().await {
            drop(
                tx.send(format!("{} from {}", inner.0, peer.fmt_short()))
                    .await,
            );
        }
    });
    Handler::from_sender(sender)
}

// r[verify adr-0005]
#[tokio::test]
async fn a_call_crosses_and_a_stranger_is_refused() {
    let server = bind(config()).await.unwrap();
    let admitted = bind(config()).await.unwrap();
    let stranger = bind(config()).await.unwrap();
    let allowed = Arc::new(Mutex::new(BTreeSet::from([admitted.id()])));
    tokio::spawn(serve(server.clone(), {
        let allowed = Arc::clone(&allowed);
        move |peer| {
            allowed
                .lock()
                .unwrap()
                .contains(&peer)
                .then(|| handler(peer))
        }
    }));

    let addr = server.addr();
    let good = client::<EchoProtocol>(admitted.clone(), addr.clone(), ALPN);
    let answer = good.rpc(Echo("hello".to_owned())).await.unwrap();
    assert_eq!(answer, format!("hello from {}", admitted.id().fmt_short()));

    let bad = client::<EchoProtocol>(stranger, addr.clone(), ALPN);
    let refused =
        tokio::time::timeout(Duration::from_secs(10), bad.rpc(Echo("hi".to_owned()))).await;
    assert!(
        matches!(refused, Ok(Err(_))),
        "a stranger is refused: {refused:?}"
    );

    allowed.lock().unwrap().clear();
    let removed = client::<EchoProtocol>(admitted, addr, ALPN);
    let refused =
        tokio::time::timeout(Duration::from_secs(10), removed.rpc(Echo("hi".to_owned()))).await;
    assert!(
        matches!(refused, Ok(Err(_))),
        "a peer whose registration is removed is refused: {refused:?}"
    );
}

#[tokio::test]
async fn bad_settings_are_errors_not_panics() {
    let relay = bind(Config {
        relays: vec!["not a url".to_owned()],
        ..config()
    })
    .await;
    assert!(matches!(relay, Err(jidoka_transport::Error::Relay(_))));
    let address = bind(Config {
        bind: Some("nowhere".to_owned()),
        ..config()
    })
    .await;
    assert!(matches!(address, Err(jidoka_transport::Error::Address(_))));
}

#[test]
fn a_key_is_made_once_and_read_back() {
    let dir = std::env::temp_dir().join(format!("jidoka-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("key");
    let made = jidoka_transport::load_or_create_key(&path).unwrap();
    let read = jidoka_transport::load_or_create_key(&path).unwrap();
    assert_eq!(made.public(), read.public());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    std::fs::write(&path, "not a key").unwrap();
    assert!(matches!(
        jidoka_transport::load_or_create_key(&path),
        Err(jidoka_transport::Error::Key(_))
    ));
    std::fs::write(&path, "é".repeat(32)).unwrap();
    assert!(matches!(
        jidoka_transport::load_or_create_key(&path),
        Err(jidoka_transport::Error::Key(_))
    ));
    std::fs::write(&path, "zz".repeat(32)).unwrap();
    assert!(matches!(
        jidoka_transport::load_or_create_key(&path),
        Err(jidoka_transport::Error::Key(_))
    ));
    let unreadable = dir.join("missing").join("key");
    assert!(matches!(
        jidoka_transport::load_or_create_key(&unreadable),
        Err(jidoka_transport::Error::Key(_))
    ));
    assert!(matches!(
        jidoka_transport::load_or_create_key(&dir),
        Err(jidoka_transport::Error::Key(_))
    ));
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn an_address_is_built_from_text_or_refused() {
    let id = jidoka_transport::SecretKey::generate().public().to_string();
    let addr = jidoka_transport::address(
        &id,
        &["127.0.0.1:4000".to_owned()],
        Some("https://relay.example.com"),
    )
    .unwrap();
    assert_eq!(addr.ip_addrs().count(), 1);
    assert_eq!(addr.relay_urls().count(), 1);
    assert!(matches!(
        jidoka_transport::address("nonsense", &[], None),
        Err(jidoka_transport::Error::Address(_))
    ));
    assert!(matches!(
        jidoka_transport::address(&id, &["nowhere".to_owned()], None),
        Err(jidoka_transport::Error::Address(_))
    ));
    assert!(matches!(
        jidoka_transport::address(&id, &[], Some("not a url")),
        Err(jidoka_transport::Error::Relay(_))
    ));
}

#[tokio::test]
async fn an_address_in_use_is_a_bind_error() {
    let first = bind(config()).await.unwrap();
    let taken = first.bound_sockets().first().copied().unwrap();
    let second = bind(Config {
        bind: Some(taken.to_string()),
        ..config()
    })
    .await;
    assert!(
        matches!(second, Err(jidoka_transport::Error::Bind(_))),
        "{second:?}"
    );
}

#[tokio::test]
async fn serving_ends_when_the_endpoint_closes() {
    let server = bind(config()).await.unwrap();
    let serving = tokio::spawn(serve(server.clone(), |peer| Some(handler(peer))));
    server.close().await;
    tokio::time::timeout(Duration::from_secs(10), serving)
        .await
        .expect("serving ends")
        .unwrap();
}

#[test]
fn a_key_is_said_in_hexadecimal_and_read_back_and_other_text_is_no_key() {
    let key = jidoka_transport::SecretKey::generate();
    let text = jidoka_transport::key_to_hex(&key);
    assert_eq!(text.len(), 64);
    assert_eq!(
        jidoka_transport::key_from_hex(&text).unwrap().public(),
        key.public()
    );
    assert!(jidoka_transport::key_from_hex("abc").is_none());
}
