//! Compose projects: what `config` resolves to, and which containers belong
//! together. Environment values of a definition are never stored.
use super::{
    listing::{ComposeContainer, State, port_range, protocol},
    logline,
    values::{ComposeDir, ComposeFile, ContainerId, ImageRef, ProjectName, ServiceName},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

pub(crate) const CONFIG_LIMIT: usize = 2 * 1024 * 1024;
const UNREADABLE: &str = "Cannot read the resolved Compose definition.";
const ITEMS: usize = 1000;

/// What a review of Up shows, and nothing else of the definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Definition {
    pub project: ProjectName,
    pub services: Vec<ServicePlan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServicePlan {
    pub name: ServiceName,
    /// None for a service that is only built.
    pub image: Option<ImageRef>,
    /// Has a `build` section. Up keeps the image that exists.
    pub build: bool,
    pub mounts: Vec<PlannedMount>,
    pub ports: Vec<PublishedPort>,
    pub privileged: bool,
    pub host_network: bool,
    pub host_pid: bool,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlannedMount {
    pub kind: String,
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PublishedPort {
    /// None is every address of the machine.
    pub address: Option<String>,
    /// None lets the engine choose one.
    pub port: Option<String>,
    pub target: u16,
    pub protocol: String,
}

impl ServicePlan {
    /// The settings that weaken the isolation of the host, in words.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.privileged {
            warnings.push("Runs privileged, with full control of the machine".into());
        }
        if self.host_network {
            warnings.push("Uses the network of the machine".into());
        }
        if self.host_pid {
            warnings.push("Sees all processes of the machine".into());
        }
        if !self.capabilities.is_empty() {
            warnings.push(format!(
                "Added capabilities: {}",
                self.capabilities.join(", ")
            ));
        }
        warnings
    }
}

#[derive(Deserialize)]
struct RawConfig {
    name: String,
    #[serde(default)]
    services: BTreeMap<String, RawService>,
}
#[derive(Deserialize)]
struct RawService {
    image: Option<String>,
    build: Option<IgnoredAny>,
    #[serde(default)]
    volumes: Option<Vec<RawMount>>,
    #[serde(default)]
    ports: Option<Vec<RawPort>>,
    #[serde(default)]
    privileged: Option<bool>,
    network_mode: Option<String>,
    pid: Option<String>,
    #[serde(default)]
    cap_add: Option<Vec<String>>,
}
#[derive(Deserialize)]
struct RawMount {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    source: String,
    target: String,
    #[serde(default)]
    read_only: bool,
}
#[derive(Deserialize)]
struct RawPort {
    host_ip: Option<String>,
    published: Option<Published>,
    target: u16,
    #[serde(default = "tcp")]
    protocol: String,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Published {
    Text(String),
    Number(u16),
}
fn tcp() -> String {
    "tcp".into()
}

/// Reads `compose config --format json`. A review must not leave anything out,
/// so one part that is not understood refuses the whole definition.
pub(crate) fn definition(output: &[u8]) -> Result<Definition> {
    ensure!(
        output.len() <= CONFIG_LIMIT,
        "The resolved Compose definition is larger than 2 MiB."
    );
    // The parser's own message can quote a value.
    let raw: RawConfig = serde_json::from_slice(output).ok().context(UNREADABLE)?;
    let services = raw.services.into_iter().map(|(name, raw)| plan(&name, raw));
    Ok(Definition {
        project: ProjectName::parse(&raw.name)?,
        services: services.collect::<Option<_>>().context(UNREADABLE)?,
    })
}

fn plain(text: String) -> Option<String> {
    (text.len() <= 4096 && !text.chars().any(|c| c.is_control() || logline::bidi(c)))
        .then_some(text)
}

fn plan(name: &str, raw: RawService) -> Option<ServicePlan> {
    let volumes = raw.volumes.unwrap_or_default();
    let ports = raw.ports.unwrap_or_default();
    let capabilities = raw.cap_add.unwrap_or_default();
    if volumes.len() > ITEMS || ports.len() > ITEMS || capabilities.len() > ITEMS {
        return None;
    }
    let capability = |name: &String| {
        !name.is_empty()
            && name.len() <= 64
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    if !capabilities.iter().all(capability) {
        return None;
    }
    Some(ServicePlan {
        name: ServiceName::parse(name).ok()?,
        image: match raw.image {
            Some(image) => Some(ImageRef::parse(&image).ok()?),
            None => None,
        },
        build: raw.build.is_some(),
        mounts: volumes
            .into_iter()
            .map(|mount| {
                let known = matches!(
                    mount.kind.as_str(),
                    "volume" | "bind" | "tmpfs" | "npipe" | "cluster" | "image"
                );
                Some(PlannedMount {
                    kind: known.then_some(mount.kind)?,
                    source: plain(mount.source)?,
                    target: plain(mount.target)?,
                    read_only: mount.read_only,
                })
            })
            .collect::<Option<_>>()?,
        ports: ports.into_iter().map(published).collect::<Option<_>>()?,
        privileged: raw.privileged.unwrap_or_default(),
        host_network: raw.network_mode.as_deref() == Some("host"),
        host_pid: raw.pid.as_deref() == Some("host"),
        capabilities,
    })
}

fn published(raw: RawPort) -> Option<PublishedPort> {
    let address = match raw.host_ip.filter(|ip| !ip.is_empty()) {
        Some(ip) => Some(ip.parse::<std::net::IpAddr>().ok()?.to_string()),
        None => None,
    };
    let port = match raw.published {
        Some(Published::Number(0)) | None => None,
        Some(Published::Number(port)) => Some(port.to_string()),
        Some(Published::Text(text)) if text.is_empty() || text == "0" => None,
        Some(Published::Text(text)) => Some(port_range(&text).then_some(text)?),
    };
    Some(PublishedPort {
        address,
        port,
        target: raw.target,
        protocol: protocol(&raw.protocol).then_some(raw.protocol)?,
    })
}

/// Why the reviewed update cannot handle a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Reason {
    #[serde(rename = "one-off")]
    OneOff,
    #[serde(rename = "multi-file")]
    MultiFile,
    #[serde(rename = "file not found on this machine")]
    NoFile,
    #[serde(rename = "replicated")]
    Replicated,
    #[serde(rename = "digest-pinned")]
    Pinned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StackRow {
    pub project: ProjectName,
    /// None or empty if no label says so or the containers disagree. Up needs
    /// both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<ComposeDir>,
    pub files: Vec<ComposeFile>,
    pub running: usize,
    pub total: usize,
    pub services: Vec<StackService>,
    /// Remembered on this device, so that Forget can be offered.
    pub saved: bool,
    /// The files are known and there, so that Up can be offered.
    pub up: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StackService {
    pub name: ServiceName,
    /// The followed tag, if a reviewed update pinned the service.
    pub image: ImageRef,
    pub containers: Vec<ContainerId>,
    pub running: usize,
    /// The one Compose file of the reviewed update.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<ComposeFile>,
    /// None if the reviewed update can handle it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

/// Projects and services by name. `exists` tells whether a Compose file is on
/// the target. Nothing is left out.
pub(crate) fn group(
    containers: &[ComposeContainer],
    exists: impl Fn(&ComposeFile) -> bool,
) -> Vec<StackRow> {
    let mut projects: BTreeMap<&ProjectName, Vec<&ComposeContainer>> = BTreeMap::new();
    for container in containers {
        projects
            .entry(&container.project)
            .or_default()
            .push(container);
    }
    let row = |(project, members): (&ProjectName, Vec<&ComposeContainer>)| {
        // One-off containers sort behind the service they came from.
        let mut services: BTreeMap<_, Vec<&ComposeContainer>> = BTreeMap::new();
        for &member in &members {
            let key = (&member.service, member.one_off);
            services.entry(key).or_default().push(member);
        }
        let (directory, files) = agreed(&members);
        StackRow {
            project: project.clone(),
            directory,
            files,
            running: running(&members),
            total: members.len(),
            services: services
                .into_iter()
                .filter_map(|((name, _), members)| service(name, &members, &exists))
                .collect(),
            saved: false,
            up: false,
        }
    };
    projects.into_iter().map(row).collect()
}

fn running(members: &[&ComposeContainer]) -> usize {
    let running = |member: &&&ComposeContainer| member.state == State::Running;
    members.iter().filter(running).count()
}

/// A project label can also come from a foreign image, so the files count only
/// if all containers name the same ones.
fn agreed(members: &[&ComposeContainer]) -> (Option<ComposeDir>, Vec<ComposeFile>) {
    let mut lasting = members.iter().filter(|member| !member.one_off);
    let Some(first) = lasting.next().or(members.first()) else {
        return (None, Vec::new());
    };
    if lasting.all(|m| m.directory == first.directory && m.files == first.files) {
        (first.directory.clone(), first.files.clone())
    } else {
        (None, Vec::new())
    }
}

fn service(
    name: &ServiceName,
    members: &[&ComposeContainer],
    exists: &impl Fn(&ComposeFile) -> bool,
) -> Option<StackService> {
    let first = members.first()?;
    let image = first.track.as_ref().unwrap_or(&first.image);
    let reason = if first.one_off {
        Some(Reason::OneOff)
    } else if members.iter().any(|member| member.files.len() > 1) {
        Some(Reason::MultiFile)
    } else if !members
        .iter()
        .all(|member| member.files.first().is_some_and(exists))
    {
        Some(Reason::NoFile)
    } else if members.len() > 1 {
        Some(Reason::Replicated)
    } else if image.as_str().contains('@') {
        Some(Reason::Pinned)
    } else {
        None
    };
    Some(StackService {
        name: name.clone(),
        image: image.clone(),
        containers: members.iter().map(|member| member.id.clone()).collect(),
        running: running(members),
        file: (first.files.len() == 1).then(|| first.files[0].clone()),
        reason,
    })
}

/// A container's health check, with Docker's defaults for what is not set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HealthCheck {
    pub start_period: Duration,
    pub interval: Duration,
    pub timeout: Duration,
    pub retries: u32,
}

impl HealthCheck {
    /// `Config.Healthcheck` of an inspected container. None if it has no check.
    pub fn parse(value: &Value) -> Option<Self> {
        let test = value["Test"].as_array()?;
        let kind = test.first()?.as_str()?;
        if kind == "NONE" {
            return None;
        }
        let nanos = |key: &str, default: u64| {
            let set = value[key].as_u64().filter(|&n| n > 0);
            set.map_or(Duration::from_secs(default), Duration::from_nanos)
        };
        Some(Self {
            start_period: nanos("StartPeriod", 0),
            interval: nanos("Interval", 30),
            timeout: nanos("Timeout", 30),
            retries: match value["Retries"].as_u64() {
                Some(n @ 1..) => u32::try_from(n).unwrap_or(u32::MAX),
                _ => 3,
            },
        })
    }

    /// How long an update waits for the service to become healthy.
    pub fn wait(&self) -> Duration {
        let checks = self
            .interval
            .saturating_add(self.timeout)
            .saturating_mul(self.retries);
        self.start_period
            .saturating_add(checks)
            .saturating_add(Duration::from_secs(10))
            .clamp(MIN_WAIT, MAX_WAIT)
    }
}

/// Also the wait for a service without a health check.
pub(crate) const MIN_WAIT: Duration = Duration::from_secs(60);
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(600);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Written by hand after the output of Compose 2, not checked against it.
    fn config() -> Value {
        json!({
            "name": "shop",
            "services": {
                "web": {
                    "image": "demo:stable",
                    "command": ["serve", "--token", "zz-command-value"],
                    "environment": {"DB_PASSWORD": "zz-env-value", "EMPTY": null},
                    "labels": {"note": "zz-label-value"},
                    "networks": {"default": null},
                    "ports": [
                        {"mode": "ingress", "target": 80, "published": "8080", "protocol": "tcp"},
                        {"mode": "ingress", "host_ip": "127.0.0.1", "target": 53, "published": 5353, "protocol": "udp"},
                        {"mode": "ingress", "target": 81, "protocol": "tcp"}
                    ],
                    "volumes": [
                        {"type": "volume", "source": "data", "target": "/data", "volume": {}},
                        {"type": "bind", "source": "/srv/conf", "target": "/conf", "read_only": true, "bind": {"create_host_path": true}}
                    ]
                },
                "agent": {
                    "build": {"context": "/srv", "args": {"KEY": "zz-build-value"}},
                    "privileged": true, "network_mode": "host", "pid": "host",
                    "cap_add": ["NET_ADMIN", "SYS_PTRACE"]
                }
            },
            "secrets": {"s": {"environment": "zz-secret-value"}}
        })
    }

    fn read(value: &Value) -> Result<Definition> {
        definition(value.to_string().as_bytes())
    }

    #[test]
    fn a_definition_keeps_only_what_the_review_shows() {
        let definition = read(&config()).unwrap();
        assert_eq!(definition.project.as_str(), "shop");
        let [agent, web] = definition.services.as_slice() else {
            panic!("two services");
        };
        assert_eq!(web.image.as_ref().unwrap().as_str(), "demo:stable");
        assert_eq!(web.ports[0].port.as_deref(), Some("8080"));
        assert_eq!(web.ports[1].address.as_deref(), Some("127.0.0.1"));
        assert_eq!(web.ports[1].port.as_deref(), Some("5353"));
        assert_eq!(web.ports[2].port, None);
        assert!(web.mounts[1].read_only && !web.mounts[0].read_only);
        assert!(web.warnings().is_empty() && !web.build);
        assert!(agent.build && agent.image.is_none());
        let warnings = agent.warnings();
        assert_eq!(warnings.len(), 4);
        assert!(warnings[3].ends_with("NET_ADMIN, SYS_PTRACE"));

        let everything = format!(
            "{definition:?}{}",
            serde_json::to_string(&definition).unwrap()
        );
        assert!(!everything.contains("zz-"), "{everything}");
        assert!(!everything.contains("DB_PASSWORD"));
    }

    #[test]
    fn a_definition_that_is_not_understood_is_refused_without_a_quote() {
        let with = |key: &str, value: Value| {
            let mut config = config();
            config["services"]["web"][key] = value;
            config
        };
        for bad in [
            json!("zz-value"),
            json!({"name": "shop", "services": {"web": "zz-value"}}),
            json!({"name": "shop", "services": {"--web": {}}}),
            with("privileged", json!("zz-value")),
            with("image", json!("zz value")),
            with("ports", json!(["8080:80"])),
            with("ports", json!([{"target": 80, "published": "zz"}])),
            with("ports", json!([{"target": 80, "host_ip": "zz"}])),
            with("volumes", json!([{"type": "zz", "target": "/x"}])),
            with("volumes", json!([{"type": "bind", "target": "/x\u{202e}"}])),
            with("cap_add", json!(["zz value"])),
            with("cap_add", json!("ALL")),
        ] {
            let error = format!("{:?}", read(&bad).unwrap_err());
            assert!(!error.contains("zz"), "{error}");
        }
        assert!(definition(&vec![b' '; CONFIG_LIMIT + 1]).is_err());
    }

    fn member(n: u8, project: &str, service: &str) -> ComposeContainer {
        ComposeContainer {
            id: ContainerId::parse(&format!("{n:064x}")).unwrap(),
            image: ImageRef::parse("demo:v1").unwrap(),
            state: State::Running,
            project: ProjectName::parse(project).unwrap(),
            service: ServiceName::parse(service).unwrap(),
            directory: Some(ComposeDir::parse("/srv/shop").unwrap()),
            files: vec![ComposeFile::parse("/srv/shop/compose.yml").unwrap()],
            one_off: false,
            number: Some(1),
            track: None,
        }
    }

    #[test]
    fn projects_show_every_service_with_its_reason() {
        let other = ComposeFile::parse("/srv/shop/gone.yml").unwrap();
        let mut all = vec![
            member(1, "shop", "web"),
            member(2, "shop", "worker"),
            member(3, "shop", "worker"),
            member(4, "shop", "web"),
            member(5, "shop", "pinned"),
            member(6, "shop", "tracked"),
            member(7, "multi", "web"),
            member(8, "lost", "web"),
        ];
        all[2].state = State::Exited;
        all[3].one_off = true;
        all[3].files.clear();
        let digest = format!("demo@sha256:{}", "a".repeat(64));
        all[4].image = ImageRef::parse(&digest).unwrap();
        all[5].image = all[4].image.clone();
        all[5].track = Some(ImageRef::parse("demo:stable").unwrap());
        all[6].files.push(other.clone());
        all[7].files = vec![other.clone()];
        let stacks = group(&all, |file| *file != other);
        let names: Vec<_> = stacks.iter().map(|s| s.project.as_str()).collect();
        assert_eq!(names, ["lost", "multi", "shop"]);
        let shop = &stacks[2];
        assert_eq!((shop.running, shop.total, shop.files.len()), (5, 6, 1));
        let services: Vec<_> = shop
            .services
            .iter()
            .map(|s| (s.name.as_str(), s.containers.len(), s.reason))
            .collect();
        assert_eq!(
            services,
            [
                ("pinned", 1, Some(Reason::Pinned)),
                ("tracked", 1, None),
                ("web", 1, None),
                ("web", 1, Some(Reason::OneOff)),
                ("worker", 2, Some(Reason::Replicated)),
            ]
        );
        assert_eq!(shop.services[1].image.as_str(), "demo:stable");
        assert_eq!(stacks[0].services[0].reason, Some(Reason::NoFile));
        assert_eq!(stacks[1].services[0].reason, Some(Reason::MultiFile));
        let json = serde_json::to_value(&stacks[0]).unwrap();
        assert_eq!(
            json["services"][0]["reason"],
            "file not found on this machine"
        );
    }

    #[test]
    fn a_foreign_container_makes_the_files_unknown() {
        let mut all = vec![member(1, "shop", "web"), member(2, "shop", "evil")];
        all[1].files = vec![ComposeFile::parse("/tmp/evil.yml").unwrap()];
        let stacks = group(&all, |_| true);
        assert_eq!(
            (stacks[0].directory.as_ref(), stacks[0].files.len()),
            (None, 0)
        );
        assert_eq!(stacks[0].services.len(), 2);
        assert!(group(&[], |_| true).is_empty());
    }

    #[test]
    fn the_health_wait_follows_the_check() {
        let wait = |value: Value| HealthCheck::parse(&value).unwrap().wait().as_secs();
        let second = 1_000_000_000_u64;
        let test = json!(["CMD", "true"]);
        // 0 + (30 + 30) * 3 + 10
        assert_eq!(wait(json!({"Test": test})), 190);
        assert_eq!(
            wait(
                json!({"Test": test, "StartPeriod": 20 * second, "Interval": 10 * second, "Timeout": 5 * second, "Retries": 4})
            ),
            90
        );
        assert_eq!(
            wait(json!({"Test": test, "Interval": second, "Timeout": second, "Retries": 1})),
            60
        );
        assert_eq!(
            wait(json!({"Test": test, "Interval": u64::MAX, "Retries": u64::MAX})),
            600
        );
        assert!(HealthCheck::parse(&json!({"Test": ["NONE"]})).is_none());
        assert!(HealthCheck::parse(&Value::Null).is_none());
    }
}
