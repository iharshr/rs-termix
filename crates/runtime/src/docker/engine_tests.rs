//! Docker over the built-in engine, against the in-process server. Its exec
//! handler runs each command line with the local `/bin/sh` and a fake `docker`
//! function, so quoting, pipes and redirections are exercised too.
use super::{
    engine::Invocation,
    failure::{Failure, Kind},
    *,
};
use crate::ssh::{
    PromptKind,
    testing::{Account, End, Lab, Reply as Exec, Server, agreeable, eventually, options, secret},
};
use rs_termix_core::{Host, SshPreferences};

fn container() -> String {
    "a".repeat(64)
}
fn missing() -> String {
    "c".repeat(64)
}
fn image() -> String {
    format!("sha256:{}", "b".repeat(64))
}
/// Larger than the channel pipes.
const ARCHIVE: usize = 3 * 1024 * 1024 + 7;

/// The server account's home directory with its fake `docker`.
struct Remote {
    home: tempfile::TempDir,
}

impl Remote {
    fn install(server: &Server) -> Self {
        let home = tempfile::tempdir().unwrap();
        let fake = r#"docker() {
  printf '%s\n' "$*" >> "$HOME/calls"
  shift 2
  if [ "${3:-}" = "MISSING" ]; then echo 'Error response from daemon: No such container: c' >&2; return 1; fi
  case "$1 $2" in
    "container ls") printf 'CONTAINER\tweb\tdemo:stable\tUp 3 hours\n' ;;
    "image ls") printf 'IMAGE\tdemo:stable\t3MB\n' ;;
    "container logs") echo 'app output'; echo 'app warning' >&2 ;;
    "container start"|"container stop") echo "$3" ;;
    "image save") head -c ARCHIVE /dev/zero ;;
    "image load") cat > "$HOME/loaded"; echo 'Loaded image' ;;
    "run --rm") head -c ARCHIVE /dev/zero ;;
    "volume create") printf '%s' "${4#*=}" > "$HOME/label" ;;
    "volume inspect")
      case "$4" in
        *Labels*) cat "$HOME/label" ;;
        *) echo "$5" ;;
      esac ;;
  esac
}
"#
        .replace("MISSING", &missing())
        .replace("CONTAINER", &container())
        .replace("IMAGE", &image())
        .replace("ARCHIVE", &ARCHIVE.to_string());
        // Sourced, not executed: a freshly written program can be busy.
        std::fs::write(home.path().join("fake.sh"), fake).unwrap();
        let path = home.path().to_owned();
        server.on_exec(move |line| {
            // The script runs before the channel input arrives, so a load from
            // this device only records its input.
            if line.ends_with("'image' 'load'") || line.contains("'-i' 'alpine:3.22'") {
                return Exec {
                    stdin: true,
                    ..Exec::default()
                };
            }
            let output = std::process::Command::new("/bin/sh")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &path)
                .current_dir(&path)
                .arg("-c")
                .arg(format!(". \"$HOME/fake.sh\"\n{line}"))
                .output()
                .unwrap();
            Exec {
                stdout: output.stdout,
                stderr: output.stderr,
                exit: End::Code(output.status.code().unwrap_or(1).try_into().unwrap()),
                stdin: false,
            }
        });
        Self { home }
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.home.path().join("calls")).unwrap_or_default()
    }
}

struct Setup {
    server: Server,
    remote: Remote,
    lab: Lab,
    manager: Manager,
    host: Host,
}

async fn setup() -> Setup {
    let server = Server::start(Account::password("right")).await;
    let remote = Remote::install(&server);
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
    Setup {
        server,
        remote,
        lab,
        manager,
        host,
    }
}

impl Setup {
    async fn apply(&self, op: Op, ticket: Option<String>) -> Result<super::Reply> {
        let request = Request {
            host: Some(Endpoint::from(&self.host)),
            op,
            ticket,
        };
        self.manager.apply(&self.lab.store, request).await
    }

    /// Review, confirm and wait for the job's final message.
    async fn modify(&self, op: Op) -> String {
        let ticket = self.apply(op.clone(), None).await.unwrap().ticket;
        let job = self.apply(op, ticket).await.unwrap().job.unwrap();
        self.wait(&job).await
    }

    async fn wait(&self, job: &str) -> String {
        self.ended(job).await.detail
    }

