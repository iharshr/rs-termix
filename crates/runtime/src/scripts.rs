//! Saving and previewing scripts never establish SSH sessions. Only an
//! authenticated terminal ticket can authorize a reviewed, saved revision.
use super::*;
use rs_termix_core::{Host, NewScript};

#[derive(Deserialize)]
struct RequestBody {
    #[serde(rename = "hostId")]
    host_id: String,
    expected: terminal_gateway::QuickHost,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    List {},
    Save {
        id: Option<String>,
        revision: Option<String>,
        name: String,
        command: String,
        #[serde(default)]
        directory: String,
    },
    Remove {
        id: String,
        revision: String,
    },
    Preview {
        id: String,
        revision: String,
        values: Vec<String>,
    },
}

async fn apply(store: &Store, host: &Host, action: Action) -> Result<Value> {
    match action {
        Action::List {} => {}
        Action::Save {
            id,
            revision,
            name,
            command,
            directory,
        } => {
            let previous = match (id.as_deref(), revision.as_deref()) {
                (Some(id), Some(revision)) => Some((id, revision)),
                (None, None) => None,
                _ => bail!("An edit requires the saved script and its revision"),
            };
            store
                .save_script(
                    host,
                    previous,
                    NewScript {
                        name,
                        command,
                        directory,
                    },
                )
                .await?;
        }
        Action::Remove { id, revision } => store.remove_script(host, &id, &revision).await?,
        Action::Preview {
            id,
            revision,
            values,
        } => {
            let preview = store.preview_script(host, &id, &revision, &values).await?;
            return Ok(json!({"preview": preview}));
        }
    }
    Ok(json!({"scripts": store.list_scripts(host).await?}))
}

pub(super) async fn handle(State(app): State<App>, bytes: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<RequestBody>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid script request");
    };
    let host = match app.store.get_host(&request.host_id).await {
        Ok(Some(host)) if request.expected.matches(&host) => host,
        Ok(_) => {
            return error(
                StatusCode::CONFLICT,
                "Host changed. Reopen Scripts for the saved host.",
            );
        }
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read profile"),
    };
    match apply(&app.store, &host, request.action).await {
        Ok(reply) => Json(reply).into_response(),
        // The script store uses static messages for validation and SQLite errors.
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use crate::{
        ssh::testing::{Account, End, Lab, Reply, Server, agreeable, options},
        terminal::{self, Launch, State},
    };
    use rs_termix_core::{NewScript, ScriptRun};

    /// A reviewed script on the built-in engine: its inputs stay literal in the
    /// server's shell, and its exit status ends the session.
    #[tokio::test]
    async fn scripts_run_their_inputs_over_the_engine_and_report_exit_status() {
        let server = Server::start(Account::password("right")).await;
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("work dir")).unwrap();
        let path = home.path().to_owned();
        server.on_exec(move |line| {
            let output = std::process::Command::new("/bin/sh")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir(&path)
                .arg("-c")
                .arg(line)
                .output()
                .unwrap();
            Reply {
                stdout: output.stdout,
                stderr: output.stderr,
                exit: End::Code(output.status.code().unwrap_or(1).try_into().unwrap()),
                stdin: false,
            }
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(agreeable("right"));
        let script = lab
            .store
            .save_script(
                &host,
                None,
                NewScript {
                    name: "Inputs".into(),
                    directory: "work dir".into(),
                    command: "printf '%s\\n' \"$RS_first\" \"$RS_second\"\nexit 7".into(),
                },
            )
            .await
            .unwrap();
        let values = vec![
            "one's $HOME; $(touch pwned)".to_owned(),
            "`touch pwned` \" \\ 雪".to_owned(),
        ];
        let run = ScriptRun {
            id: script.id.clone(),
            revision: script.revision.clone(),
            preview: script.preview(&values).unwrap(),
            values: values.clone(),
        };
        let prepared = lab.store.prepare_script(&host, &run).await.unwrap();
        let (session, mut output) =
            terminal::connect(lab.engine.clone(), host, Launch::Script(prepared));
        let mut screen = Vec::new();
        while let Some(bytes) = output.recv().await {
            screen.extend(bytes);
        }
        assert_eq!(
            String::from_utf8(screen).unwrap(),
            format!(
                "{}\n{}\n\n[rs-termix] Exit status 7\n",
                values[0], values[1]
            )
        );
        assert_eq!(*session.state().borrow(), State::Ended { exit: Some(7) });
        assert!(!home.path().join("pwned").exists());
        assert!(!home.path().join("work dir/pwned").exists());
        assert_eq!(
            server
                .log()
                .iter()
                .filter(|l| l.starts_with("exec "))
                .count(),
            1
        );
        assert!(server.log().iter().any(|l| l.starts_with("pty ")));
    }
}
