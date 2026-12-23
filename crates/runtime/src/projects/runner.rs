//! On-demand installed tools. Raw tool output is never returned or persisted.
use std::{path::Path, process::Stdio};

use anyhow::{Context, Result, bail, ensure};
use tokio::{io::AsyncReadExt, process::Command};

use super::{Change, Reply, Request};

const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;

pub(super) fn tool(req: &Request) -> &'static str {
    if matches!(req.action.as_str(), "syntax" | "check" | "run") {
        "ansible-playbook"
    } else {
        "terraform"
    }
}

pub(super) fn validate(req: &Request) -> Result<()> {
    let extension = Path::new(&req.file).extension().and_then(|s| s.to_str());
    match req.action.as_str() {
        "init" | "validate" | "plan" | "apply" => {
            ensure!(
                matches!(extension, Some("tf" | "tfvars")),
                "Select a Terraform file"
            );
            ensure!(
                req.inventory.is_empty() && req.limit.is_empty() && req.tags.is_empty(),
                "Terraform does not accept Ansible options"
            );
        }
        "syntax" | "check" | "run" => {
            ensure!(
                matches!(extension, Some("yaml" | "yml")),
                "Select an Ansible playbook"
            );
            ensure!(
                !req.inventory.is_empty() && req.inventory != req.file,
                "Select a separate inventory file"
            );
            ensure!(
                !req.limit.is_empty()
                    && req.limit.len() <= 512
                    && !req.limit.starts_with('-')
                    && req
                        .limit
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-:!&,[]".contains(&c)),
                "Use a host/group limit (all is explicit); file and regex patterns are unsupported"
            );
            ensure!(
                req.tags.len() <= 512
                    && req
                        .tags
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-,".contains(&c))
                    && !req.tags.starts_with('-'),
                "Use comma-separated tag names"
            );
        }
        _ => bail!("Unsupported project tool action"),
    }
    Ok(())
}

pub(super) fn describe(req: &Request) -> String {
    match req.action.as_str() {
        "init" => "terraform init -input=false -no-color\nRuns in the selected file's directory. Downloads and executes trusted provider/module tooling; may contact the configured backend. May create or update the dependency lock file; existing constraints and locked versions are preserved where possible. No upgrade flag is used.".into(),
        "validate" => "terraform validate -json -no-color\nRuns in the selected file's directory using already initialized providers. Raw diagnostics and values are withheld.".into(),
        "plan" => format!("terraform plan -input=false -no-color -lock-timeout=30s -out=<protected saved plan>{}\nThen terraform show -json <saved plan>. Runs the entire selected directory, uses its current backend/workspace and inherited controller credentials. May contact providers and execute data sources. Only resource actions are shown; values and raw logs are withheld.", if req.file.ends_with(".tfvars") { " -var-file=<selected file>" } else { "" }),
        "apply" => "terraform apply -input=false -no-color -lock-timeout=30s <verified saved plan>\nApplies the reviewed saved plan using controller credentials and backend locking. Can replace/delete real infrastructure; cannot automatically roll back. Never replans.".into(),
        _ => format!("ansible-playbook --inventory {:?} --limit {:?}{}{} <selected playbook>\nUses installed Ansible and controller credentials. Inventory/plugins and playbook code execute locally and may reach hosts, delegates and other systems. Limits do not constrain delegated tasks. Check mode is incomplete and tasks may override it. Only aggregate recap counts are retained; no task logs or diffs.", req.inventory, req.limit, if req.tags.is_empty() { String::new() } else { format!(" --tags {:?}", req.tags) }, match req.action.as_str() { "syntax" => " --syntax-check", "check" => " --check", _ => "" }),
    }
}

/// This same allowlist is exposed to the manager for approval fingerprints.
pub(super) fn environment() -> Vec<(String, String)> {
    const KEYS: &[&str] = &[
        "PATH",
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "APPDATA",
        "LOCALAPPDATA",
        "SSH_AUTH_SOCK",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_PROFILE",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "AWS_CONFIG_FILE",
        "AWS_SHARED_CREDENTIALS_FILE",
        "AWS_WEB_IDENTITY_TOKEN_FILE",
        "AWS_ROLE_ARN",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "ARM_CLIENT_ID",
        "ARM_CLIENT_SECRET",
        "ARM_TENANT_ID",
        "ARM_SUBSCRIPTION_ID",
        "ARM_USE_OIDC",
        "ARM_OIDC_TOKEN",
        "AZURE_CONFIG_DIR",
        "CLOUDSDK_CONFIG",
    ];
    KEYS.iter()
        .filter_map(|key| std::env::var(key).ok().map(|value| ((*key).into(), value)))
        .collect()
}