    async fn ended(&self, job: &str) -> super::Reply {
        for _ in 0..1000 {
            let status = self
                .apply(Op::Status { job: job.into() }, None)
                .await
                .unwrap();
            if !status.running {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job did not end");
    }

    async fn target(&self) -> Target {
        let host = Some(Endpoint::from(&self.host));
        self.manager.target(&self.lab.store, host).await.unwrap()
    }
}

async fn body(response: Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024);
    serde_json::from_slice(&bytes.await.unwrap()).unwrap()
}

#[tokio::test]
async fn docker_lists_and_reads_logs_over_one_connection_with_prompts() {
    let server = Server::start(Account::password("right")).await;
    let remote = Remote::install(&server);
    let lab = Lab::new(options()).await;
    // Not trusted yet and no stored password: both are asked once.
    let host = lab.store.add_host(server.draft()).await.unwrap();
    let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
    let mut play = agreeable("right");
    let user = lab.answer(move |prompt| {
        assert_eq!(prompt.purpose, Purpose::Docker);
        play(prompt)
    });
    let setup = Setup {
        server,
        remote,
        lab,
        manager,
        host,
    };
    for _ in 0..2 {
        let reply = setup.apply(Op::List, None).await.unwrap();
        assert_eq!(reply.rows.len(), 2);
        assert_eq!(reply.rows[0].id, container());
        assert_eq!(reply.rows[1].kind, "image");
    }
    let logs = setup
        .apply(Op::Logs { id: container() }, None)
        .await
        .unwrap();
    assert_eq!(logs.detail, "app output\n\napp warning\n");
    assert_eq!(user.asked(), 2);
    assert_eq!(setup.server.count("password ok"), 1);
    // The unknown key costs one extra handshake, once.
    assert_eq!(setup.server.accepted(), 2);
    let calls = setup.remote.calls();
    assert!(calls.contains(&format!(
        "--context default container logs --tail 100 {}\n",
        container()
    )));
    let log = setup.server.log();
    let commands: Vec<_> = log.iter().filter(|l| l.starts_with("exec ")).collect();
    assert_eq!(commands.len(), 5);
    assert!(
        commands
            .iter()
            .all(|l| l.starts_with("exec unset DOCKER_HOST DOCKER_CONTEXT "))
    );
}

#[tokio::test]
async fn docker_start_and_stop_run_as_reviewed_jobs() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let started = setup.modify(Op::Start { id: container() }).await;
    assert!(started.starts_with("Completed. Docker start finished"));
    let stopped = setup.modify(Op::Stop { id: container() }).await;
    assert!(stopped.starts_with("Completed. Docker stop finished"));
    let failed = setup.modify(Op::Stop { id: missing() }).await;
    assert!(
        failed.starts_with("Failed. Docker stop failed. No such container"),
        "{failed}"
    );
    assert!(failed.ends_with(UNKNOWN));
    let calls = setup.remote.calls();
    for verb in ["start", "stop"] {
        assert!(calls.contains(&format!(
            "--context default container {verb} {}\n",
            container()
        )));
    }
    assert_eq!(setup.server.accepted(), 1);
}

#[tokio::test]
async fn docker_command_failures_keep_their_type_on_an_exec_channel() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let target = setup.target().await;
    let kind = |error: anyhow::Error| {
        let failure = error.downcast_ref::<Failure>().unwrap();
        (failure.kind, failure.to_string())
    };
    // The fake docker itself.
    let error = target
        .read(&["container", "logs", &missing()], true)
        .await
        .unwrap_err();
    assert_eq!(kind(error).0, Kind::NoContainer);

    for (code, stderr, expected) in [
        (127, "sh: 1: docker: not found\n", Kind::NotInstalled),
        (
            1,
            "Cannot connect to the Docker daemon at unix:///run/docker.sock.\n",
            Kind::DaemonDown,
        ),
        (1, "Error: No such image: demo\n", Kind::NoImage),
        // From a remote command, 255 is not an SSH failure.
        (255, "Permission denied (publickey).\n", Kind::Other),
    ] {
        setup.server.on_exec(move |_| Exec::fail(code, stderr));
        let error = target.read(&["image", "ls"], false).await.unwrap_err();
        assert_eq!(kind(error).0, expected, "{code} {stderr}");
    }

    setup
        .server
        .on_exec(|_| Exec::fail(1, "boom password=hunter2\n"));
    let mut command = target.docker(&["image", "pull", "demo"]).unwrap();
    let error = target.run(&mut command, "Docker pull failed").await;
    let (found, text) = kind(error.unwrap_err());
    assert_eq!(found, Kind::Other);
    assert!(text.starts_with("Docker pull failed. Docker reported: boom"));
    assert!(text.contains("[redacted]") && !text.contains("hunter2"));

    setup.server.on_exec(|_| Exec {
        exit: End::Signal("TERM"),
        ..Exec::default()
    });
    let error = target.read(&["image", "ls"], false).await.unwrap_err();
    assert_eq!(kind(error).0, Kind::Other);
}

