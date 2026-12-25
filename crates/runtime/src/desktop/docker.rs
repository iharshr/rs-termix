use super::{Client, DockerRow, MainWindow, prompts::declined, rows};
use crate::docker::{Op, Request, Row, ssh_error};
use rs_termix_core::Endpoint;

#[derive(Default)]
pub(super) struct State {
    epoch: u64,
    target: i32,
    hosts: Vec<rs_termix_core::Host>,
    pending: Option<Request>,
    review_options: Option<(String, String, bool, bool, bool)>,
    job: Option<String>,
    items: Vec<Row>,
}
#[cfg(test)]
impl State {
    pub(super) fn set_job(&mut self, job: &str) {
        self.job = Some(job.into());
    }
}
impl Client {
    pub(super) fn docker_action(&self, ui: &MainWindow, action: &str, id: &str) {
        if action == "docker-open" {
            ui.invoke_navigate("docker".into());
        }
        if matches!(action, "docker-cancel-review" | "docker-options") {
            self.docker_state.borrow_mut().pending = None;
            ui.set_docker_review("".into());
            return;
        }
        if action == "docker-target" && (ui.get_docker_busy() || ui.get_docker_running()) {
            ui.set_docker_host_index(self.docker_state.borrow().target);
            return;
        }
        // A status poll in flight must not swallow a request to stop the job.
        if ui.get_docker_busy() && !(action == "docker-cancel" && ui.get_docker_running()) {
            return;
        }
        if ui.get_docker_running()
            && !matches!(action, "docker-poll" | "docker-cancel" | "docker-open")
        {
            return;
        }
        if action == "docker-open" {
            if ui.get_docker_running() {
                return;
            }
            let hosts = self.hosts.borrow().clone();
            // Returning from the AI panel should keep the same engine, even
            // after a profile reorder. Never follow an edited SSH endpoint.
            let previous = {
                let state = self.docker_state.borrow();
                state
                    .hosts
                    .get((state.target - 1) as usize)
                    .map(Endpoint::from)
            };
            let selected = previous.as_ref().and_then(|endpoint| {
                hosts
                    .iter()
                    .position(|host| &Endpoint::from(host) == endpoint)
            });
            let mut labels = vec!["This device".into()];
            labels.extend(
                hosts.iter().map(|h| {
                    format!("{} · {}@{}:{}", h.name, h.username, h.address, h.port).into()
                }),
            );
            ui.set_docker_hosts(rows(labels));
            self.docker_state.borrow_mut().hosts = hosts;
            ui.set_docker_host_index(selected.map_or(0, |idx| idx as i32 + 1));
            if selected.is_none() {
                ui.set_docker_remote(false);
            }
            self.docker_state.borrow_mut().epoch += 1;
        }
        if !matches!(action, "docker-confirm" | "docker-poll") {
            self.docker_state.borrow_mut().pending = None;
            ui.set_docker_review("".into());
        }
        let host = if ui.get_docker_host_index() == 0 {
            None
        } else {
            let Some(host) = self
                .docker_state
                .borrow()
                .hosts
                .get((ui.get_docker_host_index() - 1) as usize)
                .cloned()
            else {
                return;
            };
            Some(Endpoint::from(&host))
        };
        if action == "docker-target" {
            self.docker_state.borrow_mut().epoch += 1;
            self.docker_state.borrow_mut().pending = None;
            ui.set_docker_review("".into());
            ui.set_docker_detail("".into());
            ui.set_docker_remote(false);
            ui.set_docker_live(false);
            ui.set_docker_volume_name("".into());
        }
        if matches!(
            action,
            "docker-backup" | "docker-update" | "docker-deploy" | "docker-volume-backup"
        ) && !ui.get_docker_local()
            && !(host.is_some() && ui.get_docker_remote())
        {
            ui.set_docker_detail("Select at least one backup destination.".into());
            return;
        }
        let op = match action {
            "docker-containers" => {
                ui.set_docker_tab("containers".into());
                Op::List
            }
            "docker-images" => {
                ui.set_docker_tab("images".into());
                Op::List
            }
            "docker-compose" => {
                ui.set_docker_tab("compose".into());
                Op::Compose
            }
            "docker-volumes" => {
                ui.set_docker_tab("volumes".into());
                Op::Volumes
            }
            "docker-backups" => {
                ui.set_docker_tab("backups".into());
                Op::Backups
            }
            "docker-open" | "docker-refresh" | "docker-target" => listing_op(ui),
            "docker-pull" => Op::Pull {
                image: ui.get_docker_image().to_string(),
            },
            "docker-start" => Op::Start { id: id.into() },
            "docker-stop" => Op::Stop { id: id.into() },
            "docker-restart" => Op::Restart { id: id.into() },
            "docker-logs" => Op::Logs { id: id.into() },
            "docker-diagnose" => Op::Diagnose { id: id.into() },
            "docker-update" => {
                let state = self.docker_state.borrow();
                let Some(row) = state
                    .items
                    .iter()
                    .find(|row| row.id == id && row.kind == "image")
                else {
                    return;
                };
                if !tagged(&row.name) {
                    return;
                }
                Op::Update {
                    id: id.into(),
                    image: row.name.clone(),
                    local: ui.get_docker_local(),
                    remote: host.is_some() && ui.get_docker_remote(),
                }
            }
            "docker-backup" => Op::Backup {
                id: id.into(),
                local: ui.get_docker_local(),
                remote: host.is_some() && ui.get_docker_remote(),
            },
            "docker-restore" => {
                let Some((kind, file)) = id.split_once(':') else {
                    return;
                };
                Op::Restore {
                    file: file.into(),
                    remote: kind == "remote",
                }
            }
            "docker-deploy" | "docker-rollback" => {
                let state = self.docker_state.borrow();
                let Some(row) = state
                    .items
                    .iter()
                    .find(|row| row.id == id && row.kind == "service")
                else {
                    return;
                };
                if action == "docker-rollback" {
                    if !row.recovery {
                        return;
                    }
                    Op::Rollback {
                        id: id.into(),
                        file: row.file.clone(),
                    }
                } else {
                    Op::Deploy {
                        id: id.into(),
                        file: row.file.clone(),
                        local: ui.get_docker_local(),
                        remote: host.is_some() && ui.get_docker_remote(),
                    }
                }
            }
            "docker-volume-backup" => Op::VolumeBackup {
                name: id.into(),
                local: ui.get_docker_local(),
                remote: host.is_some() && ui.get_docker_remote(),
                live: ui.get_docker_live(),
            },
            "docker-volume-restore" => {
                let Some((kind, file)) = id.split_once(':') else {
                    return;
                };
                if !matches!(kind, "vol_local" | "vol_remote") {
                    return;
                }
                Op::VolumeRestore {
                    file: file.into(),
                    remote: kind == "vol_remote",
                    name: ui.get_docker_volume_name().to_string(),
                }
            }
            "docker-cancel" => {
                let Some(job) = self.docker_state.borrow().job.clone() else {
                    return;
                };
                Op::Cancel { job }
            }
            "docker-poll" => {
                let Some(job) = self.docker_state.borrow().job.clone() else {
                    return;
                };
                Op::Status { job }
            }
            "docker-confirm" => {
                if self.docker_state.borrow().review_options.as_ref() != Some(&options(ui)) {
                    self.docker_state.borrow_mut().pending = None;
                    ui.set_docker_review("".into());
                    ui.set_docker_detail("Options changed. Review the operation again.".into());
                    return;
                }
                let Some(request) = self.docker_state.borrow_mut().pending.take() else {
                    return;
                };
                ui.set_docker_review("".into());
                self.docker_request(ui, request, false);
                return;
            }
            _ => return,
        };
        self.docker_request(
            ui,
            Request {
                host,
                op,
                ticket: None,
            },
            action == "docker-diagnose",
        );
    }
    fn docker_request(&self, ui: &MainWindow, request: Request, diagnose: bool) {
        let listing = matches!(
            request.op,
            Op::List | Op::Backups | Op::Compose | Op::Volumes
        );
        if listing {
            ui.set_docker_rows(rows(Vec::new()));
            ui.set_docker_trusted_id("".into());
            ui.set_docker_live(false);
        }
        let completed_job = matches!(request.op, Op::Status { .. } | Op::Cancel { .. });
        if !completed_job {
            // An old result next to "Loading…" looks like the new one.
            ui.set_docker_detail("".into());
        }
        let epoch = self.docker_state.borrow().epoch;
        let target = ui.get_docker_host_index();
        self.docker_state.borrow_mut().target = target;
        let manager = self.docker.clone();
        let store = self.store.clone();
        let original = request.clone();
        ui.set_docker_busy(true);
        let review_options = options(ui);
        self.task(
            async move { manager.apply(&store, request).await },
            move |this, ui, result| {
                ui.set_docker_busy(false);
                if this.docker_state.borrow().epoch != epoch
                    || ui.get_docker_host_index() != target
                {
                    return;
                }
                match result {
                    Err(error) => {
                        ui.set_docker_running(false);
                        let mut text = this.docker_failed(ui, &error);
                        // The approval is used up, but the operation never began.
                        if original.ticket.is_some()
                            && ssh_error(&error).is_some_and(declined)
                        {
                            text.push_str(" The operation was not started.");
                        }
                        ui.set_docker_detail(text.into());
                    }
                    Ok(reply) => {
                        ui.set_docker_running(reply.running);
                        this.docker_state.borrow_mut().job = reply.job;
                        if let Some(ticket) = reply.ticket {
                            if options(ui) != review_options {
                                ui.set_docker_detail("Options changed. Review the operation again.".into());
                                return;
                            }
                            let mut pending = original.clone();
                            pending.ticket = Some(ticket);
                            let mut state = this.docker_state.borrow_mut();
                            state.pending = Some(pending);
                            state.review_options = Some(review_options);
                            ui.set_docker_review(reply.detail.into());
                        } else if diagnose {
                            ui.set_ai_prompt(reply.detail.into());
                            ui.invoke_navigate("ai".into());
                            ui.set_status("Review the Docker diagnostic prompt, then click Send to share it with your AI provider.".into());
                        } else {
                            ui.set_docker_detail(reply.detail.into());
                        }
                        if listing {
                            this.docker_show_rows(ui, reply.rows);
                        }
                        if completed_job && !reply.running {
                            this.docker_refresh_rows(ui, original.host);
                        }
                    }
                }
                // A hidden window may have stayed only for this job.
                this.connections_changed(ui);
            },
        );
    }

