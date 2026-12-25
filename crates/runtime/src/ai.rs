use super::*;
pub(crate) mod runners;

const DEEPSEEK: &str = "https://api.deepseek.com";
const FLASH: &str = "deepseek-flash";
const DEEPSEEK_KEY: &str = "RS_TERMIX_DEEPSEEK_API_KEY";

pub(super) fn deepseek(key: String, model: String) -> std::result::Result<Ai, &'static str> {
    let key = if key.trim().is_empty() {
        std::env::var(DEEPSEEK_KEY).unwrap_or_default()
    } else {
        key
    };
    if key.trim().is_empty() {
        return Err("Enter a DeepSeek API key or set RS_TERMIX_DEEPSEEK_API_KEY");
    }
    let model = if model.trim().is_empty() {
        FLASH
    } else {
        model.trim()
    };
    make_ai(key, DEEPSEEK.to_owned(), model.to_owned())
        .map_err(|_| "Check the DeepSeek key and model")
}

pub(super) struct Manager {
    db: PathBuf,
    api: Option<Ai>,
    deepseek: Option<Ai>,
    runners: bool,
    slot: tokio::sync::Semaphore,
}

#[derive(serde::Serialize)]
pub(super) struct Provider {
    id: &'static str,
    name: &'static str,
    pub enabled: bool,
    detail: String,
}

impl Manager {
    pub(super) fn disabled(db: &std::path::Path) -> Self {
        Self {
            db: db.to_path_buf(),
            api: None,
            deepseek: None,
            runners: false,
            slot: tokio::sync::Semaphore::new(1),
        }
    }

    pub(super) fn new(db: &std::path::Path, runners: bool) -> Result<Self> {
        let deepseek = std::env::var(DEEPSEEK_KEY)
            .ok()
            .filter(|k| !k.trim().is_empty())
            .map(|key| {
                deepseek(
                    key,
                    std::env::var("RS_TERMIX_DEEPSEEK_MODEL").unwrap_or_default(),
                )
            })
            .transpose()
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            api: ai_config()?,
            deepseek,
            runners,
            ..Self::disabled(db)
        })
    }

    pub(super) fn providers(&self) -> [Provider; 4] {
        let runner = |id, name, login| {
            let found = self.runners.then(|| runners::lookup(id));
            let enabled = matches!(found, Some(runners::Found::Usable(_)));
            let detail = if !self.runners {
                "Start the runtime with serve --enable-ai-runners to allow its local CLI login."
                    .into()
            } else if found == Some(runners::Found::Exposed) {
                "The CLI was found but is not used, because other users can write to it or to a folder that holds it.".into()
            } else if !enabled {
                format!("Install the native CLI on the runtime machine and run {login}.")
            } else {
                format!(
                    "Uses the runtime machine’s local CLI account and its usage limits. Sign in with {login}."
                )
            };
            Provider {
                id,
                name,
                enabled,
                detail,
            }
        };
        [
            Provider {
                id: "deepseek",
                name: "DeepSeek",
                enabled: self.deepseek.is_some(),
                detail: self
                    .deepseek
                    .as_ref()
                    .map(|a| format!("api.deepseek.com · {} · API billing", a.model))
                    .unwrap_or_else(|| {
                        "Set RS_TERMIX_DEEPSEEK_API_KEY on the runtime and restart.".into()
                    }),
            },
            Provider {
                id: "api",
                name: "Compatible API",
                enabled: self.api.is_some(),
                detail: self
                    .api
                    .as_ref()
                    .map(|a| {
                        let origin = reqwest::Url::parse(&a.base)
                            .map(|u| u.origin().ascii_serialization())
                            .unwrap_or_default();
                        format!("{origin} · {} · API billing", a.model)
                    })
                    .unwrap_or_else(|| {
                        "Set RS_TERMIX_AI_API_KEY and the provider settings on the runtime.".into()
                    }),
            },
            runner("codex", "Codex", "codex login"),
            runner("claude", "Claude Code", "claude auth login"),
        ]
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Destination {
    #[default]
    Api,
    Deepseek,
    Codex,
    Claude,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    message: String,
    #[serde(default)]
    provider: Destination,
}

pub(super) async fn chat(State(app): State<App>, bytes: Bytes) -> Response {
    let Ok(input) = serde_json::from_slice::<Chat>(&bytes) else {
        return error(
            StatusCode::BAD_REQUEST,
            "Expected a message and a supported provider",
        );
    };
    if input.message.trim().is_empty()
        || input.message.len() > 16_000
        || input.message.contains('\0')
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Message must contain 1–16000 bytes of text",
        );
    }
    // Never queue a second charge behind a long-running request. Dropping the HTTP
    // future also drops the pending request or child and frees this slot.
    let Ok(_permit) = app.ai.slot.try_acquire() else {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "Another assistant request is running",
        );
    };
    let result = match input.provider {
        Destination::Codex | Destination::Claude => {
            if !app.ai.runners {
                return error(
                    StatusCode::FORBIDDEN,
                    "Local AI clients require serve --enable-ai-runners",
                );
            }
            let provider = if matches!(input.provider, Destination::Codex) {
                "codex"
            } else {
                "claude"
            };
            runners::ask(provider, &input.message).await
        }
        Destination::Api | Destination::Deepseek => {
            let config = if matches!(input.provider, Destination::Api) {
                &app.ai.api
            } else {
                &app.ai.deepseek
            };
            let Some(ai) = config.as_ref() else {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Configure the selected API provider on the runtime and restart",
                );
            };
            ask(ai, &input.message).await
        }
    };
    match result {
        Ok(reply) => Json(json!({"reply":reply})).into_response(),
        Err(message) => error(StatusCode::BAD_GATEWAY, message),
    }
}

