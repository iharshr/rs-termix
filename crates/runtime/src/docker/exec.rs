//! A shell in a container: `POST /api/docker/exec` gives
//! a ticket for the terminal socket.
use super::{
    App, Bytes, IntoResponse, Json, Manager, OFF, Response, State, StatusCode, Target,
    engine::{Invocation, local_command},
    error, logline, logs, refusal,
    values::{Checked, ContainerId, ExecUser, Program, Workdir},
};
use crate::terminal::ContainerLaunch;
use anyhow::{Context, Result};
use axum::{Router, extract::DefaultBodyLimit, routing::post};
use portable_pty::CommandBuilder;
use rs_termix_core::{Endpoint, Store};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::time::timeout;

/// `docker::routes` merges this.
pub(super) fn routes() -> Router<App> {
    Router::new().route(
        "/api/docker/exec",
        post(handle).layer(DefaultBodyLimit::max(16 * 1024)),
    )
}

/// Bash where the image has it.
const SHELL: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";

pub(crate) struct ExecRequest {
    pub container: String,
    pub user: Option<String>,
    pub workdir: Option<String>,
    /// One program without arguments instead of a shell.
    pub program: Option<String>,
}

impl Manager {
    /// What `terminal::connect_container` needs. It is used once: a shell is
    /// never reconnected by itself.
    pub(crate) async fn exec(
        &self,
        store: &Store,
        host: Option<Endpoint>,
        req: ExecRequest,
    ) -> Result<ContainerLaunch> {
        let id = ContainerId::parse(&req.container)?;
        // An empty field of the page means the image's own.
        let given = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        let user = given(&req.user).map(|v| ExecUser::parse(&v)).transpose()?;
        let workdir = given(&req.workdir)
            .map(|v| Workdir::parse(&v))
            .transpose()?;
        let program = given(&req.program)
            .map(|v| Program::parse(&v))
            .transpose()?;

        let mut args = vec!["exec", "-it"];
        if let Some(user) = &user {
            args.extend(["--user", text(user)]);
        }
        if let Some(workdir) = &workdir {
            args.extend(["--workdir", text(workdir)]);
        }
        args.push(id.as_str());
        match &program {
            Some(program) => args.push(text(program)),
            None => args.extend(["/bin/sh", "-c", SHELL]),
        }

        let target = logs::open(self, store, host).await?;
        let named = timeout(Duration::from_secs(20), target.container(&id)).await;
        let name = match named.ok().flatten() {
            Some(row) => logline::clean(&row.name).0,
            None => id.as_str()[..12].into(),
        };
        let (host, server) = match &target.host {
            Some(endpoint) => {
                let host = store.get_host(&endpoint.id).await;
                let host = host
                    .context("Cannot read SSH profile")?
                    .context("SSH profile changed. Select the host again.")?;
                let label = host.name.clone();
                (Some(host), label)
            }
            None => (None, "This device".into()),
        };
        let (local, script) = match host {
            Some(_) => (
                None,
                Some(format!("exec {}", target.remote_command(&args)?)),
            ),
            None => (Some(on_device(&target, &args)?), None),
        };
        Ok(ContainerLaunch {
            target: host,
            local,
            script,
            label: format!("{name} · {server}"),
        })
    }
}

fn text(value: &impl Checked) -> &str {
    value.text()
}

/// The local CLI in a terminal, with the environment it has everywhere else.
fn on_device(target: &Target, args: &[&str]) -> Result<CommandBuilder> {
    let engine = target.selected()?;
    let program = engine.path.as_deref().context("Select a Docker engine")?;
    let mut all: Vec<&str> = engine.info.flags.iter().map(String::as_str).collect();
    all.extend_from_slice(args);
    let Invocation::Local(command) = local_command(&target.env, program, &all) else {
        anyhow::bail!("Select a Docker engine");
    };
    let command = command.as_std();
    let mut built = CommandBuilder::new(command.get_program());
    built.env_clear();
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            built.env(key, value);
        }
    }
    built.env("TERM", "xterm-256color");
    built.args(command.get_args());
    Ok(built)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    host: Option<Endpoint>,
    container: String,
    user: Option<String>,
    workdir: Option<String>,
    program: Option<String>,
}

