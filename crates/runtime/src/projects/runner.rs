//! On-demand installed tools. Raw tool output is redacted, kept in memory for
//! the local user only, and never persisted or sent to the assistant.
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use tokio::process::Command;

use super::{
    Change, Reply, Request,
    process::{self, Control, Failure},
};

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
        "validate" => "terraform validate -json -no-color\nRuns in the selected file's directory using already initialized providers. Tool output is shown only to you.".into(),
        "plan" => format!("terraform plan -input=false -no-color -lock-timeout=30s -out=<protected saved plan>{}\nThen terraform show -json <saved plan>. Runs the entire selected directory, uses its current backend/workspace and inherited controller credentials. May contact providers and execute data sources. The review lists resource actions; redacted tool output is shown only to you.", if req.file.ends_with(".tfvars") { " -var-file=<selected file>" } else { "" }),
        "apply" => "terraform apply -input=false -no-color -lock-timeout=30s <verified saved plan>\nApplies the reviewed saved plan using controller credentials and backend locking. Can replace/delete real infrastructure; cannot automatically roll back. Never replans. Stopping it lets changes already in progress finish.".into(),
        _ => format!("ansible-playbook --inventory {:?} --limit {:?}{}{} <selected playbook>\nUses installed Ansible and controller credentials. Inventory/plugins and playbook code execute locally and may reach hosts, delegates and other systems. Limits do not constrain delegated tasks. Check mode is incomplete and tasks may override it. The review keeps recap counts; redacted task output is shown only to you.", req.inventory, req.limit, if req.tags.is_empty() { String::new() } else { format!(" --tags {:?}", req.tags) }, match req.action.as_str() { "syntax" => " --syntax-check", "check" => " --check", _ => "" }),
    }
}

/// Names passed to project tools. Keep this an explicit allow-list.
fn allowed(name: &str) -> bool {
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
        "TF_CLI_CONFIG_FILE",
        "TF_PLUGIN_CACHE_DIR",
        "ANSIBLE_CONFIG",
        "HCLOUD_TOKEN",
        "DIGITALOCEAN_TOKEN",
        "CLOUDFLARE_API_TOKEN",
        "GITHUB_TOKEN",
        "KUBECONFIG",
        "VAULT_ADDR",
        "VAULT_TOKEN",
    ];
    // Windows environment names are case-insensitive.
    KEYS.iter()
        .any(|key| *key == name || cfg!(windows) && key.eq_ignore_ascii_case(name))
        || PROXY.contains(&name)
        || name.starts_with("TF_VAR_")
}

pub(super) const PROXY: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// This same allowlist is exposed to the manager for approval fingerprints.
pub(super) fn environment() -> Vec<(String, String)> {
    let mut result: Vec<_> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| allowed(key))
        .collect();
    result.sort();
    result
}

/// Passed values whose name marks them as secret and credentials inside passed
/// URLs (such as a proxy), for exact masking in output.
pub(super) fn secrets() -> Vec<String> {
    secrets_in(environment())
}

fn secrets_in(environment: Vec<(String, String)>) -> Vec<String> {
    let mut result = Vec::new();
    for (key, value) in environment {
        // A proxy is often set without a scheme.
        let url = value
            .split_once("://")
            .map(|(_, rest)| rest)
            .or(PROXY.contains(&key.as_str()).then_some(value.as_str()));
        if let Some((user, _)) = url.and_then(|url| url.rsplit_once('@')) {
            result.push(user.to_owned());
            if let Some((_, password)) = user.split_once(':') {
                result.push(password.to_owned());
                result.push(percent_decoded(password));
            }
        }
        let key = key.to_ascii_uppercase();
        if ["TOKEN", "SECRET", "PASS", "KEY"]
            .iter()
            .any(|part| key.contains(part))
        {
            result.push(value);
        }
    }
    result
}

/// Tools can print the decoded form of a password taken from a URL.
fn percent_decoded(text: &str) -> String {
    let mut out = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let code = (byte == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(byte));
        rest = if code.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The fixed environment every project tool starts with.
pub(super) fn prepare(command: &mut Command) -> &mut Command {
    command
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
}

async fn invoke(
    executable: &Path,
    directory: &Path,
    args: &[String],
    control: &Control,
    log_stdout: bool,
) -> Result<(bool, Vec<u8>)> {
    let mut cmd = Command::new(executable);
    prepare(&mut cmd).current_dir(directory).args(args);
    match process::run(cmd, control, log_stdout).await {
        Ok((status, stdout)) => Ok((status.success(), stdout)),
        Err(Failure::Start) => bail!("Could not start the installed project tool"),
        Err(Failure::Io) => {
            bail!("Project tool communication failed; verify actual infrastructure before retrying")
        }
        Err(Failure::Cancelled) => Err(Cancelled.into()),
        Err(Failure::TimedOut) => bail!(
            "Project tool exceeded its time limit and was interrupted; the state may be locked. Verify actual infrastructure before retrying"
        ),
        Err(Failure::TooLarge) => bail!(
            "Project output exceeded the protected parsing limit; verify actual infrastructure before retrying"
        ),
    }
}

#[derive(Debug)]
pub(super) struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "The run was stopped. Infrastructure may be partly changed or the state still locked; verify before retrying.",
        )
    }
}
impl std::error::Error for Cancelled {}

