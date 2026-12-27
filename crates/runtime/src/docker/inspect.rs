//! One container in detail. Environment values never leave this module unless
//! the user asked for them, and an error never quotes the input.
use super::{
    listing::{Health, Port, State, protocol},
    logline,
    stack::HealthCheck,
    values::{ContainerId, ImageId, number},
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
};

/// `container inspect --format`
pub(crate) const INSPECT: &str = "{{json .}}";
pub(crate) const INSPECT_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) const MASK: &str = "[redacted]";
const UNEXPECTED: &str = "Unexpected answer to Docker inspect.";
const TEXT_LIMIT: usize = 4096;
const LIST_LIMIT: usize = 1000;
/// Bytes compared while masking, about a quarter of a second. An image controls
/// both the values and the texts, and every value is searched in every text.
const SEARCH_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Inspection {
    pub summary: Summary,
    /// Pretty JSON.
    pub raw: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    pub id: ContainerId,
    pub name: String,
    pub image: String,
    pub image_id: Option<ImageId>,
    pub command: Vec<String>,
    pub created: String,
    pub state: State,
    /// Only of a container that has ended.
    pub exit_code: Option<i64>,
    pub health: Option<Health>,
    #[serde(skip)]
    pub check: Option<HealthCheck>,
    /// `no`, `always`, `unless-stopped`, `on-failure` or `on-failure:5`.
    pub restart: String,
    pub ports: Vec<Port>,
    pub mounts: Vec<Mount>,
    pub networks: Vec<Attachment>,
    pub labels: BTreeMap<String, String>,
    pub limits: Limits,
    /// Names only.
    pub environment: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Mount {
    pub kind: String,
    /// The volume's name, or the path on the host.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Attachment {
    pub network: String,
    pub addresses: Vec<String>,
}

/// None means unlimited.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Limits {
    pub memory: Option<u64>,
    pub cpus: Option<f64>,
    pub pids: Option<u64>,
}

/// Reads one container. With `reveal` the user asked to see the values. Up to
/// about a second of work for the largest answer: not for an async thread.
pub(crate) fn parse(output: &[u8], reveal: bool) -> Result<Inspection> {
    ensure!(
        output.len() <= INSPECT_LIMIT,
        "This container has too many details to show."
    );
    let mut value: Value = serde_json::from_slice(output).ok().context(UNEXPECTED)?;
    ensure!(value.is_object(), UNEXPECTED);
    // Taken from the original: a path that an environment value happens to
    // repeat is still the path of a mount.
    let mut summary = summary(&value).context(UNEXPECTED)?;
    if !reveal {
        let known = Known::collect(&value);
        known.mask(&mut value);
        summary.command = command(&value);
        summary.labels = labels(&value);
    }
    let raw = serde_json::to_string_pretty(&value)
        .ok()
        .context(UNEXPECTED)?;
    Ok(Inspection {
        summary,
        raw: escape(raw),
    })
}

/// JSON output escapes control characters but not those that reorder text.
fn escape(raw: String) -> String {
    if !raw.chars().any(logline::bidi) {
        return raw;
    }
    raw.chars()
        .map(|c| {
            if logline::bidi(c) {
                format!("\\u{:04x}", u32::from(c))
            } else {
                c.into()
            }
        })
        .collect()
}

fn text(value: &Value) -> String {
    let (mut text, _) = logline::clean(value.as_str().unwrap_or_default());
    if let Some((end, _)) = text.char_indices().nth(TEXT_LIMIT) {
        text.truncate(end);
    }
    text
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten().take(LIST_LIMIT)
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten().take(LIST_LIMIT)
}

fn positive(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n > 0)
}

fn command(value: &Value) -> Vec<String> {
    let program = text(&value["Path"]);
    (!program.is_empty())
        .then_some(program)
        .into_iter()
        .chain(list(&value["Args"]).map(text))
        .collect()
}

fn labels(value: &Value) -> BTreeMap<String, String> {
    entries(&value["Config"]["Labels"])
        .map(|(name, value)| (text(&Value::from(name.as_str())), text(value)))
        .collect()
}

