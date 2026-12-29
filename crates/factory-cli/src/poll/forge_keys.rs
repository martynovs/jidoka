use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use jidoka_domain::failure::{Resolution, Subject, Thing};
use jidoka_factory_store::{Error, Failures, ForgeKey, ForgeSsh, Registry};
use jidoka_forge::Error as ForgeError;
use jidoka_protocol::types::MirrorRoute;
use sha2::{Digest as _, Sha256};
use url::Url;

use super::{Project, Trouble};
use crate::{clock, faults};

const FAILURE: &str = "forge_key_registration";

pub(crate) fn confirm(
    url: &str,
    host_keys: &[String],
    repo: &str,
) -> Result<ForgeSsh, &'static str> {
    let endpoint = Url::parse(url)
        .ok()
        .ok_or("the Forge SSH endpoint must be an ssh:// URL")?;
    if endpoint.scheme() != "ssh"
        || endpoint.host_str().is_none()
        || endpoint.username().is_empty()
        || endpoint.username().starts_with('-')
        || !endpoint
            .username()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
        || endpoint.port() == Some(0)
        || url.len() > 1024
    {
        return Err(
            "the Forge SSH endpoint must be ssh://user@host[:port]/owner/repository.git without credentials",
        );
    }
    let path = endpoint.path().strip_prefix('/').unwrap_or_default();
    if path != repo && path.strip_suffix(".git") != Some(repo) {
        return Err("the Forge SSH endpoint must name the Project's repository");
    }
    if host_keys.is_empty() || host_keys.len() > 16 {
        return Err("confirm between one and sixteen Forge host keys");
    }
    let mut keys = host_keys
        .iter()
        .map(|line| {
            key_text(line, false)
                .ok_or("a Forge host key must be an OpenSSH public key: algorithm and key data")
        })
        .collect::<Result<Vec<_>, _>>()?;
    keys.sort_unstable();
    keys.dedup();
    Ok(ForgeSsh {
        url: endpoint.into(),
        host_keys: keys,
    })
}

fn key_text(text: &str, forge_key: bool) -> Option<String> {
    if text.len() > 4096 || text.contains(['\n', '\r', '\0']) {
        return None;
    }
    let mut fields = text.split_ascii_whitespace();
    let algorithm = fields.next()?;
    let encoded = fields.next()?;
    if if forge_key {
        algorithm != "ssh-ed25519"
    } else {
        !matches!(
            algorithm,
            "ssh-ed25519"
                | "ssh-rsa"
                | "ecdsa-sha2-nistp256"
                | "ecdsa-sha2-nistp384"
                | "ecdsa-sha2-nistp521"
        )
    } {
        return None;
    }
    let data = STANDARD_NO_PAD.decode(encoded.trim_end_matches('=')).ok()?;
    let payload = key_payload(&data, algorithm)?;
    if algorithm == "ssh-ed25519" && (payload.len() != 36 || !payload.starts_with(&[0, 0, 0, 32])) {
        return None;
    }
    Some(format!("{algorithm} {}", STANDARD.encode(data)))
}

fn key_payload<'a>(data: &'a [u8], algorithm: &str) -> Option<&'a [u8]> {
    let (length, tail) = data.split_first_chunk::<4>()?;
    let size = usize::try_from(u32::from_be_bytes(*length)).ok()?;
    let (name, payload) = tail.split_at_checked(size)?;
    (name == algorithm.as_bytes() && payload.len() >= 4).then_some(payload)
}

pub(crate) fn offered_key(text: &str) -> Option<String> {
    key_text(text, true)
}

pub(crate) fn route(ssh: ForgeSsh) -> Option<MirrorRoute> {
    let url = Url::parse(&ssh.url).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    let name = match url.port() {
        Some(port) if port != 22 => format!("[{host}]:{port}"),
        _ => host.to_owned(),
    };
    let mut known_hosts = String::new();
    for key in ssh.host_keys {
        known_hosts.push_str(&name);
        known_hosts.push(' ');
        known_hosts.push_str(&key);
        known_hosts.push('\n');
    }
    (!known_hosts.is_empty()).then_some(MirrorRoute {
        ssh_url: ssh.url,
        known_hosts,
    })
}

