//! Inspect, removal and clean up through the manager, with a fake CLI on this
//! device that reads what the engine "has" from files.
use super::{tests::Local, *};

const FAKE: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin
echo "$*" >>"$HOME/calls"
case "$*" in
--version) echo "Docker version 29.1.0, build 0"; exit;;
"context inspect"*) echo "default plain unix:///var/run/docker.sock"; exit;;
*" version "*) echo '["29.1.0","Engine"]'; exit;;
esac
shift 2
show() { cat "$HOME/$1" 2>/dev/null || :; }
hang() { if test -f "$HOME/$1"; then exec sleep 30; fi; }
case "$*" in
"container rename"*) echo 'Conflict. The container name "/taken" is already in use by container' >&2; exit 1;;
"container stop"*) hang slow-stop;;
"volume create"*) hang slow-create; if test -f "$HOME/bad-create"; then exit 1; fi;;
*"config --quiet") if test -f "$HOME/bad-env"; then cat "$HOME/bad-env" >&2; exit 1; fi;;
*label=io.rs-termix.previous*) show rollbacks;;
"container ls --all --quiet"*) ;;
"container ls --all --no-trunc --filter label=com.docker.compose.project"*) show compose;;
*"config --format json") show definition;;
*"config --hash"*) show hashes;;
"compose -p shop down") : >"$HOME/compose"; : >"$HOME/containers"; : >"$HOME/networks";;
"compose "*" up -d --no-build") ;;
"container ls"*) show containers;;
"container inspect"*'{{json .}}'*) show inspect;;
"container inspect"*) show uses;;
"image ls"*) show images;;
"network ls"*) hang slow-network; show networks;;
"volume ls"*) show volume-names;;
"volume inspect"*) show volumes;;
"system df"*) ;;
*" rm "*) ;;
*) exit 9;;
esac
"#;

fn hex(n: u8) -> String {
    format!("{n:064x}")
}

struct Fake(Local);

impl Fake {
    async fn new() -> Self {
        Self(Local::new(FAKE, &[]).await)
    }

    fn has(&self, what: &str, lines: &str) {
        std::fs::write(self.0.home.path().join(what), lines).unwrap();
    }

