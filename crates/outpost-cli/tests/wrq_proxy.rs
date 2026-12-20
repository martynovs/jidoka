//! Integration tests for the Outpost loopback `wrq` HTTP proxy, hook endpoints, `PATH` wrapper,
//! and `WrqActivity` watchdog integration.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use jidoka_outpost_cli::mcp::{Tokens, WorkerBinding, WorkerGit};
use jidoka_outpost_cli::mirror::Mirrors;
use jidoka_outpost_cli::wrq_proxy::{self, WrqActivity, WrqUpstream, write_wrq_wrapper};
use jidoka_outpost_store::{OutpostStore, WorkerId};
use jidoka_outpost_store_sqlite::Sqlite;
use serde_json::json;

fn read_http_request(stream: &mut std::net::TcpStream) -> std::io::Result<String> {
    let mut req_bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            req_bytes.extend_from_slice(chunk);
        }
        let text = String::from_utf8_lossy(&req_bytes);
        if let Some((head, tail)) = text.split_once("\r\n\r\n") {
            let want: usize = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if tail.len() >= want {
                break;
            }
        }
    }
    Ok(String::from_utf8_lossy(&req_bytes).into_owned())
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build(),
    )
}

#[tokio::test]
async fn wrq_proxy_authenticates_injects_tags_swaps_token_and_emits_events() {
    let captured = Arc::new(Mutex::new(String::new()));
    let captured_srv = Arc::clone(&captured);
    let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_thread = std::thread::spawn(move || {
        let (mut stream, _) = upstream_listener.accept().unwrap();
        *captured_srv.lock().unwrap() = read_http_request(&mut stream).unwrap();
        let body = r#"{"id":"wrq-99"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    let tmp_dir = std::env::temp_dir().join(format!("jidoka-wrq-proxy-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let tokens = Arc::new(Tokens::default());
    let worker = WorkerId("dev-1".to_owned());
    let bearer = tokens.mint(&worker, &["done"]).unwrap();
    let git = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        "git",
        tmp_dir.join("mirrors"),
    ))));
    git.bind(
        worker.clone(),
        WorkerBinding {
            project: "jidoka".to_owned(),
            issue: "jidoka#15".to_owned(),
            url: "https://example.invalid/repo.git".to_owned(),
            worktree: tmp_dir.join("wt"),
            branch: "ji/feat/15".to_owned(),
        },
    );
    let activity = Arc::new(WrqActivity::default());
    let router = wrq_proxy::router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::clone(&git),
        Arc::clone(&activity),
        Some(WrqUpstream {
            base_url: format!("http://{upstream_addr}"),
            token: Some("secret-upstream-tok".to_owned()),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { drop(axum::serve(listener, router).await) });

    // Unauthenticated request rejected with 401.
    let unauth_status = tokio::task::spawn_blocking(move || {
        http_agent()
            .post(&format!("http://{addr}/wrq/api/v1/jobs"))
            .send(b"{}")
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(unauth_status, 401);

    // Authenticated job submission swaps bearer, injects source tags, and emits wrq_started + wrq_finished.
    let b_clone = bearer.clone();
    let (status, resp_body) = tokio::task::spawn_blocking(move || {
        let mut r = http_agent()
            .post(&format!("http://{addr}/wrq/api/v1/jobs"))
            .header("Authorization", &format!("Bearer {b_clone}"))
            .header("Content-Type", "application/json")
            .send(
                json!({"job": "gate", "source": null})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap();
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap())
    })
    .await
    .unwrap();
    assert_eq!(status, 200);
    assert!(resp_body.contains("wrq-99"));
    upstream_thread.join().unwrap();

    let raw_req = captured.lock().unwrap().clone();
    assert!(raw_req.contains("Bearer secret-upstream-tok") && !raw_req.contains(&bearer));
    assert!(
        raw_req.contains("X-Jidoka-Project: jidoka")
            || raw_req.contains("x-jidoka-project: jidoka")
    );
    assert!(
        raw_req.contains("\"project\":\"jidoka\"")
            && raw_req.contains("\"issue\":\"jidoka#15\"")
            && raw_req.contains("\"worker\":\"dev-1\"")
    );
    assert!(!activity.is_busy(&worker));

    let events = store.events_after(0, 10).unwrap();
    assert!(events.iter().any(|e| e.kind == "wrq_started"));
    assert!(events.iter().any(|e| e.kind == "wrq_finished"));
    for ev in &events {
        let _ = jidoka_outpost_cli::events::to_wire(ev).unwrap();
    }
    std::fs::remove_dir_all(&tmp_dir).unwrap();
    task.abort();
}

#[tokio::test]
async fn wrq_hooks_and_wrapper_track_activity() {
    let tmp_dir = std::env::temp_dir().join(format!("jidoka-wrq-hooks-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let tokens = Arc::new(Tokens::default());
    let worker = WorkerId("dev-2".to_owned());
    let bearer = tokens.mint(&worker, &["done"]).unwrap();
    let git = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        "git",
        tmp_dir.join("mirrors"),
    ))));
    let activity = Arc::new(WrqActivity::default());
    let router = wrq_proxy::router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::clone(&git),
        Arc::clone(&activity),
        None,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { drop(axum::serve(listener, router).await) });

    let b1 = bearer.clone();
    let s1 = tokio::task::spawn_blocking(move || {
        ureq::post(&format!("http://{addr}/wrq/hook/start"))
            .header("Authorization", &format!("Bearer {b1}"))
            .send(
                json!({"job_id": "j1", "job_name": "gate"})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(s1, 204);
    assert!(activity.is_busy(&worker));

    let b2 = bearer.clone();
    let s2 = tokio::task::spawn_blocking(move || {
        ureq::post(&format!("http://{addr}/wrq/hook/finish"))
            .header("Authorization", &format!("Bearer {b2}"))
            .send(
                json!({"job_id": "j1", "job_name": "gate", "outcome": "passed"})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(s2, 204);
    assert!(!activity.is_busy(&worker));

    // Unconfigured upstream returns 502; leave on unknown worker is a no-op; clear resets busy.
    let b3 = bearer.clone();
    let s3 = tokio::task::spawn_blocking(move || {
        let cfg = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build();
        ureq::Agent::new_with_config(cfg)
            .get(&format!("http://{addr}/wrq/api/v1/jobs/1"))
            .header("Authorization", &format!("Bearer {b3}"))
            .call()
            .unwrap()
            .status()
            .as_u16()
    })
    .await
    .unwrap();
    assert_eq!(s3, 502);
    activity.leave(&WorkerId("nobody".to_owned()));
    activity.enter(&worker);
    activity.clear(&worker);
    assert!(!activity.is_busy(&worker));

    std::fs::remove_dir_all(&tmp_dir).unwrap();
    task.abort();
}

#[test]
fn install_wrq_env_respects_proxy_enabled_and_quotes_wrapper() {
    let tmp_dir = std::env::temp_dir().join(format!("jidoka-wrq-env-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let wrapper = write_wrq_wrapper(
        &tmp_dir.join("bin"),
        &tmp_dir.join("real'wrq"),
        "http://127.0.0.1:9999",
        &tmp_dir.join("bearer"),
        true,
    )
    .unwrap();
    let script = std::fs::read_to_string(&wrapper).unwrap();
    assert!(script.contains("/wrq/hook/start"));
    assert!(script.contains("/wrq/hook/finish"));
    assert!(script.contains("real'\\''wrq"));
    assert!(script.contains("export WRQ_TOKEN=\"$BEARER\""));

    let wrapper_no_proxy = write_wrq_wrapper(
        &tmp_dir.join("bin-noproxy"),
        &tmp_dir.join("real-wrq"),
        "http://127.0.0.1:9999",
        &tmp_dir.join("bearer"),
        false,
    )
    .unwrap();
    let script_no_proxy = std::fs::read_to_string(&wrapper_no_proxy).unwrap();
    assert!(!script_no_proxy.contains("export WRQ_TOKEN"));

    let mut env = std::collections::BTreeMap::new();
    wrq_proxy::install_wrq_env(
        &mut env,
        &tmp_dir.join("bin2"),
        "http://127.0.0.1:9999/",
        &tmp_dir.join("bearer"),
        Some(&tmp_dir.join("real-wrq")),
        true,
    );
    assert_eq!(
        env.get("WRQ_URL").map(String::as_str),
        Some("http://127.0.0.1:9999/wrq")
    );
    assert!(env["PATH"].contains("bin2"));

    let mut env_no_proxy = std::collections::BTreeMap::new();
    wrq_proxy::install_wrq_env(
        &mut env_no_proxy,
        &tmp_dir.join("bin3"),
        "http://127.0.0.1:9999",
        &tmp_dir.join("bearer"),
        None,
        false,
    );
    assert_eq!(env_no_proxy.get("WRQ_URL"), None);

    let mut env_no_bin = std::collections::BTreeMap::new();
    wrq_proxy::install_wrq_env(
        &mut env_no_bin,
        &tmp_dir.join("bin4"),
        "http://127.0.0.1:9999",
        &tmp_dir.join("bearer"),
        None,
        true,
    );
    assert_eq!(env_no_bin.get("WRQ_URL"), None);
    assert_eq!(env_no_bin.get("PATH"), None);
    std::fs::remove_dir_all(&tmp_dir).unwrap();
}

#[tokio::test]
async fn wrq_proxy_forwards_get_and_non_json_body() {
    let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_thread = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = upstream_listener.accept().unwrap();
            let _ = read_http_request(&mut stream).unwrap();
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });
    let tmp_dir = std::env::temp_dir().join(format!("jidoka-wrq-get-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let tokens = Arc::new(Tokens::default());
    let worker = WorkerId("dev-3".to_owned());
    let bearer = tokens.mint(&worker, &["done"]).unwrap();
    let git = Arc::new(WorkerGit::new(Arc::new(Mirrors::new(
        "git",
        tmp_dir.join("mirrors"),
    ))));
    git.bind(
        worker.clone(),
        WorkerBinding {
            project: "jidoka".to_owned(),
            issue: "jidoka#15".to_owned(),
            url: "https://example.invalid/repo.git".to_owned(),
            worktree: tmp_dir.join("wt"),
            branch: "ji/feat/15".to_owned(),
        },
    );
    let router = wrq_proxy::router(
        Arc::clone(&tokens),
        Arc::clone(&store),
        Arc::clone(&git),
        Arc::new(WrqActivity::default()),
        Some(WrqUpstream {
            base_url: format!("http://{upstream_addr}"),
            token: Some("tok".to_owned()),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { drop(axum::serve(listener, router).await) });

    let (b1, b2) = (bearer.clone(), bearer);
    let (s1, s2) = tokio::task::spawn_blocking(move || {
        let a = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build(),
        );
        let r1 = a
            .get(&format!("http://{addr}/wrq/api/v1/jobs/1?verbose=true"))
            .header("Authorization", &format!("Bearer {b1}"))
            .call()
            .unwrap()
            .status()
            .as_u16();
        let r2 = a
            .post(&format!("http://{addr}/wrq/api/v1/raw"))
            .header("Authorization", &format!("Bearer {b2}"))
            .header("Content-Type", "text/plain")
            .send(b"plain-text")
            .unwrap()
            .status()
            .as_u16();
        let r_trav = a
            .get(&format!("http://{addr}/wrq/api/..%2Fsecret"))
            .header("Authorization", &format!("Bearer {b1}"))
            .call()
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(r_trav, 400);
        let r_qinj = a
            .get(&format!("http://{addr}/wrq/api/jobs%3Fevil=1"))
            .header("Authorization", &format!("Bearer {b1}"))
            .call()
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(r_qinj, 400);
        let r_method = a
            .options(&format!("http://{addr}/wrq/api/v1/jobs"))
            .header("Authorization", &format!("Bearer {b1}"))
            .call()
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(r_method, 405);
        (r1, r2)
    })
    .await
    .unwrap();
    assert_eq!((s1, s2), (200, 200));
    upstream_thread.join().unwrap();
    std::fs::remove_dir_all(&tmp_dir).unwrap();
    task.abort();
}