fn summary(value: &Value) -> Option<Summary> {
    let config = &value["Config"];
    let host = &value["HostConfig"];
    let state = State::parse(value["State"]["Status"].as_str()?);
    let ended = matches!(state, State::Exited | State::Dead);
    let policy = &host["RestartPolicy"];
    let restart = match (
        policy["Name"].as_str(),
        policy["MaximumRetryCount"].as_u64(),
    ) {
        (Some("on-failure"), Some(tries @ 1..)) => format!("on-failure:{tries}"),
        (Some(name @ ("always" | "unless-stopped" | "on-failure")), _) => name.into(),
        _ => "no".into(),
    };
    let nanos = positive(&host["NanoCpus"]);
    let quota = positive(&host["CpuQuota"]);
    let period = positive(&host["CpuPeriod"]).unwrap_or(100_000);
    Some(Summary {
        id: ContainerId::parse(value["Id"].as_str()?).ok()?,
        name: text(&value["Name"]).trim_start_matches('/').to_owned(),
        image: text(&config["Image"]),
        image_id: value["Image"]
            .as_str()
            .and_then(|id| ImageId::reported(id).ok()),
        command: command(value),
        created: text(&value["Created"]),
        state,
        exit_code: ended.then(|| value["State"]["ExitCode"].as_i64()).flatten(),
        health: value["State"]["Health"]["Status"]
            .as_str()
            .and_then(Health::parse),
        check: HealthCheck::parse(&config["Healthcheck"]),
        restart,
        ports: ports(&value["NetworkSettings"]["Ports"]),
        mounts: list(&value["Mounts"])
            .map(|mount| {
                let kind = text(&mount["Type"]);
                let named =
                    kind == "volume" && mount["Name"].as_str().is_some_and(|n| !n.is_empty());
                Mount {
                    source: text(&mount[if named { "Name" } else { "Source" }]),
                    target: text(&mount["Destination"]),
                    // Unknown is shown as the more serious case.
                    read_only: mount["RW"].as_bool() == Some(false),
                    kind,
                }
            })
            .collect(),
        networks: entries(&value["NetworkSettings"]["Networks"])
            .map(|(name, network)| Attachment {
                network: text(&Value::from(name.as_str())),
                addresses: ["IPAddress", "GlobalIPv6Address"]
                    .into_iter()
                    .filter_map(|key| network[key].as_str())
                    .filter_map(|address| address.parse::<std::net::IpAddr>().ok())
                    .map(|address| address.to_string())
                    .collect(),
            })
            .collect(),
        labels: labels(value),
        limits: Limits {
            memory: positive(&host["Memory"]),
            cpus: nanos
                .map(|n| n as f64 / 1e9)
                .or_else(|| quota.map(|quota| quota as f64 / period as f64)),
            pids: positive(&host["PidsLimit"]),
        },
        environment: list(&config["Env"])
            .filter_map(Value::as_str)
            .map(|entry| {
                let name = entry.split_once('=').map_or(entry, |(name, _)| name);
                text(&Value::from(name))
            })
            .collect(),
    })
}

fn ports(value: &Value) -> Vec<Port> {
    let mut ports = Vec::new();
    for (container, bindings) in entries(value) {
        let valid = container
            .split_once('/')
            .is_some_and(|(port, kind)| number::<u16>(port).is_some() && protocol(kind));
        if !valid {
            continue;
        }
        let before = ports.len();
        for binding in list(bindings) {
            let address = binding["HostIp"].as_str().unwrap_or_default();
            let Some(port) = binding["HostPort"].as_str().and_then(number::<u16>) else {
                continue;
            };
            let host = match address.parse() {
                Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]:{port}"),
                Ok(std::net::IpAddr::V4(v4)) => format!("{v4}:{port}"),
                // Podman leaves the address of all interfaces empty.
                Err(_) => format!("0.0.0.0:{port}"),
            };
            ports.push(Port {
                host: Some(host),
                container: container.clone(),
            });
        }
        if ports.len() == before {
            ports.push(Port {
                host: None,
                container: container.clone(),
            });
        }
    }
    ports
}

