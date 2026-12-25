//! `POST /api/ssh` and the JSON form of engine errors.
use super::{
    Answer, AnswerError, AuthPreference, Engine, EngineChoice, HostKeyInfo, SecretKind, SshError,
    Target,
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rs_termix_core::Endpoint;
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const BODY: usize = 16 * 1024;
const DISABLED: &str = "SSH is disabled. Restart serve with --enable-terminal or --enable-docker.";

/// What this runtime was started with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Access {
    pub terminals: bool,
    pub docker: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Expected {
    address: String,
    port: u16,
    username: String,
}
#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    Prompts,
    Answer {
        id: String,
        answer: Answer,
    },
    Test {
        host_id: String,
        expected: Expected,
    },
    Status {
        host_id: String,
    },
    Preferences {
        host_id: String,
        auth: AuthPreference,
        ssh_engine: EngineChoice,
    },
    RememberPassword {
        host_id: String,
        password: super::Secret,
    },
    ForgetSecret {
        host_id: String,
        kind: SecretKind,
    },
    ForgetHostKey {
        address: String,
        port: u16,
        fingerprint: String,
    },
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn key(info: &HostKeyInfo) -> Value {
    json!({ "algorithm": info.algorithm, "fingerprint": info.fingerprint })
}
/// Both fingerprints of a changed key, for messages that are not HTTP replies.
/// `source` says where the old key is: in the `store`, where it can be forgotten,
/// or in the `file` of `--known-hosts`, which only the user can edit.
pub(crate) fn host_key(error: &SshError) -> Option<Value> {
    changed_key(error, super::file_trust())
}
fn changed_key(error: &SshError, file: bool) -> Option<Value> {
    let SshError::HostKeyChanged { offered, stored } = error else {
        return None;
    };
    Some(json!({
        "address": offered.address,
        "port": offered.port,
        "offered": key(offered),
        "stored": stored.iter().map(key).collect::<Vec<_>>(),
        "source": if file { "file" } else { "store" },
    }))
}

pub(crate) fn failure(status: StatusCode, error: &SshError) -> Response {
    refused(status, error, super::file_trust())
}
fn refused(status: StatusCode, error: &SshError, file: bool) -> Response {
    let mut body = json!({ "error": error.message(), "code": error.code() });
    if let Some(key) = changed_key(error, file) {
        body["hostKey"] = key;
    }
    (status, Json(body)).into_response()
}

/// The open questions, as both `/api/ssh` and `/api/status` show them.
pub(crate) fn questions(engine: &Engine) -> Value {
    // The number first: a question added in between is only listed twice.
    let generation = *engine.prompts().subscribe().borrow();
    let prompts = engine.prompts().list();
    json!({ "generation": generation, "prompts": prompts })
}
fn prompts(engine: &Engine) -> Response {
    Json(questions(engine)).into_response()
}

async fn status(engine: &Engine, host_id: &str) -> Response {
    match engine.status(host_id).await {
        Ok(status) => Json(status).into_response(),
        Err(error) if error.downcast_ref() == Some(&SshError::HostChanged) => {
            refuse(StatusCode::NOT_FOUND, "Host not found")
        }
        Err(_) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read the SSH settings of this host",
        ),
    }
}

async fn saved(engine: &Engine, host_id: &str, result: anyhow::Result<()>) -> Response {
    let found = matches!(engine.store().get_host(host_id).await, Ok(Some(_)));
    match result {
        _ if !found => refuse(StatusCode::NOT_FOUND, "Host not found"),
        Ok(()) => status(engine, host_id).await,
        Err(_) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save the SSH settings of this host",
        ),
    }
}