async fn capture(mut pipe: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut result = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let count = pipe.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        let remaining = (OUTPUT_LIMIT + 1).saturating_sub(result.len());
        result.extend_from_slice(&buffer[..count.min(remaining)]);
    }
    Ok(result)
}

async fn invoke(executable: &Path, directory: &Path, args: &[String]) -> Result<(bool, Vec<u8>)> {
    let mut cmd = Command::new(executable);
    cmd.current_dir(directory)
        .args(args)
        .env_clear()
        .envs(environment())
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("CHECKPOINT_DISABLE", "1")
        .env("TF_IN_AUTOMATION", "1")
        .env("TF_INPUT", "0")
        .env("ANSIBLE_STDOUT_CALLBACK", "default")
        .env("ANSIBLE_NOCOLOR", "1")
        .env("ANSIBLE_LOAD_CALLBACK_PLUGINS", "0")
        .env("ANSIBLE_RETRY_FILES_ENABLED", "False")
        .env("ANSIBLE_HOST_KEY_CHECKING", "True")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .context("Could not start the installed project tool")?;
    let output = child
        .stdout
        .take()
        .context("Project tool output unavailable")?;
    let run = async {
        let (status, bytes) = tokio::try_join!(child.wait(), capture(output))?;
        Ok::<_, std::io::Error>((status.success(), bytes))
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(1800), run)
        .await
        .context("Project tool exceeded 30 minutes; verify actual infrastructure before retrying")?
        .context(
            "Project tool communication failed; verify actual infrastructure before retrying",
        )?;
    ensure!(
        result.1.len() <= OUTPUT_LIMIT,
        "Project output exceeded the protected parsing limit; verify actual infrastructure before retrying"
    );
    Ok(result)
}

pub(super) async fn execute(
    root: &Path,
    req: &Request,
    saved: Option<&super::files::Plan>,
    executable: &Path,
) -> Result<(Reply, String)> {
    validate(req)?;
    let plan = match req.action.as_str() {
        "plan" | "apply" => saved.context("Missing saved plan")?.path.as_path(),
        _ => Path::new(""),
    };
    let file = root.join(&req.file);
    let directory = file.parent().context("Missing tool directory")?;
    let s = |v: &str| v.to_string();
    let mut args: Vec<String> = match req.action.as_str() {
        "init" => ["init", "-input=false", "-no-color"].map(s).into(),
        "validate" => ["validate", "-json", "-no-color"].map(s).into(),
        "plan" => {
            let mut args: Vec<String> = ["plan", "-input=false", "-no-color", "-lock-timeout=30s"]
                .map(s)
                .into();
            args.push(format!("-out={}", plan.display()));
            if req.file.ends_with(".tfvars") {
                args.push(format!("-var-file={}", file.display()));
            }
            args
        }
        "apply" => vec![
            s("apply"),
            s("-input=false"),
            s("-no-color"),
            s("-lock-timeout=30s"),
            plan.to_string_lossy().into_owned(),
        ],
        _ => {
            let mut args = vec![
                s("--inventory"),
                root.join(&req.inventory).to_string_lossy().into_owned(),
                s("--limit"),
                req.limit.clone(),
            ];
            if !req.tags.is_empty() {
                args.extend([s("--tags"), req.tags.clone()]);
            }
            match req.action.as_str() {
                "syntax" => args.push(s("--syntax-check")),
                "check" => args.push(s("--check")),
                _ => {}
            }
            args.push(file.to_string_lossy().into_owned());
            args
        }
    };
    let (success, bytes) = invoke(executable, directory, &args).await?;
    if !success {
        // Never relay tool diagnostics: even errors may include unmarked secrets.
        let recap = if tool(req) == "ansible-playbook" {
            recap_detail(&ansible_changes(&bytes))
        } else if req.action == "validate" {
            validation_detail(&bytes)
        } else {
            String::new()
        };
        bail!(
            "{} {} failed. Raw diagnostics withheld to protect secrets.{} Verify actual infrastructure before retrying.",
            tool(req),
            req.action,
            recap
        );
    }
    let mut digest = String::new();
    let changes = if req.action == "plan" {
        // The bytes hashed here must still be present after rendering the
        // redacted review, on Apply preview and again at final confirmation.
        digest = saved.context("Missing saved plan")?.digest().await?;
        args = vec![s("show"), s("-json"), plan.to_string_lossy().into_owned()];
        let (ok, json) = invoke(executable, directory, &args).await?;
        ensure!(ok, "Saved plan inspection failed; raw diagnostics withheld");
        terraform_changes(&json)?
    } else if tool(req) == "ansible-playbook" {
        ansible_changes(&bytes)
    } else {
        Vec::new()
    };
    if matches!(req.action.as_str(), "check" | "run") {
        ensure!(
            changes
                .iter()
                .any(|c| c.action.parse::<u64>().is_ok_and(|n| n > 0)),
            "Ansible returned no matched-host recap; no successful check/run can be recorded. Raw diagnostics withheld"
        );
    }
    Ok((
        Reply {
            detail: format!(
                "{} {} succeeded. Raw output and values withheld.{}",
                tool(req),
                req.action,
                if req.action == "check" {
                    " Check mode is incomplete; tasks can override it and affect real systems."
                } else {
                    ""
                }
            ),
            changes,
            ..Default::default()
        },
        digest,
    ))
}

