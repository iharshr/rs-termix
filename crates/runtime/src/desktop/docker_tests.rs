//! The Docker cases of the one window test, on the shared
//! [`Stage`].
use super::{
    DockerUi,
    ssh_tests::Stage,
    tests::{paint, until},
};
use crate::ssh::{
    SecretKind, SshError,
    testing::{End, Lab, Reply, Server},
};
use slint::{ComponentHandle, platform::Key};

/// The page shows that it is working.
pub(super) async fn busy(stage: &Stage<'_>) {
    let (window, events, ui, client) = (stage.window, stage.events, stage.ui, stage.client);
    // Docker shows that it is working, and a poll does not swallow a cancel.
    client.workspace_action(ui, "open-page", "docker");
    ui.set_docker_busy(true);
    paint(window, "docker-loading");
    ui.set_docker_running(true);
    client.docker_state.borrow_mut().set_job("job");
    paint(window, "docker-running");
    client.action(ui, "docker-stop", "a");
    assert!(ui.get_docker_busy() && ui.get_docker_detail().is_empty());
    client.action(ui, "docker-cancel", "");
    until(events, || !ui.get_docker_busy()).await;
    assert!(!ui.get_docker_detail().is_empty());
    // A new request does not show the old error while it runs.
    client.action(ui, "docker-refresh", "");
    assert!(ui.get_docker_busy());
    assert_eq!(ui.get_docker_detail(), "");
    until(events, || !ui.get_docker_busy()).await;
}

/// The server's key changed.
pub(super) async fn changed_key(stage: &Stage<'_>, server: &Server) {
    let ui = stage.ui;
    stage.act("docker-open", "");
    stage.until(|| !ui.get_docker_busy()).await;
    ui.set_docker_host_index(1);
    let connections = server.accepted();
    stage.act("docker-target", "");
    stage
        .until(|| !ui.get_ssh_changed_server().is_empty())
        .await;
    assert!(ui.get_docker_detail().contains("host key has CHANGED"));
    // The fingerprints come from the failed request, not from another connection.
    assert!(ui.get_ssh_changed_offered().contains(&server.fingerprint()));
    assert!(!ui.get_docker_busy());
    assert_eq!(server.accepted(), connections + 1);
    stage.forget_key().await;
    stage
        .until(|| ui.get_status().contains("Old host key forgotten"))
        .await;
}

/// A new host key is asked for, and cancelled.
pub(super) async fn sign_in(stage: &Stage<'_>) {
    let ui = stage.ui;
    stage.act("docker-refresh", "");
    let prompt = stage.asked("host-key", "prompt-docker").await;
    assert!(ui.get_ssh_prompt_target().starts_with("Docker"));
    assert!(ui.get_docker_busy());
    stage.act("ssh-cancel", &prompt);
    stage.until(|| !ui.get_docker_busy()).await;
    assert_eq!(ui.get_docker_detail(), SshError::Cancelled.message());
}

/// An approved operation whose sign-in is cancelled.
pub(super) async fn cancelled_sign_in(stage: &Stage<'_>, server: &Server, lab: &Lab, id: &str) {
    let ui = stage.ui;
    let forget = || async {
        lab.engine
            .forget_secret(id, SecretKind::Password)
            .await
            .unwrap();
    };
    // An approved Docker operation whose sign-in is cancelled never began.
    stage.act("docker-open", "");
    stage.until(|| !ui.get_docker_busy()).await;
    ui.set_docker_local(true);
    stage.act("docker-backup", &format!("sha256:{}", "b".repeat(64)));
    stage.until(|| !ui.get_docker_busy()).await;
    assert!(ui.get_docker_review().contains("Save sha256:"));
    let commands = server.log().iter().filter(|e| e.contains("save")).count();
    forget().await;
    server.drop_connections();
    stage.act("docker-confirm", "");
    let prompt = stage.asked("password", "prompt-docker-password").await;
    assert!(ui.get_docker_busy());
    stage.press(Key::Escape);
    stage.answered(&prompt).await;
    stage.until(|| !ui.get_docker_busy()).await;
    assert_eq!(
        ui.get_docker_detail(),
        "Connection cancelled. The operation was not started."
    );
    assert!(!ui.get_docker_running());
    stage.paint("docker-cancelled");
    assert_eq!(
        server.log().iter().filter(|e| e.contains("save")).count(),
        commands
    );
    // The next steps expect the password in memory.
    stage.act("docker-refresh", "");
    let prompt = stage.asked("password", "prompt-docker-again").await;
    stage.write("synthetic-1");
    stage.press(Key::Return);
    stage.answered(&prompt).await;
    stage.until(|| !ui.get_docker_busy()).await;

    // A restart that fails at once still lists again, and keeps its reason.
    server.on_exec(|line| {
        if line.contains(":rs-termix-engine") {
            Reply::text(
                ":rs-termix-engine\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n[\"29.1.0\",\"Engine\"]\n",
            )
        } else if line.contains("restart") {
            Reply {
                stderr: b"synthetic failure".to_vec(),
                exit: End::Code(1),
                ..Reply::default()
            }
        } else {
            Reply::text("")
        }
    });
    let before = server.log().len();
    stage.act("docker-restart", &"b".repeat(64));
    stage.until(|| !ui.get_docker_busy()).await;
    let log = server.log().split_off(before);
    let restarted = log.iter().position(|e| e.contains("restart")).unwrap();
    assert!(
        log[restarted..]
            .iter()
            .any(|e| e.contains("'container' 'ls'")),
        "{log:?}"
    );
    assert!(!ui.get_docker_detail().is_empty());
}

/// Runs last, after every other case of the shared window. Start a server of
/// your own: the host of the earlier cases is deleted by now.
pub(super) async fn more(stage: &Stage<'_>, _lab: &Lab) {
    let ui = stage.ui;
    let page = ui.global::<DockerUi>();
    stage.act("docker-open", "");
    stage.until(|| !ui.get_docker_busy()).await;
    // Enter does not confirm a destructive question: Cancel has the focus.
    let op = crate::docker::Op::Kill { id: "a".repeat(64) };
    stage.client.docker_state.borrow_mut().hold(op, ui);
    page.set_review_verb("Kill container".into());
    page.set_review_title("Kill web?".into());
    // The guard against early keys starts once the question is on screen.
    stage.paint("docker-kill");
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    stage.paint("docker-kill");
    stage.press(Key::Return);
    assert!(!ui.get_docker_busy(), "Enter confirmed the question");
    assert_eq!(page.get_review_title(), "");
}
