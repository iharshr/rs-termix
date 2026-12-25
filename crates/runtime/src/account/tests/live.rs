//! Manual acceptance test. Two independent processes authorize, each with an
//! empty database. Only the test binary can select a disposable GitHub branch.
use super::*;
use crate::github_sync::{Github, bounded_json};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

const PREFIX: &str = "rs-termix-live-test-";
const FIXTURE: &str = "/from-second-device";

async fn connect(db: &Db, repo: &str, branch: &str, label: &str) -> Result<(Manager, Github)> {
    let provider = Provider {
        origin: None,
        test_branch: Some(branch.into()),
    };
    let manager = Manager::start(
        Store::open(&db.0).await?,
        &db.0,
        true,
        provider,
        auth::CLIENT_ID.into(),
    );
    wait_for(&manager, |_| true).await;
    let prompt = manager.request(action("login")).await?;
    eprintln!(
        "Device {label} · https://github.com/login/device · {}",
        prompt.code
    );
    let ready = tokio::time::timeout(Duration::from_secs(900), async {
        loop {
            let v = manager.request(action("status")).await?;
            if !v.busy && v.code.is_empty() {
                break Ok::<_, anyhow::Error>(v);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await??;
    ensure!(
        ready.managed && !ready.needs_setup && ready.repo == repo && !ready.automatic,
        "Expected an existing private sync repository on the authorized personal account. {}",
        ready.detail
    );
    let gh = {
        let mut session = manager.inner.session.lock().await;
        manager.inner.github(&mut session).await?
    };
    ensure!(gh.test_branch.as_deref() == Some(branch));
    eprintln!("Device {label} signed in and verified the existing private repository");
    Ok((manager, gh))
}

async fn get(gh: &Github, repo: &str, path: &str) -> Result<Value> {
    let response = gh
        .request(Method::GET, &format!("repos/{repo}/{path}"))
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "GitHub GET {path} returned {}",
        response.status()
    );
    bounded_json(response).await
}

async fn head(gh: &Github, repo: &str, branch: &str) -> Result<String> {
    let data = get(gh, repo, &format!("git/ref/heads/{branch}")).await?;
    Ok(data["object"]["sha"]
        .as_str()
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid branch revision")?
        .into())
}

async fn cleanup(gh: &Github, repo: &str, branch: &str, base: &str) -> Result<()> {
    // Never remove unrelated work if someone changed the test branch.
    let sha = head(gh, repo, branch).await?;
    if sha != base {
        let diff = get(gh, repo, &format!("compare/{base}...{sha}")).await?;
        ensure!(
            diff["status"] == "ahead"
                && diff["total_commits"].as_u64().is_some_and(|n| n <= 2)
                && diff["files"]
                    .as_array()
                    .is_some_and(|f| f.len() == 1 && f[0]["filename"] == "rs-termix/profiles.age")
                && diff["commits"].as_array().is_some_and(|cs| cs
                    .iter()
                    .all(|c| c["commit"]["message"] == "Update encrypted rs-termix profiles")),
            "Test branch contains unexpected changes. Leaving it intact."
        );
    }
    ensure!(head(gh, repo, branch).await? == sha && gh.test_branch.as_deref() == Some(branch));
    let path = format!("repos/{repo}/git/refs/heads/{branch}");
    let deleted = gh.request(Method::DELETE, &path).send().await?;
    ensure!(
        deleted.status() == StatusCode::NO_CONTENT,
        "Could not remove test branch"
    );
    ensure!(
        gh.request(Method::GET, &format!("repos/{repo}/git/ref/heads/{branch}"))
            .send()
            .await?
            .status()
            == StatusCode::NOT_FOUND
    );
    ensure!(
        head(gh, repo, "main").await? == base,
        "Main changed during test"
    );
    eprintln!("Temporary branch removed and main verified unchanged");
    Ok(())
}

fn unlock(repo: &str, secret: &str) -> Request {
    Request {
        repo: repo.into(),
        passphrase: secret.into(),
        ..action("preview")
    }
}

async fn ciphertext(gh: &Github, repo: &str, secret: &str) -> Result<Vec<u8>> {
    let bytes = gh
        .read(repo)
        .await?
        .context("Expected encrypted fixture")?
        .bytes;
    ensure!(bytes.starts_with(b"age-encryption.org/v1\n"));
    for sample in [
        secret,
        "test.invalid",
        "echo private",
        "/secret/folder",
        FIXTURE,
    ] {
        ensure!(!bytes.windows(sample.len()).any(|s| s == sample.as_bytes()));
    }
    eprintln!(
        "GitHub returned {} bytes of age ciphertext without plaintext fixture values",
        bytes.len()
    );
    Ok(bytes)
}

async fn second(repo: &str, branch: &str) -> Result<()> {
    let mut secret = Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut secret)?;
    ensure!(secret.len() == 64);
    let db = Db::new();
    let (b, gh) = connect(&db, repo, branch, "B").await?;
    let store = &b.inner.store;
    let old = ciphertext(&gh, repo, &secret).await?;
    ensure!(
        b.request(unlock(repo, "intentionally wrong passphrase"))
            .await
            .is_err()
    );
    let plan = b.request(unlock(repo, &secret)).await?;
    ensure!(
        store.list_hosts().await?.is_empty()
            && gh.read(repo).await?.is_some_and(|r| r.bytes == old)
    );
    let state = b.request(enable(plan.ticket, false)).await?;
    let hosts = store.list_hosts().await?;
    ensure!(hosts.len() == 1 && hosts[0].address == "test.invalid");
    let host = &hosts[0];
    ensure!(
        state.automatic
            && !state.remembered
            && state.settings.sidebar_width == 350
            && state.settings.split_stacked
    );
    ensure!(store.list_bookmarks(host).await? == ["/secret/folder"]);
    ensure!(store.list_scripts(host).await?[0].command == "echo private");
    ensure!(store.list_network_profiles().await?.profiles.len() == 2);
    eprintln!(
        "B rejected the wrong passphrase, previewed without writing, then restored all six categories"
    );
    store.save_bookmark(host, FIXTURE).await?;
    tokio::time::timeout(Duration::from_secs(100), async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if store
                .sync_state(repo)
                .await?
                .1
                .is_some_and(|base| base != old)
            {
                break Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    ensure!(ciphertext(&gh, repo, &secret).await? != old);
    ensure!(b.request(action("logout")).await?.login.is_empty());
    eprintln!("B automatically uploaded a new bookmark and signed out");
    Ok(())
}

async fn exchange(a: Manager, repo: &str, branch: &str) -> Result<()> {
    let secret = Zeroizing::new(format!(
        "{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    ));
    let store = &a.inner.store;
    let host = seed_workspace(store).await;
    store
        .save_settings(&Settings {
            sidebar_width: 350,
            split_stacked: true,
            ..Default::default()
        })
        .await?;
    let preview = a.request(unlock(repo, &secret)).await?;
    let state = a.request(enable(preview.ticket, false)).await?;
    ensure!(state.automatic && !state.remembered);
    eprintln!("A uploaded synthetic settings, host, bookmark, script, tunnel and VPN");
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "account::tests::live::two_devices",
            "--ignored",
            "--nocapture",
        ])
        .env("RS_TERMIX_TEST_CHILD_BRANCH", branch)
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    // The throwaway passphrase only crosses a private pipe. No tokens are shared.
    child
        .stdin
        .take()
        .context("Missing pipe")?
        .write_all(secret.as_bytes())
        .await?;
    ensure!(child.wait().await?.success(), "Device B failed");
    tokio::time::timeout(Duration::from_secs(FETCH_SECS * 2 + 20), async {
        loop {
            if store
                .list_bookmarks(&host)
                .await?
                .iter()
                .any(|s| s == FIXTURE)
            {
                break Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await??;
    ensure!(a.request(action("status")).await?.generation == 1);
    ensure!(a.request(action("logout")).await?.login.is_empty());
    eprintln!("A received B’s edit via the unmodified background poll and signed out");
    Ok(())
}

#[tokio::test]
#[ignore = "manual only, requires two live device approvals and an unused personal sync repository"]
async fn two_devices() -> Result<()> {
    let repo = github_sync::repository(&std::env::var("RS_TERMIX_LIVE_TEST_REPO")?)?;
    ensure!(repo.ends_with("/rs-termix-config"));
    if let Ok(branch) = std::env::var("RS_TERMIX_TEST_CHILD_BRANCH") {
        let id = branch.strip_prefix(PREFIX).context("Not a test branch")?;
        ensure!(Uuid::parse_str(id)?.to_string() == id);
        return second(&repo, &branch).await;
    }
    let db = Db::new();
    let branch = format!("{PREFIX}{}", Uuid::new_v4());
    let (a, gh) = connect(&db, &repo, &branch, "A").await?;
    ensure!(
        gh.private_repo(&repo)
            .await?
            .is_some_and(|v| v["default_branch"] == "main")
    );
    let base = head(&gh, &repo, "main").await?;
    let tree = get(&gh, &repo, &format!("git/trees/{base}")).await?;
    ensure!(
        tree["truncated"] == false
            && tree["tree"]
                .as_array()
                .is_some_and(|t| t.len() == 1 && t[0]["path"] == "README.md"),
        "Use a README-only private test repository"
    );
    let created = gh
        .request(Method::POST, &format!("repos/{repo}/git/refs"))
        .json(&json!({"ref":format!("refs/heads/{branch}"),"sha":base}))
        .send()
        .await?;
    ensure!(
        created.status() == StatusCode::CREATED,
        "GitHub rejected the disposable branch"
    );
    eprintln!("Created {branch}");
    let (name, target) = (repo.clone(), branch.clone());
    let result = tokio::spawn(async move { exchange(a, &name, &target).await }).await;
    cleanup(&gh, &repo, &branch, &base).await?;
    result?
}