fn validation_detail(bytes: &[u8]) -> String {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return String::new();
    };
    let errors = value
        .get("error_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let warnings = value
        .get("warning_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    format!(
        " Validation: {errors} errors, {warnings} warnings. Source text and diagnostic messages withheld."
    )
}

fn terraform_changes(bytes: &[u8]) -> Result<Vec<Change>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Saved plan JSON could not be parsed; values withheld"))?;
    let mut result = Vec::new();
    if let Some(resources) = value.get("resource_changes").and_then(|v| v.as_array()) {
        ensure!(resources.len() <= 10000, "Too many plan changes to review");
        for resource in resources {
            let actions = resource
                .pointer("/change/actions")
                .and_then(|v| v.as_array());
            let has =
                |name: &str| actions.is_some_and(|a| a.iter().any(|v| v.as_str() == Some(name)));
            if has("no-op") {
                continue;
            }
            let action = if has("create") && has("delete") {
                "replace"
            } else if has("delete") {
                "delete"
            } else if has("create") {
                "create"
            } else if has("update") {
                "update"
            } else if has("read") {
                "read"
            } else {
                "other"
            };
            // for_each keys can be sensitive. Keep only the address before its first index.
            let name = resource
                .get("address")
                .and_then(|v| v.as_str())
                .unwrap_or("resource")
                .split('[')
                .next()
                .unwrap_or("resource");
            let name: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c))
                .take(256)
                .collect();
            result.push(Change {
                name,
                action: action.into(),
            });
        }
    }
    Ok(result)
}

fn ansible_changes(bytes: &[u8]) -> Vec<Change> {
    let text = String::from_utf8_lossy(bytes);
    let Some((_, recap)) = text.rsplit_once("PLAY RECAP") else {
        return Vec::new();
    };
    let keys = [
        "ok",
        "changed",
        "unreachable",
        "failed",
        "skipped",
        "rescued",
        "ignored",
    ];
    let mut counts = [0u64; 7];
    for line in recap.lines() {
        let Some((_, stats)) = line.split_once(" : ") else {
            continue;
        };
        for token in stats.split_whitespace() {
            if let Some((key, value)) = token.split_once('=')
                && let Some(index) = keys.iter().position(|k| *k == key)
                && let Ok(value) = value.parse::<u64>()
            {
                counts[index] = counts[index].saturating_add(value);
            }
        }
    }
    keys.into_iter()
        .zip(counts)
        .map(|(key, value)| Change {
            name: key.into(),
            action: value.to_string(),
        })
        .collect()
}

fn recap_detail(changes: &[Change]) -> String {
    if changes.is_empty() {
        String::new()
    } else {
        format!(
            " Recap: {}.",
            changes
                .iter()
                .map(|c| format!("{}={}", c.name, c.action))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plan_projection_discards_values_and_keys() {
        let changes = terraform_changes(br#"{"resource_changes":[{"address":"module.web.server.app[\"SECRET\"]","change":{"actions":["delete","create"],"before":{"password":"SECRET"}}},{"address":"x.y","change":{"actions":["no-op"]}}],"output_changes":{"secret":"SECRET"}}"#).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name, "module.web.server.app");
        assert_eq!(changes[0].action, "replace");
        assert!(
            terraform_changes(b"SECRET broken JSON")
                .unwrap_err()
                .to_string()
                .contains("values withheld")
        );
    }
    #[test]
    fn recap_retains_counts_only() {
        let changes = ansible_changes(b"SECRET task log\nPLAY RECAP *****\nsecret-host : ok=2 changed=1 unreachable=0 failed=1 skipped=0 rescued=0 ignored=0\n");
        assert_eq!(changes[0].action, "2");
        assert_eq!(changes[3].action, "1");
        assert!(!recap_detail(&changes).contains("secret"));
    }
    #[test]
    fn options_reject_injection_and_wrong_tool() {
        let mut req = Request {
            action: "check".into(),
            file: "play.yml".into(),
            inventory: "hosts.ini".into(),
            limit: "web:!db".into(),
            ..Default::default()
        };
        assert!(validate(&req).is_ok());
        for limit in ["", "@secrets", "web\nall", "--extra-vars=x", "~.*"] {
            req.limit = limit.into();
            assert!(validate(&req).is_err());
        }
        req.action = "plan".into();
        assert!(validate(&req).is_err());
    }
}