#[tokio::test]
async fn docker_connection_loss_is_an_ssh_failure_not_a_short_result() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let target = setup.target().await;
    setup.server.on_exec(|_| Exec {
        stdout: b"partial".to_vec(),
        exit: End::Hang,
        ..Exec::default()
    });
    let reading = tokio::spawn(async move { target.read(&["image", "ls"], false).await });
    eventually("the command started", || {
        setup.server.log().iter().any(|l| l.starts_with("exec "))
    })
    .await;
    setup.server.drop_connections();
    let error = reading.await.unwrap().unwrap_err();
    let failure = error.downcast_ref::<Failure>().unwrap();
    assert_eq!(failure.kind, Kind::SshConnection);
    assert_eq!(failure.ssh, Some(SshError::Closed));
    assert_eq!(failure.to_string(), SshError::Closed.message());
}

#[tokio::test]
async fn docker_sign_in_and_host_key_failures_carry_their_code() {
    let wrong = setup().await;
    let user = wrong.lab.answer(agreeable("wrong"));
    let error = wrong.apply(Op::List, None).await.err().unwrap();
    let failure = error.downcast_ref::<Failure>().unwrap();
    assert_eq!(failure.kind, Kind::SshAuth);
    assert_eq!(failure.ssh, Some(SshError::AuthFailed));
    assert_eq!(ssh_error(&error), Some(&SshError::AuthFailed));
    let reply = body(refusal(&error)).await;
    assert_eq!(reply["code"], "auth-failed");
    assert_eq!(reply["error"], SshError::AuthFailed.message());
    assert_eq!(user.asked(), 3);
    assert_eq!(wrong.remote.calls(), "");

    // A changed key is refused without a question.
    let changed = setup().await;
    changed.server.rotate_host_key();
    let user = changed.lab.answer(agreeable("right"));
    let error = changed.apply(Op::List, None).await.err().unwrap();
    assert_eq!(
        error.downcast_ref::<Failure>().unwrap().kind,
        Kind::SshHostKey
    );
    let reply = body(refusal(&error)).await;
    assert_eq!(reply["code"], "host-key-changed");
    assert_eq!(
        reply["hostKey"]["offered"]["fingerprint"],
        changed.server.fingerprint()
    );
    assert_eq!(user.asked(), 0);
    assert_eq!(changed.remote.calls(), "");

    // Cancelling the sign-in runs nothing.
    let cancelled = setup().await;
    let _user = cancelled.lab.answer(|prompt| {
        Some(match prompt.kind {
            PromptKind::Password { .. } => crate::ssh::Answer::Cancel,
            _ => secret("right", false),
        })
    });
    let error = cancelled.apply(Op::List, None).await.err().unwrap();
    assert_eq!(body(refusal(&error)).await["code"], "cancelled");
    assert_eq!(cancelled.remote.calls(), "");
}

#[tokio::test]
async fn docker_archives_stream_both_ways_over_exec_channels() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let message = setup
        .modify(Op::Backup {
            id: image(),
            local: true,
            remote: true,
        })
        .await;
    assert!(
        message.starts_with("Completed. Saved Docker archive"),
        "{message}"
    );

    let rows = setup.apply(Op::Backups, None).await.unwrap().rows;
    assert_eq!(rows.len(), 2, "one local and one server copy");
    let file = rows[0].id.clone();
    assert!(rows.iter().all(|row| row.id == file));
    let local = setup.lab.db().with_file_name("docker-backups").join(&file);
    assert_eq!(std::fs::metadata(&local).unwrap().len(), ARCHIVE as u64);

    // Verified and loaded on the server.
    let loaded = setup
        .modify(Op::Restore {
            file: file.clone(),
            remote: true,
        })
        .await;
    assert!(loaded.starts_with("Completed."), "{loaded}");
    let remote = setup.remote.home.path().join("loaded");
    assert_eq!(std::fs::metadata(remote).unwrap().len(), ARCHIVE as u64);

    // Sent from this device as channel input.
    let loaded = setup.modify(Op::Restore {
        file,
        remote: false,
    });
    assert!(loaded.await.starts_with("Completed."));
    let inputs = setup.server.inputs();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].1, std::fs::read(local).unwrap());
    assert_eq!(setup.server.accepted(), 1);
}