pub(super) async fn context(State(app): State<App>) -> Response {
    match mcp_server::summary_text(&app.store).await {
        Ok(text) => Json(json!({"text":text})).into_response(),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not preview workspace counts",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    client: String,
    summary_only: bool,
}

pub(super) async fn config(State(app): State<App>, Query(query): Query<Config>) -> Response {
    if !matches!(query.client.as_str(), "claude" | "codex") {
        return error(StatusCode::BAD_REQUEST, "Choose Claude Code or Codex");
    }
    let result = std::env::current_exe()
        .map_err(anyhow::Error::from)
        .and_then(|exe| {
            mcp_server::client_config(&exe, &app.ai.db, &query.client, query.summary_only)
        });
    match result {
        Ok(config) => Json(json!({"config":config})).into_response(),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not prepare the local MCP configuration",
        ),
    }
}

pub fn request(ai: &Ai, message: &str) -> reqwest::RequestBuilder {
    ai.client.post(format!("{}/chat/completions",ai.base)).bearer_auth(&ai.key).json(&json!({"model":ai.model,"messages":[{"role":"user","content":message}],"max_tokens":2048}))
}
pub fn reply(
    status: reqwest::StatusCode,
    bytes: &[u8],
) -> std::result::Result<String, &'static str> {
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => "The provider refused access. Check your API key and model permissions",
            402 => "The provider reported insufficient API credit",
            429 => "Provider usage limit reached. Try again later",
            500..=599 => "The provider is temporarily unavailable",
            _ => "The provider rejected the request. Check your endpoint and model",
        });
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid AI provider response")?;
    value["choices"][0]["message"]["content"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .map(str::to_owned)
        .ok_or("AI provider returned no reply")
}
pub(super) async fn ask(ai: &Ai, message: &str) -> std::result::Result<String, &'static str> {
    if message.trim().is_empty() || message.len() > 16_000 || message.contains('\0') {
        return Err("Message must contain 1–16000 bytes");
    }
    let mut response = request(ai, message)
        .send()
        .await
        .map_err(|_| "AI provider request failed")?;
    if !response.status().is_success() {
        return reply(response.status(), &[]);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "AI provider response failed")?
    {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err("AI provider response too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    reply(response.status(), &bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dedicated_key_can_only_target_deepseek() {
        let api = deepseek("synthetic-credential".into(), String::new()).unwrap();
        let req = request(&api, "reviewed text").build().unwrap();
        assert_eq!(
            req.url().as_str(),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(api.model, FLASH);
        let mut manager = Manager::disabled(std::path::Path::new("test.sqlite"));
        manager.deepseek = Some(api);
        let providers = serde_json::to_value(manager.providers()).unwrap();
        assert_eq!(providers[0]["enabled"], true);
        assert_eq!(providers[1]["enabled"], false);
        assert!(!providers.to_string().contains("synthetic-credential"));
    }
    #[test]
    fn never_send_keys_to_untrusted_urls_or_follow_embedded_credentials() {
        for url in [
            "http://example.test",
            "https://user:pass@example.test",
            "https://example.test?key=secret",
            "https://example.test#ignored",
        ] {
            assert!(make_ai("fake".into(), url.into(), FLASH.into()).is_err());
        }
    }
    #[test]
    fn only_explicit_message_sent_and_credentials_redacted() {
        let ai = Ai {
            client: reqwest::Client::new(),
            key: "secret-api-key".into(),
            base: "https://api.deepseek.com".into(),
            model: "deepseek-flash".into(),
        };
        let request = request(&ai, "Explicit user text").build().unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://api.deepseek.com/chat/completions"
        );
        assert!(
            request
                .headers()
                .get("authorization")
                .unwrap()
                .is_sensitive()
        );
        let payload: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            payload,
            json!({"model":"deepseek-flash","messages":[{"role":"user","content":"Explicit user text"}],"max_tokens":2048})
        );
        assert!(!format!("{request:?}").contains("secret-api-key"));
    }
    #[test]
    fn provider_success_and_sanitized_failures() {
        assert_eq!(
            reply(
                reqwest::StatusCode::OK,
                br#"{"choices":[{"message":{"content":"Hello"}}]}"#
            )
            .unwrap(),
            "Hello"
        );
        for (status, body) in [
            (
                reqwest::StatusCode::UNAUTHORIZED,
                b"secret key echoed".as_slice(),
            ),
            (reqwest::StatusCode::OK, b"not json".as_slice()),
            (reqwest::StatusCode::OK, b"{}".as_slice()),
        ] {
            let error = reply(status, body).unwrap_err();
            assert!(!error.contains("secret"));
        }
    }
}
