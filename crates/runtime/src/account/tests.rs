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

mod live;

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
    default_repo: Option<Value>,
    create_status: Option<StatusCode>,
    creations: usize,
    repo_checks: usize,
    hide_new: bool,
    mismatch_id: bool,
    oauth_scope: Option<Value>,
    oauth_grants: usize,
    denied: bool,
    other_repo_checks: usize,
}
fn private_repo() -> Value {
    json!({"id":88,"private":true,"visibility":"private","full_name":"fixture/rs-termix-config","owner":{"id":123,"type":"User"},"fork":false,"permissions":{"push":true}})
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
        let oauth = form.contains(&format!("client_id={}", auth::OAUTH_CLIENT_ID));
        let scope = if oauth {
            m.oauth_scope.clone().unwrap_or(json!("repo"))
        } else {
            Value::Null
        };
        assert!(
            (oauth
                || form.contains("client_id=public-app-id")
                || form.contains(&format!("client_id={}", auth::CLIENT_ID)))
                && !form.contains("client_secret")
        );
        if uri.path() == "/login/device/code" {
            if oauth {
                assert_eq!(
                    form,
                    format!("client_id={}&scope=repo", auth::OAUTH_CLIENT_ID)
                );
                m.oauth_grants += 1;
            } else {
                assert!(!form.contains("scope="));
            }
            return Json(json!({"user_code":"ABCD-1234","device_code":"private-device-value","verification_uri":"https://github.com/login/device","expires_in":300,"interval":1})).into_response();
        }
        assert_eq!(uri.path(), "/login/oauth/access_token");
        assert!(!form.contains("scope="));
        if m.denied {
            return Json(json!({"error":"access_denied"})).into_response();
        }
        if form.contains("grant_type=refresh_token") {
            assert!(form.contains("refresh_token=private-refresh"));
            m.refreshes += 1;
            return Json(
                json!({"access_token":TOKEN,"refresh_token":"rotated","expires_in":28000,"scope":scope}),
            )
            .into_response();
        }
        assert!(form.contains("device_code=private-device-value"));
        m.polls += 1;
        let result = match m.polls {
            1 => json!({"error":"authorization_pending"}),
            2 => json!({"error":"slow_down","interval":7}),
            _ => {
                json!({"access_token":TOKEN,"refresh_token":"private-refresh","expires_in":90,"scope":scope})
            }
        };
        return Json(result).into_response();
    }
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    match (method, uri.path()) {
        (Method::GET, "/user") => Json(json!({"login":"fixture","id":123})).into_response(),
        (Method::GET, "/repos/fixture/rs-termix-config") => {
            m.repo_checks += 1;
            match &m.default_repo {
                Some(data) => Json(data.clone()).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
        (Method::POST, "/user/repos") => {
            m.creations += 1;
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({
                    "name":"rs-termix-config","private":true,"auto_init":true,
                    "has_issues":false,"has_wiki":false,"has_projects":false
                })
            );
            let created = private_repo();
            let status = m.create_status.unwrap_or(StatusCode::CREATED);
            if !m.hide_new && status != StatusCode::FORBIDDEN {
                let mut visible = created.clone();
                if m.mismatch_id {
                    visible["id"] = json!(112);
                }
                m.default_repo = Some(visible);
            }
            (status, Json(created)).into_response()
        }
        (Method::GET, "/repos/fixture/config") => {
            m.other_repo_checks += 1;
            Json(json!({"private":!m.public,"full_name":REPO})).into_response()
        }
        (
            Method::GET,
            "/repos/fixture/config/contents/rs-termix/profiles.age"
            | "/repos/fixture/rs-termix-config/contents/rs-termix/profiles.age",
        ) => {
            if m.encrypted.is_empty() {
                return StatusCode::NOT_FOUND.into_response();
            }
            Json(json!({"type":"file","encoding":"base64","sha":format!("{:040x}",m.revision),"size":m.encrypted.len(),"content":STANDARD.encode(&m.encrypted)})).into_response()
        }
        (
            Method::PUT,
            "/repos/fixture/config/contents/rs-termix/profiles.age"
            | "/repos/fixture/rs-termix-config/contents/rs-termix/profiles.age",
        ) => {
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
    (
        mock,
        Provider {
            origin,
            ..Default::default()
        },
    )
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

async fn managed_login(db: &Db, server: &Server, p: &Provider) -> (Manager, Status) {
    builtin_login(db, server, p, "login").await
}
async fn builtin_login(db: &Db, server: &Server, p: &Provider, method: &str) -> (Manager, Status) {
    let store = Store::open(&db.0).await.unwrap();
    let manager = Manager::start(store, &db.0, true, p.clone(), auth::CLIENT_ID.into());
    wait_for(&manager, |_| true).await;
    server.lock().unwrap().polls = 2;
    let prompt = manager.request(action(method)).await.unwrap();
    assert_eq!(prompt.oauth, method == "login-oauth");
    assert!(prompt.configured && prompt.managed && prompt.login.is_empty());
    let status = wait_for(&manager, |s| s.code.is_empty()).await;
    if !status.login.is_empty() {
        assert_eq!(status.login, "fixture");
        assert_eq!(status.repo, "fixture/rs-termix-config");
        assert_eq!(status.oauth, method == "login-oauth");
    }
    assert!(!status.automatic && status.ticket.is_empty());
    (manager, status)
}

#[tokio::test]
async fn oauth_provisions_once_and_syncs_encrypted_data_with_restricted_devices() {
    let (server, p) = server().await;
    let (db, other) = (Db::new(), Db::new());
    let (a, created) = builtin_login(&db, &server, &p, "login-oauth").await;
    assert!(
        created.oauth
            && created.managed
            && !created.needs_setup
            && created.detail.starts_with("Created private")
    );
    assert!(!serde_json::to_string(&created).unwrap().contains(TOKEN));
    {
        let m = server.lock().unwrap();
        assert_eq!(
            (
                m.oauth_grants,
                m.creations,
                m.repo_checks,
                m.refreshes,
                m.revision
            ),
            (1, 1, 2, 1, 0)
        );
    }
    let host = seed_workspace(&a.inner.store).await;
    assert!(a.request(preview()).await.is_err());
    assert_eq!(server.lock().unwrap().other_repo_checks, 0);
    let unlock = || Request {
        repo: created.repo.clone(),
        ..preview()
    };
    let reviewed = a.request(unlock()).await.unwrap();
    assert_eq!(server.lock().unwrap().revision, 0);
    let active = a.request(enable(reviewed.ticket, true)).await.unwrap();
    assert!(active.automatic && active.oauth && active.remembered);
    assert_eq!(server.lock().unwrap().revision, 1);
    drop(a);
    let restored = Manager::start(
        Store::open(&db.0).await.unwrap(),
        &db.0,
        true,
        p.clone(),
        auth::CLIENT_ID.into(),
    );
    let state = wait_for(&restored, |_| true).await;
    assert!(state.automatic && state.oauth && state.remembered && state.last_sync > 0);
    let out = restored.request(action("logout")).await.unwrap();
    assert!(out.managed && !out.oauth && !out.remembered);
    let (b, found) = managed_login(&other, &server, &p).await;
    assert!(!found.oauth && !found.needs_setup && found.detail.starts_with("Found"));
    let review = b.request(unlock()).await.unwrap();
    b.request(enable(review.ticket, false)).await.unwrap();
    assert_eq!(
        b.inner.store.list_scripts(&host).await.unwrap()[0].command,
        "echo private"
    );
    assert_eq!(
        b.inner
            .store
            .list_network_profiles()
            .await
            .unwrap()
            .profiles
            .len(),
        2
    );
    let m = server.lock().unwrap();
    assert_eq!((m.creations, m.revision, m.oauth_grants), (1, 1, 1));
}

#[tokio::test]
async fn oauth_does_not_follow_replaced_or_unsafe_repositories() {
    let (server, p) = server().await;
    let db = Db::new();
    server.lock().unwrap().default_repo = Some(private_repo());
    let (a, found) = builtin_login(&db, &server, &p, "login-oauth").await;
    assert!(found.oauth && !found.needs_setup && found.detail.starts_with("Found"));
    let unlock = || Request {
        repo: found.repo.clone(),
        ..preview()
    };
    let plan = a.request(unlock()).await.unwrap();
    server.lock().unwrap().default_repo.as_mut().unwrap()["id"] = json!(999);
    assert!(a.request(enable(plan.ticket, false)).await.is_err());
    for (key, value) in [
        ("id", json!(999)),
        ("private", json!(false)),
        ("fork", json!(true)),
        ("owner", json!({"type":"User","id":321})),
        ("permissions", json!({"push":false})),
        ("full_name", json!("other/rs-termix-config")),
    ] {
        let mut data = private_repo();
        data[key] = value;
        server.lock().unwrap().default_repo = Some(data);
        assert!(a.request(unlock()).await.is_err());
    }
    let m = server.lock().unwrap();
    assert_eq!((m.creations, m.revision), (0, 0));
}

#[tokio::test]
async fn oauth_rejects_missing_and_unexpected_scopes_denial_and_implicit_selection() {
    let (server, p) = server().await;
    let db = Db::new();
    let custom = open(&db, &p).await;
    assert!(custom.request(action("login-oauth")).await.is_err());
    let manual = Manager::start(
        Store::open(&db.0).await.unwrap(),
        &db.0,
        true,
        p.clone(),
        String::new(),
    );
    wait_for(&manual, |_| true).await;
    assert!(
        manual
            .request(Request {
                client_id: auth::OAUTH_CLIENT_ID.into(),
                ..action("login")
            })
            .await
            .is_err()
    );
    assert_eq!(server.lock().unwrap().oauth_grants, 0);
    for scope in [Value::Null, json!("public_repo"), json!("repo,workflow")] {
        server.lock().unwrap().oauth_scope = Some(scope);
        let (_, state) = builtin_login(&db, &server, &p, "login-oauth").await;
        assert!(state.login.is_empty() && !state.oauth && state.detail.contains("scope"));
    }
    server.lock().unwrap().denied = true;
    let (_, declined) = builtin_login(&db, &server, &p, "login-oauth").await;
    assert!(declined.login.is_empty() && !declined.oauth && declined.detail.contains("declined"));
    let m = server.lock().unwrap();
    assert_eq!((m.repo_checks, m.creations, m.revision), (0, 0, 0));
}

#[tokio::test]
async fn oauth_setup_failure_requires_explicit_retry_and_cannot_run_cli() {
    let (server, p) = server().await;
    server.lock().unwrap().create_status = Some(StatusCode::FORBIDDEN);
    let db = Db::new();
    let (a, initial) = builtin_login(&db, &server, &p, "login-oauth").await;
    assert!(
        initial.oauth
            && initial.needs_setup
            && initial.detail.contains("OAuth")
            && !initial.detail.contains("Install")
    );
    assert!(a.request(action("check-install")).await.is_err());
    assert!(
        a.request(Request {
            use_cli: true,
            ..action("setup")
        })
        .await
        .is_err()
    );
    assert!(
        a.request(Request {
            repo: initial.repo.clone(),
            ..preview()
        })
        .await
        .is_err()
    );
    assert_eq!(server.lock().unwrap().creations, 1);
    server.lock().unwrap().create_status = Some(StatusCode::CONFLICT);
    let ready = a.request(action("setup")).await.unwrap();
    assert!(ready.oauth && !ready.needs_setup && ready.detail.starts_with("Found"));
    assert_eq!(server.lock().unwrap().revision, 0);
}

#[tokio::test]
async fn app_login_creates_private_repo_once_without_upload_then_reuses() {
    let (mock, p) = server().await;
    let db = Db::new();
    let (manager, created) = managed_login(&db, &mock, &p).await;
    assert!(!created.needs_setup && created.detail.starts_with("Created private"));
    assert_eq!(mock.lock().unwrap().creations, 1);
    assert_eq!(mock.lock().unwrap().repo_checks, 2);
    assert!(manager.request(action("setup")).await.is_err());
    assert!(
        !manager
            .inner
            .store
            .has_sync_base(&created.repo)
            .await
            .unwrap()
    );
    let plan = manager
        .request(Request {
            repo: created.repo,
            ..preview()
        })
        .await
        .unwrap();
    assert!(!plan.ticket.is_empty());
    manager.request(action("logout")).await.unwrap();
    let (_, existing) = managed_login(&db, &mock, &p).await;
    assert!(!existing.needs_setup && existing.detail.starts_with("Found private"));
    let m = mock.lock().unwrap();
    assert_eq!(m.creations, 1);
    assert_eq!(m.revision, 0);
}

#[tokio::test]
async fn provisioning_handles_installation_retry_and_creation_race() {
    let (mock, p) = server().await;
    mock.lock().unwrap().create_status = Some(StatusCode::FORBIDDEN);
    let db = Db::new();
    let (manager, status) = managed_login(&db, &mock, &p).await;
    assert!(status.needs_setup && status.detail.contains("GitHub did not allow"));
    let blind = manager.request(action("check-install")).await.unwrap();
    assert!(blind.needs_setup);
    assert_eq!(mock.lock().unwrap().creations, 1);
    mock.lock().unwrap().create_status = Some(StatusCode::UNPROCESSABLE_ENTITY);
    let retry = manager
        .request(Request {
            repo: "other/target".into(),
            ..action("setup")
        })
        .await
        .unwrap();
    assert_eq!(retry.repo, "fixture/rs-termix-config");
    assert!(!retry.needs_setup && retry.detail.starts_with("Found private"));
    assert_eq!(mock.lock().unwrap().creations, 2);
    assert_eq!(mock.lock().unwrap().revision, 0);
}

#[tokio::test]
async fn never_replaces_known_inaccessible_or_unsafe_vault() {
    let (mock, p) = server().await;
    let db = Db::new();
    let mut unsafe_repo = private_repo();
    unsafe_repo["private"] = json!(false);
    mock.lock().unwrap().default_repo = Some(unsafe_repo);
    let (manager, status) = managed_login(&db, &mock, &p).await;
    assert!(status.needs_setup && status.detail.contains("private"));
    for (key, value) in [
        ("archived", json!(true)),
        ("disabled", json!(true)),
        ("visibility", json!("public")),
        ("fork", json!(true)),
        ("owner", json!({"id":456,"type":"User"})),
        ("permissions", json!({"push":false})),
        ("full_name", json!("other/rs-termix-config")),
    ] {
        let mut data = private_repo();
        data[key] = value;
        mock.lock().unwrap().default_repo = Some(data);
        assert!(manager.request(action("setup")).await.is_err());
    }
    let store = &manager.inner.store;
    let (snapshot, _) = store.sync_state(&status.repo).await.unwrap();
    store
        .apply_sync(&status.repo, &snapshot, None, &snapshot, b"synthetic")
        .await
        .unwrap();
    mock.lock().unwrap().default_repo = None;
    assert!(
        manager
            .request(action("setup"))
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("previously synced")
    );
    assert_eq!(mock.lock().unwrap().creations, 0);
    manager.request(action("logout")).await.unwrap();
    sign_in(&manager).await;
    assert!(manager.request(action("setup")).await.is_err());
    assert_eq!(mock.lock().unwrap().creations, 0);
}

#[tokio::test]
async fn provisioning_requires_readback_of_same_private_repo() {
    let (mock, p) = server().await;
    mock.lock().unwrap().hide_new = true;
    let db = Db::new();
    let (manager, status) = managed_login(&db, &mock, &p).await;
    assert!(status.needs_setup && status.detail.contains("Install"));
    {
        let mut m = mock.lock().unwrap();
        m.hide_new = false;
        m.mismatch_id = true;
    }
    assert!(
        manager
            .request(action("setup"))
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("changed during setup")
    );
    assert_eq!(mock.lock().unwrap().revision, 0);
}

#[tokio::test]
async fn installation_after_login_reuses_approved_repo_without_writing() {
    let (mock, p) = server().await;
    mock.lock().unwrap().create_status = Some(StatusCode::FORBIDDEN);
    let db = Db::new();
    let (manager, status) = managed_login(&db, &mock, &p).await;
    assert!(status.needs_setup);
    mock.lock().unwrap().default_repo = Some(private_repo());
    let connected = manager.request(action("check-install")).await.unwrap();
    assert!(!connected.needs_setup && !connected.automatic);
    assert_eq!(mock.lock().unwrap().creations, 1);
    assert_eq!(mock.lock().unwrap().revision, 0);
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

async fn seed_workspace(store: &Store) -> rs_termix_core::Host {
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
    host
}

#[tokio::test]
async fn encrypted_workspace_on_two_devices_auto_push_pull_restore_and_logout() {
    use rs_termix_core::{Layout, LayoutTab};
    const NAME: &str = "Private arrangements";
    let (mock, p) = server().await;
    let (db_a, db_b) = (Db::new(), Db::new());
    let a = open(&db_a, &p).await;
    let store = &a.inner.store;
    let host = seed_workspace(store).await;
    let layout = Layout {
        tabs: vec![
            LayoutTab::Dashboard,
            LayoutTab::Terminal((&host).into()),
            LayoutTab::Files((&host).into()),
            LayoutTab::Scripts((&host).into()),
            LayoutTab::Network,
        ],
        visible: vec![1, 2, 3, 4],
        split: 0.45,
        cross: 0.6,
        stacked: true,
        assistant: true,
    };
    store.save_layout(NAME, &layout).await.unwrap();
    store
        .save_desktop_startup(true, Some(&layout))
        .await
        .unwrap();
    sign_in(&a).await;
    let first = a.request(preview()).await.unwrap();
    assert!(first.detail.contains("1 saved layout") && !first.detail.contains(NAME));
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
    assert!(
        !mock
            .lock()
            .unwrap()
            .encrypted
            .windows(NAME.len())
            .any(|v| v == NAME.as_bytes())
    );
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
    assert!(b.inner.store.list_layouts().await.unwrap().is_empty());
    // A reviewed pull must reject a moved SHA even if the ciphertext stayed identical.
    mock.lock().unwrap().revision += 1;
    assert!(b.request(enable(reviewed.ticket, false)).await.is_err());
    assert!(b.inner.store.list_hosts().await.unwrap().is_empty());
    let reviewed = b.request(preview()).await.unwrap();
    let received = b.request(enable(reviewed.ticket, false)).await.unwrap();
    assert_eq!(received.settings, changes);
    assert_eq!(received.generation, 1);
    assert_eq!(b.inner.store.load_layout(NAME).await.unwrap(), layout);
    assert_eq!(
        b.inner.store.desktop_startup().await.unwrap(),
        (false, None)
    );
    assert_eq!(
        b.inner.store.sync_state(REPO).await.unwrap(),
        store.sync_state(REPO).await.unwrap()
    );
    assert_eq!(
        b.inner
            .store
            .list_network_profiles()
            .await
            .unwrap()
            .profiles
            .len(),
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
    // A change to just the last named layout must trigger another automatic sync.
    b.inner.store.delete_layout(NAME).await.unwrap();
    wait_for(&b, |_| mock.lock().unwrap().revision >= 4).await;
    a.inner.session.lock().await.last_attempt = None;
    wait_for(&a, |x| x.generation == 2).await;
    assert!(store.list_layouts().await.unwrap().is_empty());
    assert_eq!(store.desktop_startup().await.unwrap(), (true, Some(layout)));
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
    assert_eq!(mock.lock().unwrap().revision, 4);
}

/// Two synced devices. The second one deleted the host that has local data on the first.
async fn device_with_a_held_deletion(
    p: &Provider,
    dbs: [&Db; 2],
) -> (Manager, rs_termix_core::Host) {
    let a = open(dbs[0], p).await;
    let host = seed_workspace(&a.inner.store).await;
    sign_in(&a).await;
    let plan = a.request(preview()).await.unwrap();
    a.request(enable(plan.ticket, false)).await.unwrap();
    a.request(action("pause")).await.unwrap();
    let b = open(dbs[1], p).await;
    sign_in(&b).await;
    let plan = b.request(preview()).await.unwrap();
    b.request(enable(plan.ticket, false)).await.unwrap();
    b.inner.store.delete_host(&host.id).await.unwrap();
    b.request(action("sync")).await.unwrap();
    b.request(action("pause")).await.unwrap();
    (a, host)
}

#[tokio::test]
async fn automatic_sync_starts_while_a_change_is_held() {
    let (mock, p) = server().await;
    let (db_a, db_b) = (Db::new(), Db::new());
    let (a, host) = device_with_a_held_deletion(&p, [&db_a, &db_b]).await;
    // The second round has nothing left to report except the hold.
    for remember in [false, true] {
        let plan = a.request(preview()).await.unwrap();
        assert!(plan.detail.contains("on hold"));
        let on = a.request(enable(plan.ticket, remember)).await.unwrap();
        assert!(on.automatic && on.last_sync > 0 && on.remembered == remember);
        assert!(on.detail.contains("on hold") && !on.detail.contains("needs attention"));
        if !remember {
            a.request(action("pause")).await.unwrap();
        }
    }
    let id = a.inner.store.remembered_device().await.unwrap().unwrap();
    assert!(credentials::get(&a.inner.key(&id).unwrap()).await.is_ok());
    // The worker runs: a new host is published without a manual sync.
    let revision = mock.lock().unwrap().revision;
    let extra = json!({"name":"Extra","address":"extra.invalid","port":22,"username":"demo"});
    let store = &a.inner.store;
    store
        .add_host(serde_json::from_value(extra).unwrap())
        .await
        .unwrap();
    let state = wait_for(&a, |_| mock.lock().unwrap().revision > revision).await;
    assert!(state.automatic && !state.detail.contains("needs attention"));
    assert_eq!(store.list_scripts(&host).await.unwrap().len(), 1);
    a.request(action("logout")).await.unwrap();
}

#[tokio::test]
async fn held_change_is_listed_idles_cheaply_and_is_settled_by_review() {
    for keep in [false, true] {
        let (mock, p) = server().await;
        let (db_a, db_b) = (Db::new(), Db::new());
        let (a, host) = device_with_a_held_deletion(&p, [&db_a, &db_b]).await;
        let settle = |review: &str| Request {
            hold: review.into(),
            ..action(if keep { "keep-mine" } else { "accept-theirs" })
        };
        assert!(a.request(settle("")).await.is_err());
        let plan = a.request(preview()).await.unwrap();
        let on = a.request(enable(plan.ticket, false)).await.unwrap();
        assert_eq!(on.held.len(), 1);
        let held = &on.held[0];
        assert!(held.deleted && held.remote.is_none() && !held.edited && !held.key);
        assert_eq!((held.scripts, held.folders), (1, 1));
        assert_eq!((held.remote_scripts, held.remote_folders), (0, 0));
        assert_eq!(held.local.as_ref().unwrap().address, "test.invalid");
        let json = serde_json::to_string(&on).unwrap();
        for secret in ["echo private", "/secret/folder", PHRASE, TOKEN] {
            assert!(!json.contains(secret));
        }

        // An idle check needs no passphrase work and keeps reporting the hold.
        {
            let mut s = a.inner.session.lock().await;
            let phrase = std::mem::replace(
                &mut s.vault.as_mut().unwrap().passphrase,
                "not the passphrase".into(),
            );
            a.inner.attempt(&mut s).await.unwrap();
            s.vault.as_mut().unwrap().passphrase = phrase;
        }
        let idle = a.request(action("status")).await.unwrap();
        assert!(idle.detail.contains("on hold"));
        assert_eq!(idle.held[0].review, held.review);

        // An answer to an older version is refused and the list is refreshed.
        let store = &a.inner.store;
        store.save_bookmark(&host, "/new").await.unwrap();
        a.request(action("sync")).await.unwrap();
        let old = a.request(settle(&held.review)).await.err().unwrap();
        assert_eq!(old.to_string(), STALE_HOLD);
        let now = a.request(action("status")).await.unwrap().held.remove(0);
        // Swapping a folder keeps the counts but not the review.
        store.remove_bookmark(&host, "/new").await.unwrap();
        store.save_bookmark(&host, "/newer").await.unwrap();
        let old = a.request(settle(&now.review)).await.err().unwrap();
        assert_eq!(old.to_string(), STALE_HOLD);
        assert_eq!(store.list_hosts().await.unwrap().len(), 1);

        let revision = mock.lock().unwrap().revision;
        let now = a.request(action("status")).await.unwrap().held.remove(0);
        assert_eq!(now.folders, 2);
        let done = a.request(settle(&now.review)).await.unwrap();
        assert!(done.held.is_empty() && !done.detail.contains("on hold"));
        assert_eq!(store.list_hosts().await.unwrap().len(), usize::from(keep));
        assert_eq!(
            store
                .list_bookmarks(&host)
                .await
                .map_or(0, |paths| paths.len()),
            if keep { 2 } else { 0 }
        );
        assert_eq!(mock.lock().unwrap().revision, revision + u64::from(keep));
        a.request(action("logout")).await.unwrap();
    }
}

#[test]
fn review_covers_script_and_folder_contents_without_showing_them() {
    let profile: Profile = serde_json::from_value(json!({
        "id":"a","name":"A","address":"a.test","port":22,"username":"demo",
        "folder":"","tags":[],"pinned":false
    }))
    .unwrap();
    let script = |command: &str| rs_termix_sync::Script {
        id: "s".into(),
        host_id: "a".into(),
        address: "a.test".into(),
        port: 22,
        username: "demo".into(),
        name: "Run".into(),
        command: command.into(),
        directory: String::new(),
    };
    let data = |command: &str, folder: &str| rs_termix_sync::HostData {
        scripts: vec![script(command)],
        folders: vec![folder.into()],
    };
    let held = HeldChange {
        id: "a".into(),
        label: "A".into(),
        change: Change::Modified,
        edited: false,
        local: Some(profile.clone()),
        remote: Some(profile),
        key: false,
        scripts: 1,
        folders: 1,
        local_data: data("echo one", "/one"),
        remote_data: data("echo two", "/two"),
    };
    let view = Held::from(&held);
    assert_eq!((view.remote_scripts, view.remote_folders), (1, 1));
    let shown = serde_json::to_string(&view).unwrap();
    assert!(!shown.contains("echo") && !shown.contains("/one") && !shown.contains("/two"));
    let mut reviews = std::collections::BTreeSet::from([view.review]);
    for (local, remote) in [
        (data("echo x", "/one"), data("echo two", "/two")),
        (data("echo one", "/x"), data("echo two", "/two")),
        (data("echo one", "/one"), data("echo x", "/two")),
        (data("echo one", "/one"), data("echo two", "/x")),
        (data("echo two", "/two"), data("echo one", "/one")),
    ] {
        let changed = HeldChange {
            local_data: local,
            remote_data: remote,
            ..held.clone()
        };
        assert!(reviews.insert(Held::from(&changed).review));
    }
}