#[tokio::test]
async fn docker_volume_archives_use_the_exec_channel() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let saved = setup
        .modify(Op::VolumeBackup {
            name: "data".into(),
            local: true,
            remote: false,
            live: false,
        })
        .await;
    assert!(saved.starts_with("Completed. Saved volume data"), "{saved}");
    let rows = setup.apply(Op::Backups, None).await.unwrap().rows;
    let file = rows
        .into_iter()
        .find(|row| row.kind == "vol_local")
        .unwrap()
        .id;
    let restored = setup
        .modify(Op::VolumeRestore {
            file: file.clone(),
            remote: false,
            name: "copy".into(),
        })
        .await;
    assert!(
        restored.starts_with("Completed. Verified and restored volume copy"),
        "{restored}"
    );
    let inputs = setup.server.inputs();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].1.len(), ARCHIVE);
    assert_eq!(setup.server.accepted(), 1);
}

#[tokio::test]
async fn docker_cancel_closes_the_channel() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    setup.server.on_exec(|_| Exec {
        exit: End::Hang,
        ..Exec::default()
    });
    let op = Op::Pull {
        image: "demo:stable".into(),
    };
    let ticket = setup.apply(op.clone(), None).await.unwrap().ticket;
    let job = setup.apply(op, ticket).await.unwrap().job.unwrap();
    eventually("the pull started", || {
        setup.server.log().iter().any(|l| l.starts_with("exec "))
    })
    .await;
    assert_eq!(setup.server.count("close"), 0);
    setup
        .apply(Op::Cancel { job: job.clone() }, None)
        .await
        .unwrap();
    assert!(setup.wait(&job).await.starts_with("Cancelled."));
    eventually("the channel closed", || setup.server.count("close") == 1).await;
}

#[tokio::test]
async fn docker_arguments_reach_the_server_shell_literally() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    let target = setup.target().await;
    let hostile = "a'; touch pwned; 'b $(touch pwned) `touch pwned` \\ \"";
    target
        .read(&["volume", "inspect", hostile], false)
        .await
        .unwrap();
    assert!(
        setup
            .remote
            .calls()
            .ends_with(&format!("volume inspect {hostile}\n"))
    );
    assert!(!setup.remote.home.path().join("pwned").exists());
}

#[tokio::test]
async fn docker_uses_system_openssh_when_the_host_or_runtime_asks() {
    let setup = setup().await;
    let system = SshPreferences {
        auth: "auto".into(),
        engine: "system".into(),
    };
    let store = &setup.lab.store;
    store
        .set_ssh_preferences(&setup.host.id, &system)
        .await
        .unwrap();
    let target = setup.target().await;
    assert!(target.lease.is_none());
    assert!(matches!(
        target.docker(&["image", "ls"]).unwrap(),
        Invocation::Local(_)
    ));
    // A manager without an engine has only that path.
    let plain = Manager::new(&setup.lab.db(), true);
    let target = plain
        .target(store, Some(Endpoint::from(&setup.host)))
        .await
        .unwrap();
    assert!(target.lease.is_none());
    assert_eq!(setup.server.accepted(), 0);
}