    /// The reason in words. A changed host key also raises its warning.
    fn docker_failed(&self, ui: &MainWindow, error: &anyhow::Error) -> String {
        if let Some(error) = ssh_error(error) {
            self.ssh_failed(ui, error);
        }
        error.to_string()
    }

    fn docker_show_rows(&self, ui: &MainWindow, items: Vec<Row>) {
        ui.set_docker_trusted_id("".into());
        ui.set_docker_live(false);
        let tab = ui.get_docker_tab();
        let visible = items
            .iter()
            .filter(|row| match tab.as_str() {
                "images" => row.kind == "image",
                "backups" => matches!(
                    row.kind.as_str(),
                    "local" | "remote" | "vol_local" | "vol_remote"
                ),
                "compose" => row.kind == "service",
                "volumes" => row.kind == "volume",
                _ => row.kind == "container",
            })
            .map(|row| DockerRow {
                kind: row.kind.as_str().into(),
                id: row.id.as_str().into(),
                name: row.name.as_str().into(),
                image: row.image.as_str().into(),
                status: row.status.as_str().into(),
                file: row.file.as_str().into(),
                recovery: row.recovery,
                can_update: row.kind == "image" && tagged(&row.name),
            })
            .collect();
        ui.set_docker_rows(rows(visible));
        self.docker_state.borrow_mut().items = items;
    }