/// Whether a key, label, variable or option name announces a secret. Broader
/// than needed: a masked value can still be shown on request.
fn secret_name(name: &str) -> bool {
    let mut words = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || c.is_uppercase() && lower {
            words.push(String::new());
        }
        lower = c.is_lowercase() || c.is_ascii_digit();
        if c.is_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.extend(c.to_lowercase());
        }
    }
    let joined = words.concat();
    [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "credential",
        "authorization",
        "basicauth",
        "digestauth",
        "requirepass",
        "cookie",
        "signature",
        "connectionstring",
    ]
    .iter()
    .any(|part| joined.contains(part))
        || words.iter().any(|word| {
            matches!(
                word.as_str(),
                "key"
                    | "keys"
                    | "pass"
                    | "pwd"
                    | "psk"
                    | "pin"
                    | "otp"
                    | "auth"
                    | "jwt"
                    | "dsn"
                    | "sig"
                    | "salt"
                    | "creds"
            )
        })
}

/// Values that must not appear anywhere, because engines repeat them: Podman
/// records its whole `run` command line, `-e` options included.
struct Known {
    /// Hidden inside any longer text. Longest first.
    parts: Vec<String>,
    /// Too short for that. Hidden only as a complete value.
    whole: HashSet<String>,
    /// What is left of [`SEARCH_LIMIT`]. After that, whole texts are hidden.
    left: Cell<usize>,
}

impl Known {
    fn collect(value: &Value) -> Self {
        let mut known = Self {
            parts: Vec::new(),
            whole: HashSet::new(),
            left: Cell::new(SEARCH_LIMIT),
        };
        for entry in value["Config"]["Env"].as_array().into_iter().flatten() {
            if let Some((name, value)) = entry.as_str().and_then(|e| e.split_once('=')) {
                known.add(value, if secret_name(name) { 4 } else { 8 });
            }
        }
        known.walk(value, false);
        known
            .parts
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        known.parts.dedup();
        known
    }

    fn add(&mut self, value: &str, from: usize) {
        if value.len() >= from {
            self.parts.push(value.into());
        } else if from == 4 && !value.is_empty() {
            self.whole.insert(value.into());
        }
    }

    fn walk(&mut self, value: &Value, secret: bool) {
        match value {
            Value::Object(map) => {
                for (name, value) in map {
                    self.walk(value, secret || secret_name(name));
                }
            }
            Value::Array(items) => items.iter().for_each(|item| self.walk(item, secret)),
            Value::String(text) if secret => self.add(text, 8),
            _ => {}
        }
    }

    fn mask(&self, value: &mut Value) {
        match value {
            Value::Object(map) => self.mask_map(map),
            Value::Array(items) => {
                let mut hide_next = Next::Show;
                for item in items {
                    match item {
                        Value::String(text) => hide_next = self.mask_item(text, hide_next),
                        item => {
                            self.mask(item);
                            hide_next = Next::Show;
                        }
                    }
                }
            }
            Value::String(text) => self.mask_text(text),
            _ => {}
        }
    }

    fn mask_map(&self, map: &mut Map<String, Value>) {
        for (name, value) in map {
            if name == "Env"
                && let Value::Array(entries) = value
            {
                for entry in entries {
                    *entry = match entry.as_str() {
                        Some(entry) => pair(entry).into(),
                        None => MASK.into(),
                    };
                }
            } else if secret_name(name) && !blank(value) {
                *value = MASK.into();
            } else {
                self.mask(value);
            }
        }
    }

    /// One element of a list of words, usually a command line.
    fn mask_item(&self, text: &mut String, hide: Next) -> Next {
        match hide {
            Next::Hide => {
                *text = MASK.into();
                return Next::Show;
            }
            Next::HidePair => {
                *text = pair(text);
                return Next::Show;
            }
            Next::Show => {}
        }
        if let Some((option, value)) = short_env(text) {
            if value.is_empty() {
                return Next::HidePair;
            }
            *text = format!("{option}{}", pair(value));
        } else if let Some((name, value)) = text.split_once('=') {
            if matches!(name, "--env" | "--env-merge") {
                *text = format!("{name}={}", pair(value));
            } else if secret_name(name) {
                *text = pair(text);
            }
        } else if matches!(text.as_str(), "--env" | "--env-merge") {
            return Next::HidePair;
        } else if text.starts_with('-') && secret_name(text) {
            return Next::Hide;
        }
        self.mask_text(text);
        Next::Show
    }

