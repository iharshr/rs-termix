//! Exercise the real HTTP client, GitHub device grants, ciphertext-only Contents API,
//! SQLite and the worker against a disposable loopback service. No external keys.
use super::*;
use axum::{
    Router,
    http::{HeaderMap, Method, Uri},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::path::PathBuf;

const TOKEN: &str = "synthetic-token-not-for-github";
const PHRASE: &str = "only for the synthetic test";
const REPO: &str = "fixture/config";
#[derive(Default)]
struct Mock {
    revision: u64,
    encrypted: Vec<u8>,
    polls: usize,
    refreshes: usize,
    public: bool,
}
type Server = Arc<StdMutex<Mock>>;
async fn respond(
    HttpState(server): HttpState<Server>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut m = server.lock().unwrap();
    assert!(uri.query().is_none());
    if uri.path().starts_with("/login/") {
        assert!(!headers.contains_key("authorization"));
        let form = std::str::from_utf8(&body).unwrap();
        assert!(form.contains("client_id=public-app-id") && !form.contains("client_secret"));
        if uri.path() == "/login/device/code" {
            return Json(json!({"user_code":"ABCD-1234","device_code":"private-device-value","verification_uri":"https://github.com/login/device","expires_in":300,"interval":1})).into_response();
        }
        assert_eq!(uri.path(), "/login/oauth/access_token");
        if form.contains("grant_type=refresh_token") {
            assert!(form.contains("refresh_token=private-refresh"));
            m.refreshes += 1;
            return Json(
                json!({"access_token":TOKEN,"refresh_token":"rotated","expires_in":28000}),
            )
            .into_response();
        }
        assert!(form.contains("device_code=private-device-value"));
        m.polls += 1;
        let result = match m.polls {
            1 => json!({"error":"authorization_pending"}),
            2 => json!({"error":"slow_down","interval":7}),
            _ => json!({"access_token":TOKEN,"refresh_token":"private-refresh","expires_in":90}),
        };
        return Json(result).into_response();
    }
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    match (method, uri.path()) {
        (Method::GET, "/user") => Json(json!({"login":"fixture","id":123})).into_response(),
        (Method::GET, "/repos/fixture/config") => {
            Json(json!({"private":!m.public,"full_name":REPO})).into_response()
        }
        (Method::GET, "/repos/fixture/config/contents/rs-termix/profiles.age") => {
            if m.encrypted.is_empty() {
                return StatusCode::NOT_FOUND.into_response();
            }
            Json(json!({"type":"file","encoding":"base64","sha":format!("{:040x}",m.revision),"size":m.encrypted.len(),"content":STANDARD.encode(&m.encrypted)})).into_response()
        }
        (Method::PUT, "/repos/fixture/config/contents/rs-termix/profiles.age") => {
            let data: Value = serde_json::from_slice(&body).unwrap();
            if m.revision == 0 {
                assert!(data.get("sha").is_none())
            } else if data["sha"] != format!("{:040x}", m.revision) {
                return StatusCode::CONFLICT.into_response();
            }
            let bytes = STANDARD.decode(data["content"].as_str().unwrap()).unwrap();
            assert!(bytes.starts_with(b"age-encryption.org/v1"));
            for val in [
                TOKEN,
                PHRASE,
                "test.invalid",
                "echo private",
                "/secret/folder",
                "private-refresh",
            ] {
                assert!(!bytes.windows(val.len()).any(|v| v == val.as_bytes()));
            }
            m.encrypted = bytes;
            m.revision += 1;
            Json(json!({"content":{"sha":format!("{:040x}",m.revision)}})).into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}
async fn server() -> (Server, Provider) {
    let mock = Server::default();
    let router = Router::new().fallback(respond).with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Some(format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (mock, Provider { origin })
}
fn action(name: &str) -> Request {
    Request {
        action: name.into(),
        ..Default::default()
    }
}
async fn wait_for(a: &Manager, f: impl Fn(&Status) -> bool) -> Status {
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let v = a.request(action("status")).await.unwrap();
            if !v.busy && f(&v) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("account worker did not finish")
}
struct Db(PathBuf);
impl Db {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("rs-termix-account-{}.db", Uuid::new_v4())))
    }
}
impl Drop for Db {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
async fn open(db: &Db, p: &Provider) -> Manager {
    let store = Store::open(&db.0).await.unwrap();
    let manager = Manager::start(store, &db.0, true, p.clone(), "public-app-id".into());
    wait_for(&manager, |_| true).await;
    manager
}
fn preview() -> Request {
    Request {
        repo: REPO.into(),
        passphrase: PHRASE.into(),
        ..action("preview")
    }
}
fn enable(ticket: String, remember: bool) -> Request {
    Request {
        ticket,
        remember,
        ..action("enable")
    }
}
async fn sign_in(a: &Manager) {
    let status = a
        .request(Request {
            token: TOKEN.into(),
            ..action("token")
        })
        .await
        .unwrap();
    assert_eq!(status.login, "fixture");
    assert!(!serde_json::to_string(&status).unwrap().contains(TOKEN));
}
#[tokio::test]
async fn device_grant_pending_backoff_refresh_and_cancel() {
    let (mock, provider) = server().await;
    let mut device = provider.start("public-app-id").await.unwrap();
    assert!(matches!(
        provider.poll(&mut device).await.unwrap(),
        auth::Poll::Waiting
    ));
    assert!(matches!(
        provider.poll(&mut device).await.unwrap(),
        auth::Poll::Waiting
    ));
    assert_eq!(device.interval, 7);
    let db = Db::new();
    let a = open(&db, &provider).await;
    let result = a.request(action("login")).await.unwrap();
    assert_eq!(result.code, "ABCD-1234");
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("private-device-value")
    );
    wait_for(&a, |s| s.login == "fixture" && s.code.is_empty()).await;
    mock.lock().unwrap().public = true;
    let err = a.request(preview()).await.err().unwrap().to_string();
    assert!(err.contains("private") && !err.contains(PHRASE));
    assert_eq!(mock.lock().unwrap().refreshes, 1);
    assert_eq!(mock.lock().unwrap().revision, 0);
    a.request(action("logout")).await.unwrap();
    a.request(action("login")).await.unwrap();
    a.request(action("logout")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(a.request(action("status")).await.unwrap().login.is_empty());
    assert_eq!(mock.lock().unwrap().polls, 3);
}

#[tokio::test]
async fn encrypted_workspace_on_two_devices_auto_push_pull_restore_and_logout() {
    let (mock, p) = server().await;
    let (db_a, db_b) = (Db::new(), Db::new());
    let a = open(&db_a, &p).await;
    let store = &a.inner.store;
    let host = store
        .add_host(
            serde_json::from_value(
                json!({"name":"Demo","address":"test.invalid","port":22,"username":"demo"}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    store.save_bookmark(&host, "/secret/folder").await.unwrap();
    store
        .save_script(
            &host,
            None,
            rs_termix_core::NewScript {
                name: "Test".into(),
                command: "echo private".into(),
                directory: String::new(),
            },
        )
        .await
        .unwrap();
    for spec in [
        json!({"kind":"openconnect","name":"VPN","gateway":"vpn.test.invalid","protocol":"anyconnect"}),
        json!({"kind":"dynamic","name":"Proxy","host":rs_termix_core::Endpoint::from(&host),"listenPort":9091}),
    ] {
        store
            .save_network_profile(None, serde_json::from_value(spec).unwrap())
            .await
            .unwrap();
    }
    sign_in(&a).await;
    let first = a.request(preview()).await.unwrap();
    assert!(first.detail.contains("1 scripts, 1 tunnels, 1 VPN") && !first.ticket.is_empty());
    assert!(!serde_json::to_string(&first).unwrap().contains(PHRASE));
    let changes = Settings {
        sidebar_width: 350,
        split_stacked: true,
        ..Default::default()
    };
    a.request(Request {
        settings: Some(changes.clone()),
        ..action("settings")
    })
    .await
    .unwrap();
    assert!(
        a.request(enable(first.ticket.clone(), false))
            .await
            .is_err()
    );
    assert!(a.request(enable(first.ticket, false)).await.is_err());
    assert!(store.sync_state(REPO).await.unwrap().1.is_none());
    assert_eq!(mock.lock().unwrap().revision, 0);
    let plan = a.request(preview()).await.unwrap();
    let status = a.request(enable(plan.ticket, true)).await.unwrap();
    assert!(status.automatic && status.remembered && status.ticket.is_empty());
    let id = store.remembered_device().await.unwrap().unwrap();
    let key = a.inner.key(&id).unwrap();
    for word in [TOKEN, PHRASE, "private-refresh"] {
        assert!(
            !std::fs::read(&db_a.0)
                .unwrap()
                .windows(word.len())
                .any(|v| v == word.as_bytes())
        );
    }
    assert_eq!(mock.lock().unwrap().revision, 1);
    let b = open(&db_b, &p).await;
    sign_in(&b).await;
    assert!(
        b.request(Request {
            passphrase: "different passphrase".into(),
            ..preview()
        })
        .await
        .is_err()
    );
    let reviewed = b.request(preview()).await.unwrap();
    assert!(b.inner.store.list_hosts().await.unwrap().is_empty());
    // A reviewed pull must reject a moved SHA even if the ciphertext stayed identical.
    mock.lock().unwrap().revision += 1;
    assert!(b.request(enable(reviewed.ticket, false)).await.is_err());
    assert!(b.inner.store.list_hosts().await.unwrap().is_empty());
    let reviewed = b.request(preview()).await.unwrap();
    let received = b.request(enable(reviewed.ticket, false)).await.unwrap();
    assert_eq!(received.settings, changes);
    assert_eq!(received.generation, 1);
    assert_eq!(
        b.inner.store.sync_state(REPO).await.unwrap(),
        store.sync_state(REPO).await.unwrap()
    );
    assert_eq!(
        b.inner.store.list_network_profiles().await.unwrap().len(),
        2
    );
    assert_eq!(
        b.inner.store.list_scripts(&host).await.unwrap()[0].command,
        "echo private"
    );
    b.inner.store.save_bookmark(&host, "/other").await.unwrap();
    // Neither worker gets a manual Sync now. Simulate the remote poll becoming due.
    wait_for(&b, |_| mock.lock().unwrap().revision >= 3).await;
    a.inner.session.lock().await.last_attempt = None;
    wait_for(&a, |x| x.generation == 1).await;
    assert!(
        store
            .list_bookmarks(&host)
            .await
            .unwrap()
            .contains(&"/other".to_owned())
    );
    assert_eq!(mock.lock().unwrap().revision, 3);
    let paused = b.request(action("pause")).await.unwrap();
    assert!(!paused.automatic && !paused.login.is_empty());
    assert!(b.request(action("sync")).await.is_err());
    drop(a);
    let restored = open(&db_a, &p).await;
    let state = restored.request(action("status")).await.unwrap();
    assert!(state.automatic && state.remembered && state.last_sync > 0 && state.login == "fixture");
    let out = restored.request(action("logout")).await.unwrap();
    assert!(!out.automatic && out.login.is_empty() && !out.remembered);
    assert!(
        restored
            .inner
            .store
            .remembered_device()
            .await
            .unwrap()
            .is_none()
    );
    assert!(credentials::get(&key).await.is_err());
    assert_eq!(mock.lock().unwrap().revision, 3);
}
