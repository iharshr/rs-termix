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