    fn docker_refresh_rows(&self, ui: &MainWindow, host: Option<Endpoint>) {
        let op = listing_op(ui);
        let manager = self.docker.clone();
        let store = self.store.clone();
        let epoch = self.docker_state.borrow().epoch;
        ui.set_docker_busy(true);
        self.task(
            async move {
                manager
                    .apply(
                        &store,
                        Request {
                            host,
                            op,
                            ticket: None,
                        },
                    )
                    .await
            },
            move |this, ui, result| {
                ui.set_docker_busy(false);
                if this.docker_state.borrow().epoch != epoch {
                    return;
                }
                match result {
                    Ok(reply) => this.docker_show_rows(ui, reply.rows),
                    Err(error) => {
                        let error = this.docker_failed(ui, &error);
                        ui.set_docker_detail(
                            format!("{}\nRefresh failed: {error}", ui.get_docker_detail()).into(),
                        );
                    }
                }
            },
        );
    }
}

fn options(ui: &MainWindow) -> (String, String, bool, bool, bool) {
    (
        ui.get_docker_image().to_string(),
        ui.get_docker_volume_name().to_string(),
        ui.get_docker_live(),
        ui.get_docker_local(),
        ui.get_docker_remote(),
    )
}

fn tagged(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(',')
        && !name.contains("<none>")
        && name.rsplit('/').next().is_some_and(|tag| tag.contains(':'))
}

fn listing_op(ui: &MainWindow) -> Op {
    match ui.get_docker_tab().as_str() {
        "backups" => Op::Backups,
        "compose" => Op::Compose,
        "volumes" => Op::Volumes,
        _ => Op::List,
    }
}