    fn mask_text(&self, text: &mut String) {
        if self.whole.contains(text) {
            *text = MASK.into();
            return;
        }
        // Longest first, so the ones that cannot fit are at the start.
        let fitting = self.parts.partition_point(|part| part.len() > text.len());
        for part in self.parts.iter().skip(fitting) {
            // The constant stands for the start of a search.
            let Some(left) = self.left.get().checked_sub(text.len() + 64) else {
                *text = MASK.into();
                return;
            };
            self.left.set(left);
            if text.contains(part.as_str()) {
                *text = text.replace(part.as_str(), MASK);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Show,
    Hide,
    HidePair,
}

/// `-e` and what is attached to it, also behind options without a value, as in
/// `-ite` or `-e=NAME=value`.
fn short_env(text: &str) -> Option<(&str, &str)> {
    let options = text.strip_prefix('-')?;
    let rest = options
        .trim_start_matches(['d', 'i', 't', 'P', 'q'])
        .strip_prefix('e')?;
    let value = rest.strip_prefix('=').unwrap_or(rest);
    Some((text.strip_suffix(value)?, value))
}

/// `NAME=value` without its value.
fn pair(entry: &str) -> String {
    match entry.split_once('=') {
        Some((name, _)) => format!("{name}={MASK}"),
        None => entry.into(),
    }
}

fn blank(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Podman 6.2.1, recorded and shortened, with synthetic values and paths.
    const PODMAN: &str = include_str!("fixtures/podman-inspect.json");

    fn read(value: &Value, reveal: bool) -> Inspection {
        parse(value.to_string().as_bytes(), reveal).unwrap()
    }

    /// Written by hand for Docker 29, not checked against a real Docker.
    fn docker() -> Value {
        json!({
            "Id": "a".repeat(64),
            "Created": "2026-12-25T06:11:09.123456789Z",
            "Path": "docker-entrypoint.sh",
            "Args": [
                "serve", "--api-token", "tok-in-args-1", "--db-password=pw-in-args-2",
                "--url", "postgres://app:zz-url-value@db/app", "-v"
            ],
            "State": {"Status": "exited", "ExitCode": 137,
                "Health": {"Status": "unhealthy", "Log": [{"Output": "said zz-secret-env"}]}},
            "Image": format!("sha256:{}", "b".repeat(64)),
            "Name": "/web",
            "HostConfig": {
                "RestartPolicy": {"Name": "on-failure", "MaximumRetryCount": 5},
                "Memory": 268_435_456, "NanoCpus": 1_500_000_000_i64, "PidsLimit": null,
                "LogConfig": {"Type": "splunk", "Config": {"splunk-token": "zz-splunk"}}
            },
            "Mounts": [
                {"Type": "volume", "Name": "data", "Source": "/var/lib/docker/volumes/data/_data", "Destination": "/data", "RW": true},
                {"Type": "bind", "Source": "/srv/app-home", "Destination": "/conf", "RW": false}
            ],
            "Config": {
                "Env": ["DB_PASSWORD=zz-secret-env", "MODE=zz-plain-mode", "PIN=12", "EMPTY=",
                    "DATABASE_URL=postgres://app:zz-url-value@db/app", "NOVALUE", "HOME=/srv/app-home"],
                "Image": "demo:stable",
                "Healthcheck": {"Test": ["CMD", "check", "12"], "Interval": 5_000_000_000_i64, "Retries": 2},
                "Labels": {
                    "com.docker.compose.project": "shop",
                    "traefik.http.middlewares.a.basicauth.users": "admin:zz-hash",
                    "note": "uses zz-secret-env\u{202e} and\nmore"
                }
            },
            "NetworkSettings": {
                "Ports": {"80/tcp": [{"HostIp": "0.0.0.0", "HostPort": "8080"}, {"HostIp": "::", "HostPort": "8080"}],
                    "443/tcp": null, "bad": null},
                "Networks": {"shop_default": {"IPAddress": "172.18.0.2", "GlobalIPv6Address": ""}}
            }
        })
    }

    #[test]
    fn the_summary_is_typed() {
        let summary = read(&docker(), false).summary;
        assert_eq!(
            (summary.name.as_str(), summary.state),
            ("web", State::Exited)
        );
        assert_eq!(summary.exit_code, Some(137));
        assert_eq!(summary.health, Some(Health::Unhealthy));
        assert_eq!(summary.restart, "on-failure:5");
        assert_eq!(summary.image_id.unwrap().as_str().len(), 71);
        assert_eq!(summary.limits.memory, Some(268_435_456));
        assert_eq!(summary.limits.cpus, Some(1.5));
        assert_eq!(summary.limits.pids, None);
        assert_eq!(summary.mounts[0].source, "data");
        assert!(!summary.mounts[0].read_only && summary.mounts[1].read_only);
        // Also the value of a variable, but needed here.
        assert_eq!(summary.mounts[1].source, "/srv/app-home");
        assert_eq!(summary.networks[0].addresses, ["172.18.0.2"]);
        let ports: Vec<_> = summary.ports.iter().map(|p| p.host.as_deref()).collect();
        assert_eq!(ports, [None, Some("0.0.0.0:8080"), Some("[::]:8080")]);
        assert_eq!(
            summary.environment,
            [
                "DB_PASSWORD",
                "MODE",
                "PIN",
                "EMPTY",
                "DATABASE_URL",
                "NOVALUE",
                "HOME"
            ]
        );
        assert_eq!(summary.check.unwrap().wait().as_secs(), 80);
    }

    const VALUES: [&str; 8] = [
        "zz-secret-env",
        "zz-plain-mode",
        "zz-url-value",
        "zz-splunk",
        "zz-hash",
        "tok-in-args-1",
        "pw-in-args-2",
        "\"12\"",
    ];

    #[test]
    fn values_are_masked_everywhere_until_revealed() {
        let hidden = read(&docker(), false);
        let shown = serde_json::to_string(&hidden).unwrap();
        for value in VALUES {
            assert!(!shown.contains(value), "{value} in {shown}");
            assert!(!hidden.raw.contains(value), "{value} in {}", hidden.raw);
        }
        assert!(hidden.raw.contains("DB_PASSWORD=[redacted]"));
        assert!(
            hidden
                .raw
                .contains("\"com.docker.compose.project\": \"shop\"")
        );
        assert!(hidden.raw.contains("\\u202e"));
        assert_eq!(
            hidden.summary.command[..2],
            ["docker-entrypoint.sh", "serve"]
        );
        assert_eq!(hidden.summary.command.last().unwrap(), "-v");

        let revealed = read(&docker(), true);
        for value in VALUES {
            assert!(revealed.raw.contains(value), "{value}");
        }
        let names = serde_json::to_string(&revealed.summary.environment).unwrap();
        assert!(!names.contains("zz-"));
    }

    #[test]
    fn the_recorded_command_line_of_podman_is_masked() {
        let hidden = parse(PODMAN.as_bytes(), false).unwrap();
        assert!(PODMAN.contains("\"DB_PASSWORD=synthetic-secret-1\""));
        assert!(PODMAN.contains("CreateCommand"));
        for value in ["synthetic-secret-1", "production-like", "/usr/local/sbin"] {
            assert!(
                PODMAN.contains(value) && !hidden.raw.contains(value),
                "{value}"
            );
        }
        let summary = hidden.summary;
        assert_eq!((summary.name.as_str(), summary.exit_code), ("web", None));
        assert_eq!(summary.command, ["sleep", "60"]);
        assert_eq!(summary.health, None);
        assert_eq!(summary.limits.pids, Some(2048));
        assert_eq!(summary.ports.len(), 4);
        assert_eq!(summary.labels["evil"], "a\tb[\"forged\",\"row\"]");
        assert!(
            parse(PODMAN.as_bytes(), true)
                .unwrap()
                .raw
                .contains("production-like")
        );
    }

    #[test]
    fn every_form_of_the_env_option_is_masked() {
        let raw = |words: &[&str]| {
            let mut value = docker();
            value["Config"]["Env"] = json!(["MODE=qzx7"]);
            value["Config"]["CreateCommand"] = json!([&["podman", "run"], words].concat());
            read(&value, false).raw
        };
        for words in [
            &["-e", "MODE=qzx7"][..],
            &["-eMODE=qzx7"],
            &["-e=MODE=qzx7"],
            &["-ite", "MODE=qzx7"],
            &["-dePLAIN=qzx7"],
            &["--env", "MODE=qzx7"],
            &["--env=MODE=qzx7"],
            &["--env-merge", "MODE=qzx7"],
            &["--env-merge=MODE=qzx7"],
        ] {
            let raw = raw(words);
            assert!(!raw.contains("qzx7"), "{words:?}");
            assert!(raw.contains("=[redacted]"), "{words:?}");
        }
        // Other options keep what follows them.
        for words in [&["-v", "a=b"][..], &["-ce", "a=b"], &["-exec"], &["-"]] {
            assert!(raw(words).contains(words[words.len() - 1]), "{words:?}");
        }
    }

    #[test]
    fn masking_has_a_limit_and_then_hides_whole_texts() {
        let mut value = docker();
        let env: Vec<_> = (0..40_000).map(|n| format!("V{n}=v{n:09}")).collect();
        value["Config"]["Env"] = json!(env);
        value["Config"]["Labels"] = json!({"note": format!("{}v000039999", "n".repeat(800_000))});
        assert!(value.to_string().len() <= INSPECT_LIMIT);
        let begun = std::time::Instant::now();
        let hidden = read(&value, false);
        assert!(begun.elapsed().as_secs() < 5, "{:?}", begun.elapsed());
        assert_eq!(hidden.summary.labels["note"], MASK);
        assert!(!hidden.raw.contains("v000039999"));
        // An ordinary answer stays far below the limit.
        let value: Value = serde_json::from_str(PODMAN).unwrap();
        let known = Known::collect(&value);
        known.mask(&mut value.clone());
        assert!(known.left.get() > SEARCH_LIMIT / 10 * 9);
    }

    /// Values that are parts of the mask are found in it again and again.
    #[test]
    fn masking_does_not_multiply_the_output() {
        let mut value = docker();
        let env: Vec<_> = (4..=MASK.len())
            .flat_map(|len| (0..=MASK.len() - len).map(move |at| (len, at)))
            .map(|(len, at)| format!("T{len}_{at}_TOKEN={}", &MASK[at..at + len]))
            .collect();
        value["Config"]["Env"] = json!(env);
        value["Config"]["Labels"]["note"] = json!(MASK);
        assert!(read(&value, false).raw.len() < value.to_string().len() * 10);
    }

    #[test]
    fn secret_names() {
        for name in [
            "DB_PASSWORD",
            "apiKey",
            "API_KEY",
            "--client-secret",
            "registryAuth",
            "X-Token",
            "PGPASS_PWD",
            "traefik.http.middlewares.a.basicauth.users",
        ] {
            assert!(secret_name(name), "{name}");
        }
        for name in [
            "Image",
            "org.opencontainers.image.authors",
            "com.docker.compose.config-hash",
            "Keyboard",
            "PathRestrictions",
            "Compass",
            "",
        ] {
            assert!(!secret_name(name), "{name}");
        }
    }

    #[test]
    fn bad_input_is_refused_without_a_quote() {
        for bad in ["", "null", "[]", "{}", "{\"Id\":\"hunter2\"}", "hunter2"] {
            let error = parse(bad.as_bytes(), false).err().unwrap();
            assert_eq!(format!("{error:#}"), UNEXPECTED);
        }
        assert!(parse(&vec![b' '; INSPECT_LIMIT + 1], false).is_err());
        assert!(parse("[".repeat(100_000).as_bytes(), false).is_err());
    }
}
