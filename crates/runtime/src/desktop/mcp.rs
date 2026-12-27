//! The assistant drawer and the MCP page.
use super::notice::Notice as _;
use super::{AssistantUi, Client, MainWindow};
use slint::ComponentHandle;

impl Client {
    pub(super) fn install_assistant(&self, ui: &MainWindow) {
        ui.global::<AssistantUi>().on_action(self.forward());
    }

    pub(super) fn assistant_action(&self, ui: &MainWindow, action: &str, arg: &str) {
        match action {
            "copy-mcp" => self.copy(ui, ui.get_mcp_command().to_string()),
            "ai-send" => self.ask(ui),
            "ai-stop" => self.stop_ai(ui),
            "ai-provider" => {
                if !ui.get_ai_busy() {
                    if ui.get_ai_provider() == arg {
                        return;
                    }
                    // The drawer says where a prompt goes.
                    ui.set_ai_key("".into());
                    ui.set_ai_provider(arg.into());
                    ui.global::<AssistantUi>().set_error("".into());
                }
            }
            "ai-preview" => {
                ui.global::<AssistantUi>().set_error("".into());
                let store = self.store.clone();
                let epoch = self.chat_epoch.get();
                self.task(
                    async move { crate::mcp_server::summary_text(&store).await },
                    move |this, ui, result| {
                        if epoch != this.chat_epoch.get() {
                            return;
                        }
                        match result {
                            Ok(summary) => {
                                let current = ui.get_ai_prompt();
                                let draft = if current.is_empty() {
                                    summary
                                } else {
                                    format!("{current}\n\n{summary}")
                                };
                                if draft.len() <= 16_000 {
                                    ui.set_ai_prompt(draft.into());
                                } else {
                                    fail(ui, "Shorten your prompt before inserting the counts");
                                }
                            }
                            Err(_) => fail(ui, "Could not preview workspace counts"),
                        }
                    },
                    // No busy state.
                    |_, _| {},
                );
            }
            "mcp-config" => {
                ui.set_mcp_client(arg.into());
                self.refresh_mcp(ui);
            }
            "mcp-scope" => self.refresh_mcp(ui),
            "clear-chat" => {
                self.stop_ai(ui);
                ui.set_ai_transcript("".into());
                ui.set_ai_prompt("".into());
                ui.set_ai_key("".into());
                ui.global::<AssistantUi>().set_error("".into());
            }
            _ => {}
        }
    }

    pub(super) fn stop_ai(&self, ui: &MainWindow) {
        self.chat_epoch.set(self.chat_epoch.get().wrapping_add(1));
        let cancel = self.chat_cancel.borrow_mut().take();
        ui.set_ai_busy(false);
        if let Some(cancel) = cancel {
            let _ = cancel.send(());
            ui.say("Request stopped".into());
        }
    }

    pub(super) fn refresh_mcp(&self, ui: &MainWindow) {
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| {
                crate::mcp_server::client_config(
                    &exe,
                    &self.db,
                    &ui.get_mcp_client(),
                    ui.get_mcp_summary_only(),
                )
            });
        let page = ui.global::<AssistantUi>();
        match result {
            Ok(config) => {
                page.set_mcp_error("".into());
                ui.set_mcp_command(config.into());
            }
            Err(_) => {
                ui.set_mcp_command("".into());
                page.set_mcp_error("Could not generate MCP configuration".into());
            }
        }
    }

    fn ask(&self, ui: &MainWindow) {
        let prompt = ui.get_ai_prompt().to_string();
        if ui.get_ai_busy() {
            return;
        }
        if prompt.trim().is_empty() || prompt.len() > 16000 {
            fail(ui, "Enter a message up to 16,000 bytes");
            return;
        }
        let provider = ui.get_ai_provider().to_string();
        let ai = match provider.as_str() {
            "codex" | "claude" => {
                let found = crate::ai::runners::lookup(&provider);
                if !matches!(found, crate::ai::runners::Found::Usable(_)) {
                    fail(
                        ui,
                        if found == crate::ai::runners::Found::Exposed {
                            "CLI found but not used: other users can write to it or its folder"
                        } else if provider == "codex" {
                            "Install Codex CLI, then run codex login"
                        } else {
                            "Install Claude Code, then run claude auth login"
                        },
                    );
                    return;
                }
                None
            }
            "deepseek" => match crate::ai::deepseek(
                ui.get_ai_key().to_string(),
                ui.get_ai_deepseek_model().to_string(),
            ) {
                Ok(ai) => Some(ai),
                Err(e) => {
                    fail(ui, e);
                    return;
                }
            },
            _ => {
                let endpoint = ui.get_ai_endpoint().trim().trim_end_matches('/').to_owned();
                let model = ui.get_ai_model().trim().to_owned();
                let mut key = ui.get_ai_key().to_string();
                if key.is_empty() && endpoint == ai_base().trim_end_matches('/') {
                    key = std::env::var("RS_TERMIX_AI_API_KEY").unwrap_or_default();
                }
                if key.trim().is_empty() || model.is_empty() {
                    fail(ui, "Enter a model and API key for this endpoint");
                    return;
                }
                match crate::make_ai(key, endpoint, model) {
                    Ok(ai) => Some(ai),
                    Err(_) => {
                        fail(ui, "Use a valid HTTPS chat API base URL");
                        return;
                    }
                }
            }
        };
        let epoch = self.chat_epoch.get().wrapping_add(1);
        self.chat_epoch.set(epoch);
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        *self.chat_cancel.borrow_mut() = Some(cancel);
        ui.set_ai_busy(true);
        ui.set_ai_prompt("".into());
        ui.global::<AssistantUi>().set_error("".into());
        ui.set_status(format!("Waiting for {}…", ui.get_ai_provider_label()).into());
        let history = ui.get_ai_transcript();
        let log = if history.len() > 128_000 {
            ""
        } else {
            history.as_str()
        };
        ui.set_ai_transcript(
            format!("{log}You → {}\n{prompt}\n\n", ui.get_ai_provider_label()).into(),
        );
        self.task(
            async move {
                tokio::select! {
                    biased;
                    _ = cancelled => None,
                    result = async {
                        if let Some(ai) = ai { crate::ai::ask(&ai, &prompt).await }
                        else { crate::ai::runners::ask(&provider, &prompt).await }
                    } => Some(result),
                }
            },
            move |this, ui, result| {
                if this.chat_epoch.get() != epoch {
                    return;
                }
                this.chat_cancel.borrow_mut().take();
                ui.set_ai_busy(false);
                let Some(result) = result else {
                    return;
                };
                let (answer, label) = match result {
                    Ok(s) => (s, "Assistant"),
                    Err(e) => (e.to_string(), "Provider error"),
                };
                ui.set_ai_transcript(
                    format!("{}{label}\n{answer}\n\n", ui.get_ai_transcript()).into(),
                );
                ui.set_status(label.into());
            },
            move |this, ui| {
                // A newer request owns the state.
                if this.chat_epoch.get() == epoch {
                    this.chat_cancel.borrow_mut().take();
                    ui.set_ai_busy(false);
                }
            },
        );
    }
}

/// The drawer shows its own failures. A closed drawer cannot, so then it is a toast.
fn fail(ui: &MainWindow, text: &str) {
    if ui.get_ai_open() {
        ui.global::<AssistantUi>().set_error(text.into());
        ui.set_status(text.into());
    } else {
        ui.failed(text.into());
    }
}

pub(super) fn ai_base() -> String {
    std::env::var("RS_TERMIX_AI_BASE_URL").unwrap_or_else(|_| "https://api.deepseek.com".into())
}