    /// Review, approve with `confirmed` and wait for the job.
    async fn run(&self, op: Op, confirmed: Op, between: impl FnOnce()) -> Reply {
        let ticket = self.0.apply(op, None).await.unwrap().ticket;
        between();
        let job = self.0.apply(confirmed, ticket).await.unwrap().job.unwrap();
        loop {
            let status = Op::Status { job: job.clone() };
            let reply = self.0.apply(status, None).await.unwrap();
            if !reply.running {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The commands that remove something.
    fn removals(&self) -> Vec<String> {
        let calls = self.0.calls();
        let removal = |line: &&str| line.contains(" rm ");
        calls.lines().filter(removal).map(str::to_owned).collect()
    }
}

fn exited(n: u8, name: &str) -> String {
    format!(
        "[\"{}\",\"{name}\",\"demo:v1\",\"exited\",\"Exited (0)\",\"\",\"2026-12-25 12:28:16 +0000 UTC\",\"\",\"\"]\n",
        hex(n)
    )
}

#[tokio::test]
async fn an_image_of_two_repositories_and_a_recovery_tag_is_removed_by_reference() {
    let fake = Fake::new().await;
    let id = format!("sha256:{}", hex(1));
    let line = |repository: &str, tag: &str| {
        format!("[\"{id}\",\"{repository}\",\"{tag}\",\"2026-12-16 01:13:48 +0000 UTC\",\"1MB\"]\n")
    };
    let images = [
        line("demo", "v1"),
        line("other/app", "v2"),
        line("rs-termix-recovery", &hex(1)),
    ]
    .concat();
    fake.has("images", &images);
    fake.has("rollbacks", &format!("[\"{id}\",\"shop\",\"web\"]\n"));
    let op = Op::Remove {
        kind: RemoveKind::Image,
        ids: vec![id.clone()],
        force: false,
        volumes: false,
        typed: None,
    };
    let review = fake.0.apply(op.clone(), None).await.unwrap();
    let review = review.review.unwrap();
    assert!(
        review
            .warnings
            .contains(&"Includes the rollback copy of shop / web.".into()),
        "{:?}",
        review.warnings
    );

    let done = fake.run(op.clone(), op.clone(), || {}).await;
    assert!(done.results[0].ok, "{}", done.detail);
    // The fake removed nothing, and the reply is from the command's success.
    let all = format!("demo:v1 other/app:v2 rs-termix-recovery:{}", hex(1));
    assert_eq!(
        fake.removals(),
        [format!("--context default image rm {all}")]
    );

    let more = format!("{images}{}", line("late", "v3"));
    let done = fake.run(op.clone(), op, || fake.has("images", &more)).await;
    assert_eq!(
        done.results[0].error.as_deref(),
        Some("This image got another tag since. Review it again.")
    );
    assert_eq!(fake.removals().len(), 1);
}

#[tokio::test]
async fn a_volume_recreated_under_the_same_name_is_kept() {
    let fake = Fake::new().await;
    let created = |time: &str| format!("[\"data\",\"2026-12-2{time}T10:00:00Z\",\"\"]\n");
    fake.has("volume-names", "[\"data\",\"local\"]\n");
    fake.has("volumes", &created("0"));
    let op = |typed: Option<&str>| Op::Remove {
        kind: RemoveKind::Volume,
        ids: vec!["data".into()],
        force: false,
        volumes: false,
        typed: typed.map(str::to_owned),
    };
    // Without the typed name the review stays open.
    let ticket = fake.0.apply(op(None), None).await.unwrap().ticket;
    for typed in [None, Some("dat")] {
        let refused = fake.0.apply(op(typed), ticket.clone()).await;
        let refused = refused.err().unwrap().to_string();
        assert_eq!(refused, "Type the name of the volume to delete it.");
    }
    assert!(fake.0.apply(op(Some("data")), ticket).await.is_ok());

    let fake = Fake::new().await;
    fake.has("volume-names", "[\"data\",\"local\"]\n");
    fake.has("volumes", &created("0"));
    let recreate = || fake.has("volumes", &created("5"));
    let done = fake.run(op(None), op(Some("data")), recreate).await;
    assert_eq!(
        done.results[0].error.as_deref(),
        Some("This volume was recreated since. Review it again.")
    );
    assert!(fake.removals().is_empty(), "{}", fake.0.calls());
}

#[tokio::test]
async fn a_clean_up_removes_only_what_was_reviewed() {
    let fake = Fake::new().await;
    fake.has("containers", &exited(1, "old"));
    fake.has("uses", &format!("[\"{}\",\"sha256:{}\"]\n", hex(1), hex(9)));
    let op = Op::Prune {
        groups: vec![GroupKind::StoppedContainers],
        confirm: false,
    };
    let both = [exited(1, "old"), exited(2, "bystander")].concat();
    let done = fake
        .run(op.clone(), op, || fake.has("containers", &both))
        .await;
    assert_eq!(done.results.len(), 1, "{}", done.detail);
    assert_eq!(
        fake.removals(),
        [format!("--context default container rm {}", hex(1))]
    );
    assert!(!fake.0.calls().contains("system prune"));
}

#[tokio::test]
async fn inspect_masks_environment_values_until_asked() {
    let fake = Fake::new().await;
    let id = hex(3);
    fake.has(
        "inspect",
        &format!(
            r#"{{"Id":"{id}","Name":"/web","State":{{"Status":"running"}},"Config":{{"Image":"demo","Env":["DB_PASSWORD=synthetic-hunter2"]}}}}"#
        ),
    );
    for reveal in [false, true] {
        let op = Op::Inspect {
            id: id.clone(),
            reveal,
        };
        let found = fake.0.apply(op, None).await.unwrap().inspect.unwrap();
        assert_eq!(found.summary.environment, ["DB_PASSWORD"]);
        assert_eq!(found.raw.contains("synthetic-hunter2"), reveal);
    }
}

/// A project `shop` with one container and a Compose file that is really there.
fn shop(fake: &Fake) -> String {
    let file = fake.0.home.path().join("compose.yaml");
    std::fs::write(&file, "services: {}\n").unwrap();
    let file = file.to_str().unwrap().to_owned();
    let folder = fake.0.home.path().to_str().unwrap();
    fake.has("compose", &member(1, folder, &file));
    fake.has("containers", &joined(1, "shop-web-1"));
    fake.has(
        "definition",
        r#"{"name":"shop","services":{"web":{"image":"demo:v1","privileged":true}}}"#,
    );
    fake.has("hashes", &format!("web {}\n", hex(5)));
    file
}

fn member(n: u8, folder: &str, file: &str) -> String {
    format!(
        "[\"{}\",\"demo:v1\",\"running\",\"shop\",\"web\",\"{folder}\",\"{file}\",\"False\",\"1\",\"\"]\n",
        hex(n)
    )
}

fn joined(n: u8, name: &str) -> String {
    format!(
        "[\"{}\",\"{name}\",\"demo:v1\",\"running\",\"Up\",\"\",\"2026-12-25 12:28:16 +0000 UTC\",\"shop\",\"web\"]\n",
        hex(n)
    )
}

fn stack(verb: StackVerb) -> Op {
    Op::Stack {
        verb,
        project: "shop".into(),
        volumes: false,
    }
}

#[tokio::test]
async fn down_refuses_when_a_container_joined_the_project() {
    let fake = Fake::new().await;
    shop(&fake);
    let both = [joined(1, "shop-web-1"), joined(2, "stranger")].concat();
    let done = fake
        .run(stack(StackVerb::Down), stack(StackVerb::Down), || {
            fake.has("containers", &both)
        })
        .await;
    assert_eq!(done.detail, project::CHANGED);
    assert!(!fake.0.calls().contains("shop down"), "{}", fake.0.calls());
}

#[tokio::test]
async fn up_refuses_after_a_changed_env_file() {
    let fake = Fake::new().await;
    shop(&fake);
    let review = fake.0.apply(stack(StackVerb::Up), None).await.unwrap();
    let warnings = review.review.unwrap().warnings;
    assert!(
        warnings[0].starts_with("web: Runs privileged"),
        "{warnings:?}"
    );

    // Compose hashes a service from the values that `.env` gave it.
    let changed = || fake.has("hashes", &format!("web {}\n", hex(6)));
    let done = fake
        .run(stack(StackVerb::Up), stack(StackVerb::Up), changed)
        .await;
    assert_eq!(done.detail, project::CHANGED);
    assert!(!fake.0.calls().contains(" up "), "{}", fake.0.calls());
}

#[tokio::test]
async fn a_project_survives_down_and_comes_up_again() {
    let fake = Fake::new().await;
    let file = shop(&fake);
    let done = fake
        .run(stack(StackVerb::Down), stack(StackVerb::Down), || {})
        .await;
    assert!(done.detail.starts_with("Completed."), "{}", done.detail);

    let listed = fake.0.apply(Op::Compose, None).await.unwrap().stacks;
    let [project] = listed.as_slice() else {
        panic!("one project: {listed:?}");
    };
    assert_eq!((project.total, project.saved, project.up), (0, true, true));
    assert_eq!(project.files[0].as_str(), file);

    let done = fake
        .run(stack(StackVerb::Up), stack(StackVerb::Up), || {})
        .await;
    assert!(done.detail.starts_with("Completed."), "{}", done.detail);
    let up = format!("-f {file} up -d --no-build");
    assert!(fake.0.calls().contains(&up), "{}", fake.0.calls());

    let forget = Op::Stackforget {
        project: "shop".into(),
    };
    assert!(fake.0.apply(forget, None).await.unwrap().stacks.is_empty());
}

/// Wait until the fake CLI got a command that holds `text`, `times` times.
async fn called(fake: &Fake, text: &str, times: usize) {
    for _ in 0..500 {
        if fake.0.calls().matches(text).count() >= times {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not called: {text}\n{}", fake.0.calls());
}

async fn finished(fake: &Fake, job: String) -> Reply {
    for _ in 0..500 {
        let status = Op::Status { job: job.clone() };
        let reply = fake.0.apply(status, None).await.unwrap();
        if !reply.running {
            return reply;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the job did not end");
}

#[tokio::test]
async fn a_down_is_cancelled_while_the_engine_does_not_answer() {
    let fake = Fake::new().await;
    shop(&fake);
    let op = stack(StackVerb::Down);
    let ticket = fake.0.apply(op.clone(), None).await.unwrap().ticket;
    fake.has("slow-network", "");
    let job = fake.0.apply(op, ticket).await.unwrap().job.unwrap();
    called(&fake, "network ls", 2).await;
    let cancel = Op::Cancel { job: job.clone() };
    fake.0.apply(cancel, None).await.unwrap();
    let done = finished(&fake, job).await;
    assert_eq!(done.detail, "Cancelled before anything changed.");
    assert!(!fake.0.calls().contains("shop down"), "{}", fake.0.calls());
}

#[tokio::test]
async fn a_pull_of_a_broken_env_file_quotes_none_of_it() {
    let fake = Fake::new().await;
    shop(&fake);
    fake.has("bad-env", "line 2: near \"SMTP_LOGIN=mailer-synthetic\"\n");
    let refused = fake.0.apply(stack(StackVerb::Pull), None).await;
    let refused = refused.err().unwrap().to_string();
    assert!(!refused.contains("mailer-synthetic"), "{refused}");
    assert!(!fake.0.calls().contains(" pull"), "{}", fake.0.calls());
}

#[tokio::test]
async fn no_image_is_unused_while_a_container_cannot_be_read() {
    let fake = Fake::new().await;
    let id = format!("sha256:{}", hex(1));
    fake.has(
        "images",
        &format!("[\"{id}\",\"demo\",\"v1\",\"2026-12-16 01:13:48 +0000 UTC\",\"1MB\"]\n"),
    );
    fake.has("containers", "unreadable\n");
    let prune = Op::Prune {
        groups: vec![GroupKind::UnusedImages],
        confirm: false,
    };
    assert!(fake.0.apply(prune, None).await.is_err());
    let remove = Op::Remove {
        kind: RemoveKind::Image,
        ids: vec![id],
        force: false,
        volumes: false,
        typed: None,
    };
    let done = fake.run(remove.clone(), remove, || {}).await;
    assert_eq!(
        done.results[0].error.as_deref(),
        Some("Cannot tell which images are in use. Refresh and try again.")
    );
    assert!(fake.removals().is_empty(), "{}", fake.0.calls());
}

#[tokio::test]
async fn a_failed_one_click_action_keeps_its_code() {
    let fake = Fake::new().await;
    let op = Op::Rename {
        id: hex(1),
        name: "taken".into(),
    };
    let failed = fake.0.apply(op, None).await.err().unwrap();
    let response = refusal(&failed);
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024);
    let body: serde_json::Value = serde_json::from_slice(&body.await.unwrap()).unwrap();
    assert_eq!(body["code"], "conflict", "{body}");
}

#[tokio::test]
async fn the_review_digest_ignores_what_the_engines_request_adds() {
    let fake = Fake::new().await;
    fake.has("containers", &exited(1, "old"));
    let op = Op::Prune {
        groups: vec![GroupKind::StoppedContainers],
        confirm: false,
    };
    let digest = async || {
        let reply = fake.0.apply(op.clone(), None).await.unwrap();
        reply.review.unwrap().digest
    };
    let before = digest().await;
    let engines = fake.0.apply(Op::Engines, None).await.unwrap();
    assert!(engines.engine.unwrap().compose.is_some());
    assert_eq!(digest().await, before);
}

#[tokio::test]
async fn a_restore_cancelled_during_the_create_offers_the_volume() {
    use sha2::{Digest, Sha256};
    let fake = Fake::new().await;
    let dir = fake.0.manager.dir.clone();
    std::fs::create_dir_all(&dir).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"synthetic"));
    let prefix = backup::volume_prefix("data");
    let file = format!("{prefix}.{digest}.{}.tar", "0".repeat(32));
    std::fs::write(dir.join(&file), b"synthetic").unwrap();
    fake.has("slow-create", "");
    let op = Op::VolumeRestore {
        file,
        remote: false,
        name: "restored".into(),
    };
    let ticket = fake.0.apply(op.clone(), None).await.unwrap().ticket;
    let job = fake.0.apply(op, ticket).await.unwrap().job.unwrap();
    called(&fake, "volume create", 1).await;
    let cancel = Op::Cancel { job: job.clone() };
    fake.0.apply(cancel, None).await.unwrap();
    finished(&fake, job).await;
    let jobs = fake.0.apply(Op::Jobs, None).await.unwrap().jobs;
    assert_eq!(jobs[0].partial.as_deref(), Some("restored"));
}

#[tokio::test]
async fn a_refused_volume_create_leaves_no_partial_volume() {
    use sha2::{Digest, Sha256};
    let fake = Fake::new().await;
    let dir = fake.0.manager.dir.clone();
    std::fs::create_dir_all(&dir).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"synthetic"));
    let prefix = backup::volume_prefix("data");
    let file = format!("{prefix}.{digest}.{}.tar", "0".repeat(32));
    std::fs::write(dir.join(&file), b"synthetic").unwrap();
    fake.has("bad-create", "");
    let op = Op::VolumeRestore {
        file,
        remote: false,
        name: "restored".into(),
    };
    let ticket = fake.0.apply(op.clone(), None).await.unwrap().ticket;
    let job = fake.0.apply(op, ticket).await.unwrap().job.unwrap();
    let done = finished(&fake, job).await;
    assert!(
        done.detail.contains("volume operation failed"),
        "{}",
        done.detail
    );
    called(&fake, "volume create", 1).await;
    let jobs = fake.0.apply(Op::Jobs, None).await.unwrap().jobs;
    assert_eq!(jobs[0].partial, None);
}

#[tokio::test]
async fn a_cancelled_bulk_action_is_not_completed() {
    let fake = Fake::new().await;
    fake.has("slow-stop", "");
    let mut local = fake.0;
    local.manager.direct = Duration::from_millis(1);
    let fake = Fake(local);
    let op = Op::Bulk {
        verb: BulkVerb::Stop,
        ids: vec![hex(1), hex(2)],
    };
    let job = fake.0.apply(op, None).await.unwrap().job.unwrap();
    called(&fake, "container stop", 1).await;
    let cancel = Op::Cancel { job: job.clone() };
    fake.0.apply(cancel, None).await.unwrap();
    let done = finished(&fake, job).await;
    assert!(done.detail.starts_with("Stopped. "), "{}", done.detail);
    assert_eq!(done.results.len(), 2);
}

#[tokio::test]
async fn the_old_listing_names_the_engine_in_use() {
    let fake = Fake::new().await;
    let reply = fake.0.apply(Op::Engines, None).await.unwrap();
    let label = reply.engine.unwrap().label;
    let listed = fake.0.apply(Op::List, None).await.unwrap().detail;
    assert!(listed.starts_with(&format!("{label} · ")), "{listed}");
    assert!(!listed.starts_with("Default Docker engine"), "{listed}");
}