async fn handle(State(app): State<App>, bytes: Bytes) -> Response {
    if !app.docker.enabled {
        return error(StatusCode::FORBIDDEN, OFF);
    }
    let Ok(body) = serde_json::from_slice::<Body>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid Docker request");
    };
    let request = ExecRequest {
        container: body.container,
        user: body.user,
        workdir: body.workdir,
        program: body.program,
    };
    let launch = match app.docker.exec(&app.store, body.host, request).await {
        Ok(launch) => launch,
        Err(failed) => return refusal(&failed),
    };
    let label = launch.label.clone();
    match app.terminal.issue_container(launch).await {
        Some((id, ticket)) => {
            Json(json!({"id": id, "ticket": ticket, "label": label})).into_response()
        }
        None => error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many pending terminal requests",
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::docker::logs::tests::{fake, id};
    use crate::ssh::testing::{Account, Lab, Reply, Server, eventually, options, secret};
    use crate::terminal::{Session, State, connect_container};
    use tokio::sync::mpsc;

    fn request() -> ExecRequest {
        ExecRequest {
            container: id(),
            user: Some("app:1000".into()),
            workdir: Some("/srv/a b".into()),
            program: None,
        }
    }

    async fn read_until(output: &mut mpsc::Receiver<Vec<u8>>, text: &str) -> String {
        let mut seen = String::new();
        let read = async {
            while !seen.contains(text) {
                let bytes = output.recv().await.expect("the output ended");
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        };
        timeout(Duration::from_secs(20), read)
            .await
            .expect("no such output");
        seen
    }

    async fn last_state(session: &Session) -> State {
        let mut state = session.state();
        let ended = state.wait_for(|s| matches!(s, State::Ended { .. } | State::Failed(_)));
        timeout(Duration::from_secs(20), ended)
            .await
            .unwrap()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn a_local_shell_gets_a_terminal_and_its_size() {
        let script = "stty size; echo ready; read -r line; stty size; exit 3";
        let docker = fake("exec", script).await;
        let store = &docker.lab.store;
        let launch = docker.manager.exec(store, None, request()).await.unwrap();
        assert_eq!(launch.label, format!("{} · This device", &id()[..12]));
        let (session, mut output) = connect_container(docker.lab.engine.clone(), launch);
        read_until(&mut output, "ready").await;
        assert!(session.resize(100, 40));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(session.send(b"\n".to_vec()).await);
        read_until(&mut output, "40 100").await;
        assert_eq!(last_state(&session).await, State::Ended { exit: Some(3) });
        let line = format!(
            "--context default exec -it --user app:1000 --workdir /srv/a b {} /bin/sh -c if ",
            id()
        );
        assert!(docker.calls().contains(&line), "{}", docker.calls());
    }

    #[tokio::test]
    async fn an_image_without_a_shell_says_so() {
        let docker = fake("exec", "exit 126").await;
        let store = &docker.lab.store;
        let launch = docker.manager.exec(store, None, request()).await.unwrap();
        let (session, mut output) = connect_container(docker.lab.engine.clone(), launch);
        read_until(&mut output, "has no shell").await;
        assert_eq!(last_state(&session).await, State::Ended { exit: Some(126) });
    }

    #[tokio::test]
    async fn refused_values_reach_no_command() {
        let docker = fake("exec", "exit 0").await;
        let store = &docker.lab.store;
        for (user, workdir, program) in [
            (Some("-u root"), None, None),
            (None, Some("relative"), None),
            (None, None, Some("sh -c id")),
            (None, None, Some("--privileged")),
        ] {
            let mut bad = request();
            bad.user = user.map(Into::into);
            bad.workdir = workdir.map(Into::into);
            bad.program = program.map(Into::into);
            assert!(docker.manager.exec(store, None, bad).await.is_err());
        }
        assert_eq!(docker.calls(), "");
    }

    #[tokio::test]
    async fn a_shell_over_ssh_is_not_reconnected() {
        let server = Server::start(Account::password("right")).await;
        let (_open, pieces) = mpsc::channel(1);
        let shell = Reply::stream(pieces);
        server.on_exec(move |line| {
            if line.contains(":rs-termix-engine") {
                Reply::text(":rs-termix-engine\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n[\"29.1.0\",\"Engine\"]\n")
            } else if line.contains("'exec' '-it'") {
                shell.clone()
            } else {
                Reply::text("")
            }
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(|_| Some(secret("right", false)));
        let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
        let endpoint = Some(Endpoint::from(&host));
        let launch = manager.exec(&lab.store, endpoint, request()).await.unwrap();
        let script = launch.script.clone().unwrap();
        assert!(
            script.starts_with("exec docker '--context' 'default' 'exec' '-it' '--user' "),
            "{script}"
        );
        let (session, _output) = connect_container(lab.engine.clone(), launch);
        let mut state = session.state();
        state.wait_for(|s| *s == State::Open).await.unwrap();
        assert!(session.resize(90, 30));
        eventually("the size arrived", || server.count("resize 90x30") == 1).await;
        assert_eq!(server.count("pty xterm-256color 80x24"), 1);
        let before = server.accepted();
        server.drop_connections();
        assert!(matches!(last_state(&session).await, State::Failed(_)));
        assert_eq!(server.accepted(), before);
    }
}