/// Readable `validate -json` diagnostics. Source snippets are left out.
fn log_validation(bytes: &[u8], control: &Control) {
    let value: Option<serde_json::Value> = serde_json::from_slice(bytes).ok();
    let Some(diagnostics) = value
        .as_ref()
        .and_then(|v| v.get("diagnostics"))
        .and_then(|v| v.as_array())
    else {
        for line in bytes.split(|b| *b == b'\n') {
            control.line(line);
        }
        return;
    };
    for item in diagnostics.iter().take(100) {
        let text = |path: &str| item.pointer(path).and_then(|v| v.as_str()).unwrap_or("");
        let mut report = format!("{}: {}", text("/severity"), text("/summary"));
        if let Some(line) = item.pointer("/range/start/line").and_then(|v| v.as_u64()) {
            report.push_str(&format!("\n  {}:{line}", text("/range/filename")));
        }
        report.push('\n');
        report.push_str(text("/detail"));
        for line in report.lines() {
            control.line(line.as_bytes());
        }
    }
}

pub(super) async fn execute(
    root: &Path,
    req: &Request,
    saved: Option<&super::files::Plan>,
    executable: &Path,
    control: &Control,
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
    let raw = req.action != "validate";
    let (success, bytes) = invoke(executable, directory, &args, control, raw).await?;
    if !raw {
        log_validation(&bytes, control);
    }
    if !success {
        // Keep diagnostics out of this message: it also feeds the assistant.
        let recap = if tool(req) == "ansible-playbook" {
            recap_detail(&ansible_changes(&bytes))
        } else if req.action == "validate" {
            validation_detail(&bytes)
        } else {
            String::new()
        };
        bail!(
            "{} {} failed.{} Check the local tool output and verify actual infrastructure before retrying.",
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
        // Plan JSON holds unmasked values: parse it, never log it.
        let (ok, json) = invoke(executable, directory, &args, control, false).await?;
        ensure!(
            ok,
            "Saved plan inspection failed; check the local tool output"
        );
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
            "Ansible returned no matched-host recap; no successful check/run can be recorded"
        );
    }
    Ok((
        Reply {
            detail: format!(
                "{} {} succeeded.{}",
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
        " Validation: {errors} errors, {warnings} warnings. Diagnostics are in the local output."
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
    fn environment_allow_list_is_explicit() {
        for name in [
            "PATH",
            "SSH_AUTH_SOCK",
            "HTTP_PROXY",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
            "TF_VAR_region",
            "TF_CLI_CONFIG_FILE",
            "TF_PLUGIN_CACHE_DIR",
            "ANSIBLE_CONFIG",
            "HCLOUD_TOKEN",
            "DIGITALOCEAN_TOKEN",
            "CLOUDFLARE_API_TOKEN",
            "GITHUB_TOKEN",
            "KUBECONFIG",
            "VAULT_ADDR",
            "VAULT_TOKEN",
        ] {
            assert!(allowed(name), "{name}");
        }
        for name in [
            "RS_TERMIX_PROJECTS_GITHUB_TOKEN",
            "RS_TERMIX_GITHUB_TOKEN",
            "OPENAI_API_KEY",
            "LD_PRELOAD",
            "TF_LOG",
            "TF_CLI_ARGS",
            "ANSIBLE_STDOUT_CALLBACK",
            "GIT_SSH_COMMAND",
        ] {
            assert!(!allowed(name), "{name}");
        }
    }

    #[test]
    fn credentials_inside_passed_urls_are_secret() {
        let pair = |key: &str, value: &str| (key.to_string(), value.to_string());
        let found = secrets_in(vec![
            pair("HTTPS_PROXY", "http://bob:pa%2Fss@proxy.invalid:3128"),
            pair("http_proxy", "eve:plainpw@proxy.invalid"),
            pair("NO_PROXY", "localhost"),
            pair("VAULT_TOKEN", "vault-value"),
            pair("AWS_REGION", "eu-west-1"),
        ]);
        for secret in ["pa%2Fss", "pa/ss", "plainpw", "vault-value"] {
            assert!(found.iter().any(|s| s == secret), "{secret}");
        }
        for plain in ["localhost", "eu-west-1"] {
            assert!(!found.iter().any(|s| s == plain), "{plain}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn validation_diagnostics_reach_only_the_local_log() {
        let dir = tempfile::tempdir().unwrap();
        // `sh validate ...` runs this file, so no executable has to be written.
        std::fs::write(
            dir.path().join("validate"),
            r#"echo '{"error_count":1,"diagnostics":[{"severity":"error","summary":"Unsupported argument","detail":"An argument is not expected here.","range":{"filename":"main.tf","start":{"line":3}},"snippet":{"code":"SOURCE_LINE"}}]}'; exit 1"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("main.tf"), "").unwrap();
        let (_sender, control) = Control::new(
            std::time::Duration::from_secs(10),
            crate::projects::output::Log::new([]),
        );
        let req = Request {
            action: "validate".into(),
            file: "main.tf".into(),
            ..Default::default()
        };
        let error = execute(dir.path(), &req, None, Path::new("/bin/sh"), &control)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("1 errors") && !error.contains("Unsupported argument"));
        let output = control.output();
        assert!(output.contains("error: Unsupported argument\n  main.tf:3\n"));
        assert!(!output.contains("SOURCE_LINE"));
    }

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