/// A fake `docker` for one Compose service. The first `compose up` leaves the
/// new image behind and never answers. The second restores the old one.
#[tokio::test]
async fn docker_compose_rolls_back_on_a_new_connection_after_a_lost_one() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    // The fixture counts a session until the client closes first, unlike
    // OpenSSH, and a Compose job runs many short commands.
    setup.server.max_sessions(1000);
    let home = setup.remote.home.path().to_owned();
    let file = home.join("compose.yaml");
    std::fs::write(&file, "services: {}\n").unwrap();
    let file = file.to_str().unwrap().to_owned();
    let old = format!("sha256:{}", "d".repeat(64));
    let hash = "e".repeat(64);
    let line = |id: &str, image: &str, previous: &str| {
        format!(
            "{id}\t{image}\trunning\tnone\t0\tproj\tapi\tFalse\t\"demo:stable\"\t{}\t{hash}\tdemo:stable\t{previous}\t{hash}\n",
            serde_json::to_string(&file).unwrap()
        )
    };
    let current = image();
    std::fs::write(home.join("service"), line(&container(), &current, &old)).unwrap();
    let states = [
        line(&"1".repeat(64), &old, &current),
        line(&"2".repeat(64), &current, &old),
    ];
    let fake = r#"docker() {
  shift 2
  case "$1 $2" in
    "container ls") cut -f1 "$HOME/service" ;;
    "container inspect") cat "$HOME/service" ;;
    "image inspect")
      case "$5" in
        rs-termix-recovery:OLDHEX) echo OLD ;;
        *) echo CURRENT ;;
      esac ;;
    "compose -p") echo 'api HASH' ;;
  esac
}
"#
    .replace("OLDHEX", &old[7..])
    .replace("OLD", &old)
    .replace("CURRENT", &current)
    .replace("HASH", &hash);
    std::fs::write(home.join("compose.sh"), fake).unwrap();
    let ups = std::sync::atomic::AtomicUsize::new(0);
    let dir = home.clone();
    setup.server.on_exec(move |command| {
        if command.contains("'up'") {
            let n = ups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(dir.join("service"), &states[n.min(1)]).unwrap();
            return Exec {
                stdin: n > 0,
                exit: if n == 0 { End::Hang } else { End::Code(0) },
                ..Exec::default()
            };
        }
        let output = std::process::Command::new("/bin/sh")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &dir)
            .arg("-c")
            .arg(format!(". \"$HOME/compose.sh\"\n{command}"))
            .output()
            .unwrap();
        Exec {
            stdout: output.stdout,
            stderr: output.stderr,
            exit: End::Code(output.status.code().unwrap_or(1).try_into().unwrap()),
            stdin: false,
        }
    });
    let op = Op::Rollback {
        id: container(),
        file: file.clone(),
    };
    let ticket = setup.apply(op.clone(), None).await.unwrap().ticket;
    let job = setup.apply(op, ticket).await.unwrap().job.unwrap();
    let ups = || {
        let log = setup.server.log();
        log.iter().filter(|l| l.contains("'up'")).count()
    };
    eventually("the replacement started", || ups() == 1).await;
    assert_eq!(setup.server.accepted(), 1);
    setup.server.drop_connections();
    let ended = setup.ended(&job).await;
    assert_eq!(ended.code, Some("closed"));
    let message = ended.detail;
    assert!(
        message.contains(SshError::Closed.message().trim_end_matches('.'))
            && message.contains("Automatically rolled back"),
        "{message}"
    );
    assert_eq!(ups(), 2);
    assert_eq!(setup.server.accepted(), 2);
    let inputs = setup.server.inputs();
    assert_eq!(inputs.len(), 1);
    let overlay = String::from_utf8_lossy(&inputs[0].1);
    assert!(overlay.contains(&format!("rs-termix-recovery:{}", &current[7..])));
}

#[tokio::test]
async fn docker_extra_connections_never_ask_inside_an_operation() {
    let server = Server::start(Account::question("Code", "123456")).await;
    server.max_sessions(1);
    server.on_exec(|_| Exec {
        exit: End::Hang,
        ..Exec::default()
    });
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
    let user = lab.answer(agreeable("123456"));
    let destination = ssh::Target::saved(&Endpoint::from(&host)).unwrap();
    let ask = Interaction::Ask(Purpose::Docker);
    let lease = lab.engine.connect(&destination, ask).await.unwrap();
    let options = crate::ssh::ExecOptions {
        stdin: false,
        stderr: crate::ssh::StderrMode::Discard,
    };
    let _held = lease.exec("wait", options).await.unwrap();
    assert_eq!(user.asked(), 1);
    let request = Request {
        host: Some(Endpoint::from(&host)),
        op: Op::List,
        ticket: None,
    };
    let error = manager.apply(&lab.store, request).await.err().unwrap();
    assert_eq!(body(refusal(&error)).await["code"], "auth-needed");
    assert_eq!(user.asked(), 1);
}

