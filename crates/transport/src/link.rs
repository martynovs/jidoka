use std::fmt::Write as _;
use std::net::SocketAddr;

pub use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use iroh::{RelayMode, RelayUrl, endpoint::presets};
use irpc::rpc::Handler;
use irpc::{Client, Service};

/// The protocol name of the Factory-Outpost link: both sides pass it in the handshake, and it changes with the contract, since the two sides
/// are regenerated and deployed together.
pub const ALPN: &[u8] = b"jidoka/outpost-link/0";

/// Why the link could not be made.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The endpoint could not be bound.
    #[error("cannot bind the endpoint: {0}")]
    Bind(String),
    /// A relay address is not a URL.
    #[error("not a relay URL: {0}")]
    Relay(String),
    /// The key file cannot be read, written or understood.
    #[error("key file: {0}")]
    Key(String),
    /// The address to bind is not a socket address.
    #[error("not a socket address: {0}")]
    Address(String),
}

/// How an endpoint is bound.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// The protocol name both sides must pass in the handshake.
    pub alpn: Vec<u8>,
    /// The endpoint's key, whose public half is its endpoint id; a new one when `None`.
    pub secret_key: Option<SecretKey>,
    /// The relay servers to use, by URL: none means no relay, so only direct addresses can be dialed.
    pub relays: Vec<String>,
    /// The local address to bind, `ip:port`; any when `None`.
    pub bind: Option<String>,
}

/// Bind an endpoint that accepts connections of `config.alpn` and can dial.
///
/// # Errors
/// [`Error`] when the relay URLs or the address do not parse, or the endpoint cannot be bound.
pub async fn bind(config: Config) -> Result<Endpoint, Error> {
    let mut urls = Vec::new();
    for relay in &config.relays {
        urls.push(
            relay
                .parse::<RelayUrl>()
                .map_err(|error| Error::Relay(format!("{relay}: {error}")))?,
        );
    }
    let relay_mode = if urls.is_empty() {
        RelayMode::Disabled
    } else {
        RelayMode::custom(urls)
    };
    let mut builder = Endpoint::builder(presets::Minimal)
        .alpns(vec![config.alpn])
        .relay_mode(relay_mode);
    if let Some(key) = config.secret_key {
        builder = builder.secret_key(key);
    }
    if let Some(address) = config.bind {
        let address: SocketAddr = address
            .parse()
            .map_err(|error| Error::Address(format!("{address}: {error}")))?;
        builder = builder
            .bind_addr(address)
            .map_err(|error| Error::Address(format!("{address}: {error}")))?;
    }
    builder
        .bind()
        .await
        .map_err(|error| Error::Bind(error.to_string()))
}

/// A client of a service on the endpoint at `addr`, dialed when a call needs it and again after the connection fails.
#[must_use]
pub fn client<S: Service>(endpoint: Endpoint, addr: EndpointAddr, alpn: &[u8]) -> Client<S> {
    Client::boxed(irpc::iroh::IrohLazyRemoteConnection::new(
        endpoint,
        addr,
        alpn.to_vec(),
    ))
}

/// Accept connections until the endpoint closes. `admit` is asked with the peer's endpoint id and answers the handler for that peer, or
/// `None` to refuse it: a refused peer's connection is closed at once.
pub async fn serve<S: Service>(
    endpoint: Endpoint,
    admit: impl Fn(EndpointId) -> Option<Handler<S>> + Send + Sync + 'static,
) {
    let admit = std::sync::Arc::new(admit);
    while let Some(incoming) = endpoint.accept().await {
        let admit = std::sync::Arc::clone(&admit);
        tokio::spawn(async move {
            if let Ok(connection) = incoming.await {
                handle(&connection, admit.as_ref()).await;
            }
        });
    }
}

async fn handle<S: Service>(
    connection: &iroh::endpoint::Connection,
    admit: &(impl Fn(EndpointId) -> Option<Handler<S>> + Send + Sync),
) {
    let peer = connection.remote_id();
    if let Some(handler) = admit(peer) {
        let ended = handler.handle_connection(connection).await;
        tracing::debug!(peer = %peer.fmt_short(), "the connection ended: {ended:?}");
    } else {
        tracing::warn!(peer = %peer.fmt_short(), "a peer that is not admitted");
        connection.close(403u32.into(), b"not admitted");
    }
}

/// The key stored in the file at `path` (64 hexadecimal characters), made and stored there when the file is not: its public half is the
/// endpoint id that a User registers for an Outpost.
///
/// # Errors
/// [`Error::Key`] when the file cannot be read or written, or does not hold a key.
pub fn load_or_create_key(path: &std::path::Path) -> Result<SecretKey, Error> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let bytes = unhex(text.trim()).ok_or_else(|| {
                Error::Key(format!("{}: not 64 hexadecimal characters", path.display()))
            })?;
            Ok(SecretKey::from_bytes(&bytes))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            let mut text = String::new();
            for byte in key.to_bytes() {
                write!(text, "{byte:02x}").map_err(|error| Error::Key(error.to_string()))?;
            }
            write_private(path, &text)
                .map_err(|error| Error::Key(format!("{}: {error}", path.display())))?;
            Ok(key)
        }
        Err(error) => Err(Error::Key(format!("{}: {error}", path.display()))),
    }
}

/// A key as 64 hexadecimal characters, the form in which it is kept sealed.
#[must_use]
pub fn key_to_hex(key: &SecretKey) -> String {
    key.to_bytes()
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

/// The key that 64 hexadecimal characters say; none for any other text.
#[must_use]
pub fn key_from_hex(text: &str) -> Option<SecretKey> {
    unhex(text).map(|bytes| SecretKey::from_bytes(&bytes))
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut bytes = [0_u8; 32];
    for (slot, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}

fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// The address of the endpoint `id` (its public key as text): by the relay it is homed on, and by the direct addresses it may have.
///
/// # Errors
/// [`Error::Address`] or [`Error::Relay`] when one of them does not parse.
pub fn address(id: &str, direct: &[String], relay: Option<&str>) -> Result<EndpointAddr, Error> {
    let id: EndpointId = id
        .parse()
        .map_err(|error| Error::Address(format!("{id}: {error}")))?;
    let mut addr = EndpointAddr::new(id);
    for direct in direct {
        let parsed: SocketAddr = direct
            .parse()
            .map_err(|error| Error::Address(format!("{direct}: {error}")))?;
        addr = addr.with_ip_addr(parsed);
    }
    if let Some(relay) = relay {
        addr = addr.with_relay_url(
            relay
                .parse::<RelayUrl>()
                .map_err(|error| Error::Relay(format!("{relay}: {error}")))?,
        );
    }
    Ok(addr)
}