fn title(key: &ForgeKey) -> String {
    let mut digest = Sha256::new();
    for part in [&key.project, &key.outpost, &key.public_key] {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    format!("jidoka-{}", URL_SAFE_NO_PAD.encode(digest.finalize()))
}

fn remove(project: &Project, key: &ForgeKey, title: &str) -> Result<(), ForgeError> {
    let find = || {
        project
            .forge
            .find_deploy_key_for_revocation(&project.repo, title, &key.public_key)
    };
    let Some(id) = find()? else {
        return Ok(());
    };
    match project.forge.revoke_deploy_key(&project.repo, id) {
        Err(error @ ForgeError::NotFound(_)) => match find()? {
            None => Ok(()),
            Some(_) => Err(error),
        },
        result => result,
    }
}

fn reconcile(store: &impl Registry, project: &Project, key: &ForgeKey) -> Result<(), String> {
    let stored = |error: Error| error.to_string();
    let retired = key.revoking
        || store
            .project_ssh_for_outpost(&project.id, &key.outpost, &[])
            .map_err(stored)?
            .is_none();
    if retired {
        store.retire_forge_key(key).map_err(stored)?;
        remove(project, key, &title(key))
            .map_err(|error| format!("cannot revoke the Forge key: {error}"))?;
        return store.forget_forge_key(key).map_err(stored);
    }
    if key.forge_id.is_some() {
        return Ok(());
    }
    let title = title(key);
    let found = project.forge.find_deploy_key(&project.repo, &title, &key.public_key)
        .and_then(|found| match found {
            Some(found) => Ok(found),
            None => project.forge.register_deploy_key(&project.repo, &title, &key.public_key),
        })
        .map_err(|error| format!("cannot register the Forge key; confirm the Project credential can manage deploy keys: {error}"))?;
    store.record_forge_key(key, found).map_err(stored)
}

fn report(store: &impl Failures, forge: &str, project: &String, why: &str) -> Result<(), Error> {
    let subject = Subject {
        thing: Thing::Forge,
        name: forge.to_owned(),
        outpost: None,
        seen_by: Some(project.clone()),
    };
    store
        .report_failure(
            FAILURE,
            &subject,
            std::slice::from_ref(project),
            why,
            clock::now_ms(),
        )
        .map(drop)
}

fn clear(store: &impl Failures, project: &str) -> Result<(), Error> {
    let at = clock::now_ms();
    for (id, failure) in faults::open_of(store, FAILURE)? {
        if failure.subject.seen_by.as_deref() == Some(project) {
            store.resolve_failure(id, Resolution::Cleared, at)?;
        }
    }
    Ok(())
}

#[test]
fn clearing_a_forge_key_failure_leaves_other_projects_on_the_same_forge_open() {
    let store = jidoka_factory_store_sqlite::Sqlite::memory().unwrap();
    for project in ["widgets", "tools"] {
        report(&store, "forge", &project.to_owned(), "registration refused").unwrap();
    }
    clear(&store, "widgets").unwrap();
    let open = faults::open_of(&store, FAILURE).unwrap();
    let projects: Vec<_> = open
        .iter()
        .map(|(_, failure)| failure.subject.seen_by.as_deref())
        .collect();
    assert_eq!(projects, [Some("tools")]);
}

pub(super) fn unavailable(
    store: &(impl Registry + Failures),
    forge: &str,
    trouble: &Trouble,
) -> Result<(), Error> {
    let keys = store.forge_keys(&trouble.project)?;
    if keys
        .iter()
        .any(|key| key.revoking || key.forge_id.is_none())
    {
        report(
            store,
            forge,
            &trouble.project,
            &format!(
                "cannot reconcile the Forge key; check the Project credential: {}",
                trouble.what
            ),
        )
    } else if keys.is_empty() {
        clear(store, &trouble.project)
    } else {
        Ok(())
    }
}

pub(super) fn poll<S: Registry + Failures>(store: &S, project: &Project) -> Vec<Trouble> {
    let trouble = |what| Trouble {
        project: project.id.clone(),
        what,
        again: false,
    };
    let keys = match store.forge_keys(&project.id) {
        Ok(keys) => keys,
        Err(error) => return vec![trouble(error.to_string())],
    };
    let mut troubles: Vec<_> = keys
        .iter()
        .filter(|key| key.revoking)
        .chain(keys.iter().filter(|key| !key.revoking))
        .filter_map(|key| {
            reconcile(store, project, key)
                .err()
                .map(|error| trouble(format!("Outpost {}: {error}", key.outpost)))
        })
        .collect();
    let result = if let Some(first) = troubles.first() {
        report(store, project.forge_name(), &project.id, &first.what)
    } else {
        clear(store, &project.id)
    };
    if let Err(error) = result {
        troubles.push(trouble(error.to_string()));
    }
    troubles
}