#[tokio::test]
async fn docker_named_steps_keep_the_engine_code() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    setup.server.on_exec(|_| Exec {
        exit: End::Hang,
        ..Exec::default()
    });
    let lose = async {
        eventually("the command started", || {
            setup.server.log().iter().any(|l| l.starts_with("exec "))
        })
        .await;
        setup.server.drop_connections();
    };
    let (reply, ()) = tokio::join!(setup.apply(Op::Volumes, None), lose);
    let error = reply.err().unwrap();
    assert_eq!(
        error.to_string(),
        format!(
            "Docker volume operation failed. {}",
            SshError::Closed.message()
        )
    );
    assert_eq!(body(refusal(&error)).await["code"], "closed");
}

#[tokio::test]
async fn docker_jobs_report_the_code_of_a_lost_connection() {
    let setup = setup().await;
    let _user = setup.lab.answer(agreeable("right"));
    setup.server.on_exec(|_| Exec {
        exit: End::Hang,
        ..Exec::default()
    });
    let op = Op::Stop { id: container() };
    let ticket = setup.apply(op.clone(), None).await.unwrap().ticket;
    let job = setup.apply(op, ticket).await.unwrap().job.unwrap();
    eventually("the command started", || {
        setup.server.log().iter().any(|l| l.starts_with("exec "))
    })
    .await;
    setup.server.drop_connections();
    let ended = setup.ended(&job).await;
    assert_eq!(ended.code, Some("closed"));
    assert!(ended.detail.starts_with("Failed. Docker stop failed."));
    assert_eq!(serde_json::to_value(&ended).unwrap()["code"], "closed");

    // Docker's own failures have none.
    setup
        .server
        .on_exec(|_| Exec::fail(1, "Error: No such container: a\n"));
    let op = Op::Stop { id: container() };
    let ticket = setup.apply(op.clone(), None).await.unwrap().ticket;
    let job = setup.apply(op, ticket).await.unwrap().job.unwrap();
    let ended = setup.ended(&job).await;
    assert!(ended.detail.contains("No such container"));
    let reply = serde_json::to_value(&ended).unwrap();
    assert_eq!(reply.get("code"), None);
}

#[tokio::test]
async fn docker_tickets_are_checked_before_a_sign_in_that_may_outlast_them() {
    // A one-time code: after a lost connection somebody has to answer again.
    let server = Server::start(Account::question("Code", "123456")).await;
    let remote = Remote::install(&server);
    let lab = Lab::new(options()).await;
    let host = lab.trusted(&server).await;
    let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
    let setup = Setup {
        server,
        remote,
        lab,
        manager,
        host,
    };
    let user = setup.lab.answer(agreeable("123456"));
    let op = Op::Start { id: container() };
    let age = |ticket: &str, by: Duration| {
        let mut registry = setup.manager.registry.lock().unwrap();
        registry.pending.get_mut(ticket).unwrap().created -= by;
    };
    let valid = setup.apply(op.clone(), None).await.unwrap().ticket.unwrap();
    let expired = setup.apply(op.clone(), None).await.unwrap().ticket.unwrap();
    let changed = setup.apply(op.clone(), None).await.unwrap().ticket.unwrap();
    assert_eq!(user.asked(), 1);
    drop(user);
    setup.server.drop_connections();
    let prompts = setup.lab.engine.prompts();

    // Refused without a question.
    age(&expired, TTL);
    let error = setup.apply(op.clone(), Some(expired)).await.err().unwrap();
    assert!(error.to_string().contains("Review expired"), "{error}");
    let other = Op::Stop { id: container() };
    let error = setup.apply(other, Some(changed)).await.err().unwrap();
    assert!(error.to_string().contains("changed"), "{error}");
    assert!(prompts.list().is_empty());
    assert_eq!(setup.server.accepted(), 1);

    // Confirmed just in time, answered too late for the ticket.
    let left = Duration::from_secs(1);
    age(&valid, TTL - left);
    let answer = async {
        eventually("the question", || prompts.list().len() == 1).await;
        // Used up already, so a second click starts nothing.
        let again = setup.apply(op.clone(), Some(valid.clone())).await;
        assert!(again.err().unwrap().to_string().contains("already used"));
        tokio::time::sleep(left * 2).await;
        setup.lab.answer(agreeable("123456"))
    };
    let (started, _user) = tokio::join!(setup.apply(op.clone(), Some(valid.clone())), answer);
    let job = started.unwrap().job.unwrap();
    assert!(setup.wait(&job).await.starts_with("Completed."));
    let starts = setup.remote.calls().matches("container start").count();
    assert_eq!(starts, 1);
}