/// The caller has authorized the request.
pub(crate) async fn handle(engine: &Engine, access: Access, body: &[u8]) -> Response {
    let ssh = access.terminals || access.docker;
    if !ssh && !engine.prompts().vpn_allowed() {
        return refuse(StatusCode::FORBIDDEN, DISABLED);
    }
    if body.len() > BODY {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "SSH request is too large");
    }
    // The parser's message can quote the body, which can hold a password.
    let Ok(action) = serde_json::from_slice::<Action>(body) else {
        return refuse(StatusCode::BAD_REQUEST, "Invalid SSH request");
    };
    // A VPN needs its questions answered, and nothing else from here.
    if !ssh && !matches!(action, Action::Prompts | Action::Answer { .. }) {
        return refuse(StatusCode::FORBIDDEN, DISABLED);
    }
    match action {
        Action::Prompts => prompts(engine),
        Action::Answer { id, answer } => match engine.prompts().answer(&id, answer) {
            Ok(()) => prompts(engine),
            Err(AnswerError::Unknown) => refuse(
                StatusCode::CONFLICT,
                "This question was already answered or has expired.",
            ),
            Err(AnswerError::WrongKind | AnswerError::Invalid) => refuse(
                StatusCode::BAD_REQUEST,
                "This answer does not fit the question.",
            ),
        },
        Action::Test { host_id, expected } => {
            if !access.terminals {
                return refuse(
                    StatusCode::FORBIDDEN,
                    "Restart serve with --enable-terminal to test connections.",
                );
            }
            let target = Target::saved(&Endpoint {
                id: host_id,
                address: expected.address,
                port: expected.port,
                username: expected.username,
            });
            match target {
                Ok(target) if target.host_id.is_some() => match engine.test(&target).await {
                    Ok(report) => Json(report).into_response(),
                    Err(SshError::HostChanged) => {
                        failure(StatusCode::CONFLICT, &SshError::HostChanged)
                    }
                    Err(error) => refused(StatusCode::BAD_REQUEST, &error, engine.file_trust()),
                },
                Ok(_) => refuse(StatusCode::NOT_FOUND, "Host not found"),
                Err(error) => failure(StatusCode::BAD_REQUEST, &error),
            }
        }
        Action::Status { host_id } => status(engine, &host_id).await,
        Action::Preferences {
            host_id,
            auth,
            ssh_engine,
        } => {
            let result = engine.set_preferences(&host_id, auth, ssh_engine).await;
            saved(engine, &host_id, result).await
        }
        Action::RememberPassword { host_id, password } => {
            let password: Zeroizing<String> = password.0;
            if !super::secrets::rememberable(&password) {
                return refuse(
                    StatusCode::BAD_REQUEST,
                    "Use a password of 1 to 1024 bytes on one line.",
                );
            }
            if !matches!(engine.store().get_host(&host_id).await, Ok(Some(_))) {
                return refuse(StatusCode::NOT_FOUND, "Host not found");
            }
            match engine.remember_password(&host_id, password).await {
                Ok(()) => status(engine, &host_id).await,
                Err(_) => refuse(
                    StatusCode::CONFLICT,
                    "Could not save the password in the system keyring.",
                ),
            }
        }
        Action::ForgetSecret { host_id, kind } => {
            let result = engine.forget_secret(&host_id, kind).await;
            saved(engine, &host_id, result).await
        }
        Action::ForgetHostKey {
            address,
            port,
            fingerprint,
        } => {
            if engine.file_trust() {
                return failure(StatusCode::CONFLICT, &SshError::HostKeyFile);
            }
            // A stale page must not remove a key it never showed.
            let known = engine.known_keys(&address, port).await;
            if !known.is_ok_and(|keys| keys.iter().any(|k| k.fingerprint == fingerprint)) {
                return refuse(
                    StatusCode::CONFLICT,
                    "The stored host key changed. Refresh before forgetting it.",
                );
            }
            match engine.forget_host_key(&address, port).await {
                Ok(removed) => Json(json!({ "removed": removed })).into_response(),
                Err(_) => refuse(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not forget the host key",
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::{
        PromptKind, Purpose, Subject,
        testing::{Lab, options},
    };

    #[tokio::test]
    async fn a_server_with_only_vpn_may_answer_and_nothing_else() {
        let lab = Lab::new(options()).await;
        let access = Access {
            terminals: false,
            docker: false,
        };
        let send = async |body: Value| {
            let body = body.to_string();
            handle(&lab.engine, access, body.as_bytes()).await.status()
        };
        let list = json!({"action": "prompts"});
        assert_eq!(send(list.clone()).await, StatusCode::FORBIDDEN);
        // Only a runtime that may start VPNs opens this.
        let manager = |vpn| {
            crate::network::Manager::new(&lab.db(), false, vpn).with_engine(lab.engine.clone())
        };
        let _off = manager(false);
        assert_eq!(send(list.clone()).await, StatusCode::FORBIDDEN);
        let _on = manager(true);
        assert_eq!(send(list).await, StatusCode::OK);
        let status = json!({"action": "status", "hostId": "1"});
        assert_eq!(send(status).await, StatusCode::FORBIDDEN);

        let subject = Subject {
            host_id: None,
            profile_id: Some("1".into()),
            target: "Office".into(),
        };
        let kind = PromptKind::Password {
            retry: false,
            can_remember: false,
        };
        let broker = lab.engine.prompts().clone();
        let asked = broker.ask_about(subject, Purpose::Vpn, kind, None);
        let answered = async {
            let id = broker.list()[0].id.clone();
            let answer = json!({"type": "secret", "value": "synthetic"});
            let body = json!({"action": "answer", "id": id, "answer": answer});
            assert_eq!(send(body).await, StatusCode::OK);
        };
        // The question is asked first: join polls in this order.
        let (answer, ()) = tokio::join!(asked, answered);
        assert!(matches!(answer, Ok(Answer::Secret { .. })));
    }
}
