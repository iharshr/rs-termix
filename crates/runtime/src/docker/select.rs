//! Which engine a target uses. The result is passed explicitly on every
//! command, so a later change of a context or variable cannot move an action.
use super::{
    guard::quote,
    listing::{self, ContainerRow, Listing, containers_template},
    values::{BAD_ENDPOINT, ContextName, EngineEndpoint, SSH_ENDPOINT},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum DockerEngine {
    /// What `docker` does in that account's shell.
    Auto,
    Context {
        name: String,
    },
    /// An absolute path from the fixed list of discovery, or its address.
    Socket {
        path: String,
    },
}

/// Of the CLI, which decides flags and templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Flavor {
    Docker,
    Podman,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EngineInfo {
    pub label: String,
    pub flavor: Flavor,
    pub endpoint: String,
    pub version: String,
    pub rootless: bool,
    pub compose: Option<bool>,
    pub buildx: Option<bool>,
    #[serde(skip)]
    pub flags: Vec<String>,
}

/// Where a Docker CLI has to look, before the endpoint of a context is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Address(EngineEndpoint),
    /// None is the current context.
    Context(Option<ContextName>),
}

/// An engine whose endpoint was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    /// None if the engine is given by its address.
    pub context: Option<ContextName>,
    pub endpoint: EngineEndpoint,
    pub tls: bool,
}

impl Resolved {
    /// For [`Origin::Address`]. `tls_verify` and `tls` are `DOCKER_TLS_VERIFY`
    /// and `DOCKER_TLS` of the commands that follow: any text turns TLS on.
    pub fn address(endpoint: EngineEndpoint, tls_verify: Option<&str>, tls: Option<&str>) -> Self {
        Self {
            context: None,
            endpoint,
            tls: set(tls_verify).or(set(tls)).is_some(),
        }
    }
}

fn set(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn socket(path: &str) -> Result<EngineEndpoint> {
    if path.contains("://") {
        EngineEndpoint::parse(path)
    } else {
        EngineEndpoint::parse(&format!("unix://{path}"))
    }
}

impl DockerEngine {
    /// Only what the engine list showed can be chosen.
    pub fn listed(&self, contexts: &[ContextName], sockets: &[String]) -> bool {
        match self {
            Self::Auto => true,
            Self::Context { name } => contexts.iter().any(|known| known.as_str() == name),
            Self::Socket { path } => sockets.contains(path) && socket(path).is_ok(),
        }
    }

    /// For a Docker CLI on this device, from the application's environment.
    pub fn origin(
        &self,
        docker_host: Option<&str>,
        docker_context: Option<&str>,
    ) -> Result<Origin> {
        Ok(match self {
            Self::Auto => match (set(docker_host), set(docker_context)) {
                (Some(host), _) => Origin::Address(EngineEndpoint::parse(host)?),
                (None, name) => Origin::Context(name.map(ContextName::parse).transpose()?),
            },
            Self::Context { name } => Origin::Context(Some(ContextName::parse(name)?)),
            Self::Socket { path } => Origin::Address(socket(path)?),
        })
    }
}

macro_rules! context_template {
    () => {
        "{{.Name}} {{if .TLSMaterial}}tls{{else}}plain{{end}} {{.Endpoints.docker.Host}}"
    };
}
macro_rules! version_template {
    () => {
        "[{{json .Server.Version}}{{range .Server.Components}},{{json .Name}}{{end}}]"
    };
}
macro_rules! podman_template {
    () => {
        "[{{json .Host.ServiceIsRemote}},{{json .Host.Security.Rootless}},{{json .Version.Version}},{{json .Host.RemoteSocket.Path}}]"
    };
}
macro_rules! podman_connection_template {
    () => {
        "{{if .Default}}{{.URI}}{{end}}"
    };
}
// Only a client that runs containers itself has this option. The help of a
// remote one, whatever made it remote, leaves it out. Podman 6.2.1, observed.
macro_rules! podman_local_option {
    () => {
        "--cgroup-manager"
    };
}
/// `context inspect --format`. The address is last and a context name has no
/// space, so the fields cannot run into each other.
pub(crate) const CONTEXT: &str = context_template!();
/// `version --format`
pub(crate) const VERSION: &str = version_template!();
/// `podman info --format`. A remote client connects for it, normally over SSH:
/// only after [`podman_host`] and [`podman_local`].
pub(crate) const PODMAN: &str = podman_template!();
/// `podman system connection list --format`, which does not connect.
pub(crate) const PODMAN_CONNECTION: &str = podman_connection_template!();

/// The checked address of a Podman CLI on this device, from `CONTAINER_HOST` and
/// `CONTAINER_CONNECTION`. With None, [`podman_local`] has to decide.
pub(crate) fn podman_host(
    container_host: Option<&str>,
    container_connection: Option<&str>,
) -> Result<Option<EngineEndpoint>> {
    ensure!(set(container_connection).is_none(), BAD_ENDPOINT);
    set(container_host).map(EngineEndpoint::parse).transpose()
}

/// Whether Podman runs containers itself, from `podman --help`, which does not
/// connect. If not, no command that connects may run, and
/// [`podman_refusal`] has the message.
pub(crate) fn podman_local(help: &str) -> bool {
    help.contains(podman_local_option!())
}

/// The message for a remote client, from what [`PODMAN_CONNECTION`] printed.
pub(crate) fn podman_refusal(connection: &str) -> &'static str {
    // On macOS and Windows `podman machine` connects to its own machine over
    // SSH, which is refused like any other. Its API socket works.
    let machine = cfg!(any(target_os = "macos", windows))
        && ["@127.0.0.1", "@localhost"]
            .iter()
            .any(|at| connection.contains(at));
    if machine {
        "Podman reaches its machine over SSH, which rs-termix does not open. Set CONTAINER_HOST to the machine's API socket (see podman machine inspect), or use the docker CLI with it."
    } else if connection.contains("ssh://") {
        SSH_ENDPOINT
    } else {
        BAD_ENDPOINT
    }
}

/// Reads what [`CONTEXT`] printed. The inspect itself MUST run without
/// `DOCKER_HOST`, or `default` reports that address as its own. `docker_host` is
/// `DOCKER_HOST` of the commands that follow: it would replace the endpoint of
/// `default`, so that context is then given by its address.
pub(crate) fn context(text: &str, docker_host: Option<&str>) -> Result<Resolved> {
    let mut fields = text.trim_end_matches(['\r', '\n']).splitn(3, ' ');
    let mut next = || fields.next().context(BAD_ENDPOINT);
    let (name, tls, endpoint) = (next()?, next()?, next()?);
    let name = ContextName::parse(name)?;
    let shadowed = name.as_str() == "default" && set(docker_host).is_some();
    Ok(Resolved {
        endpoint: EngineEndpoint::parse(endpoint)?,
        context: (!shadowed).then_some(name),
        tls: tls == "tls",
    })
}

fn version_ok(version: &str) -> bool {
    (1..=64).contains(&version.len())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+~-".contains(&b))
}

const NO_VERSION: &str = "The engine did not report its version.";

impl EngineInfo {
    /// `version` is what [`VERSION`] printed.
    pub fn docker(engine: &Resolved, version: &str) -> Result<Self> {
        let reported: Vec<String> = serde_json::from_str(version.trim())
            .ok()
            .context(NO_VERSION)?;
        let (version, components) = reported.split_first().context(NO_VERSION)?;
        ensure!(version_ok(version), NO_VERSION);
        let endpoint = engine.endpoint.as_str();
        let (label, flags) = match &engine.context {
            Some(name) if name.as_str() == "default" => ("Docker".into(), ["--context", "default"]),
            Some(name) => (
                format!("Docker ({})", name.as_str()),
                ["--context", name.as_str()],
            ),
            None => (format!("Docker ({endpoint})"), ["--host", endpoint]),
        };
        Ok(Self {
            label,
            flavor: Flavor::Docker,
            endpoint: endpoint.into(),
            version: version.clone(),
            rootless: components.iter().any(|name| name == "rootlesskit")
                || endpoint.starts_with("unix:///run/user/"),
            compose: None,
            buildx: None,
            flags: flags.map(str::to_owned).into(),
        })
    }

    /// `info` is what [`PODMAN`] printed, `container_host` is `CONTAINER_HOST`.
    /// Too late to stop a connection: see [`podman_local`].
    pub fn podman(info: &str, container_host: Option<&str>) -> Result<Self> {
        let (remote, rootless, version, path): (bool, bool, String, String) =
            serde_json::from_str(info.trim()).ok().context(NO_VERSION)?;
        ensure!(version_ok(&version), NO_VERSION);
        let endpoint = match set(container_host) {
            Some(host) => EngineEndpoint::parse(host)?,
            None => {
                // The connection of a remote client is not known here, and is
                // normally SSH.
                ensure!(!remote, BAD_ENDPOINT);
                socket(&path)?
            }
        };
        Ok(Self {
            label: "Podman".into(),
            flavor: Flavor::Podman,
            endpoint: endpoint.as_str().into(),
            version,
            rootless,
            compose: None,
            buildx: None,
            flags: Vec::new(),
        })
    }

    /// The header then shows "Unencrypted connection".
    pub fn unencrypted(&self, tls: bool) -> bool {
        self.endpoint.starts_with("tcp://") && !tls
    }

    /// Whether an approval still acts on the engine that was reviewed.
    pub fn same_engine(&self, reviewed: &Self) -> bool {
        self.endpoint == reviewed.endpoint && self.flavor == reviewed.flavor
    }
}

/// For an approval that resolves to another engine than its review.
pub(crate) const ENGINE_CHANGED: &str = "The Docker engine changed. Review the action again.";

const MARKER: &str = ":rs-termix-engine";
const SSH_EXIT: i32 = 90;
const BAD_EXIT: i32 = 91;

/// Defines `check`, the rules of [`EngineEndpoint`] in shell. In the C locale,
/// a byte of a letter outside ASCII is in none of the ranges. Quoted characters
/// stay outside of brackets, where BusyBox reads them differently.
macro_rules! check {
    () => {
        concat!(
            "check() { case $1 in [Ss][Ss][Hh]://*) exit 90;; ",
            "*[[:cntrl:]]*|*/../*|*/..) exit 91;; ",
            "unix:///?*|npipe:///?*) case $1 in ",
            "*'\"'*|*\"'\"*|*'`'*|*\"!\"*|*\"#\"*|*\"$\"*|*\"&\"*|*\"(\"*|*\")\"*|*\"*\"*|",
            "*\";\"*|*\"<\"*|*\">\"*|*\"?\"*|*[[-^]*|*[{-}]*) exit 91;; esac;; ",
            "tcp://?*:?*) p=${1##*:}; a=${1#tcp://}; a=${a%:*}; ",
            "case $p in 0*|*[!0-9]*|??????*) exit 91;; esac; ",
            "[ \"$p\" -le 65535 ] || exit 91; ",
            "case $a in \"[\"*:*:*\"]\") a=${a#?}; a=${a%?}; ",
            "case $a in *[!0-9A-Fa-f:.]*|*:::*) exit 91;; esac;; ",
            "*[!A-Za-z0-9._-]*|.*|*.|*..*|-*|*-|*.-*|*-.*) exit 91;; esac;; ",
            "*) exit 91;; esac; }; ",
        )
    };
}

/// Resolves the endpoint, checks it before any command uses it, and lists the
/// containers. `$1` is `auto`, `context` or `socket`, `$2` the name or address.
/// One line without a double backslash or one before a quote, so that every
/// POSIX login shell and fish pass it on.
pub(crate) const FIRST_PAINT: &str = concat!(
    "LC_ALL=C; export LC_ALL; k=$1; v=$2; c=; t=plain; u=; ",
    check!(),
    "if command -v docker >/dev/null 2>&1; then d=docker; ",
    "case $(docker --version 2>/dev/null) in podman*) f=podman;; *) f=docker;; esac; ",
    "elif command -v podman >/dev/null 2>&1; then d=podman; f=podman; ",
    "else echo \"docker: not found\" >&2; exit 127; fi; ",
    "if [ $f = docker ]; then h=${DOCKER_HOST-}; ",
    "if [ \"$k\" = socket ]; then u=$v; ",
    "elif [ \"$k\" = auto ] && [ -n \"$h\" ]; then u=$h; k=socket; ",
    "case ${DOCKER_TLS_VERIFY-}${DOCKER_TLS-} in ?*) t=tls;; esac; ",
    "else unset DOCKER_HOST; if [ \"$k\" = context ]; then set -- \"$v\"; else set --; fi; ",
    "r=$(docker context inspect --format '",
    context_template!(),
    "' \"$@\") || exit; ",
    "c=${r%% *}; r=${r#* }; t=${r%% *}; u=${r#* }; ",
    "case $c in \"\"|[!A-Za-z0-9]*|*[!A-Za-z0-9_.-]*) exit 91;; esac; ",
    "if [ \"$c\" = default ] && [ -n \"$h\" ]; then c=; fi; fi; ",
    "check \"$u\"; ",
    "if [ -n \"$c\" ]; then set -- --context \"$c\"; else set -- --host \"$u\"; fi; ",
    "n=$(docker \"$@\" version --format '",
    version_template!(),
    "') || exit; ",
    "else [ \"$k\" = auto ] && [ -z \"${CONTAINER_CONNECTION-}\" ] || exit 91; ",
    "u=${CONTAINER_HOST-}; if [ -n \"$u\" ]; then check \"$u\"; ",
    "else case $($d --help 2>/dev/null) in *",
    podman_local_option!(),
    "*) ;; *) case $($d system connection list --format '",
    podman_connection_template!(),
    "' 2>/dev/null) in *ssh://*) exit 90;; esac; exit 91;; esac; fi; ",
    "n=$($d info --format '",
    podman_template!(),
    "') || exit; ",
    "case $n in \"[true\"*) [ -n \"$u\" ] || exit 91;; esac; ",
    "set --; fi; ",
    "printf \"%s\\n\" :rs-termix-engine \"$d\" \"$f\" \"$c\" \"$t\" \"$u\" \"$n\"; ",
    "exec $d \"$@\" container ls --all --no-trunc --format '",
    containers_template!(),
    "'",
);

/// The first command for a target without a known engine.
pub(crate) fn first_paint(choice: &DockerEngine) -> Result<String> {
    let (kind, value) = match choice.origin(None, None)? {
        Origin::Address(endpoint) => ("socket", endpoint.as_str().to_owned()),
        Origin::Context(Some(name)) => ("context", name.as_str().to_owned()),
        Origin::Context(None) => ("auto", String::new()),
    };
    Ok(format!(
        "exec /bin/sh -c {} sh {kind} {}",
        quote(FIRST_PAINT),
        quote(&value)
    ))
}

/// The message for an exit code of the script's own. Any other failure is the
/// CLI's and goes through `failure::classify`.
pub(crate) fn refusal(exit: Option<i32>) -> Option<&'static str> {
    match exit? {
        SSH_EXIT => Some(SSH_ENDPOINT),
        BAD_EXIT => Some(BAD_ENDPOINT),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) struct FirstPaint {
    pub info: EngineInfo,
    /// `docker` or `podman`, to run from now on.
    pub program: &'static str,
    pub unencrypted: bool,
    /// The script lists them in the same call. Only tests read them so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub containers: Listing<ContainerRow>,
}

/// Every address is checked again, by the full rule.
pub(crate) fn parse_first_paint(output: &str) -> Result<FirstPaint> {
    const UNEXPECTED: &str = "Unexpected answer from the Docker engine.";
    // A login shell can print text of its own first.
    let mut rest = output;
    loop {
        let (line, after) = rest.split_once('\n').context(UNEXPECTED)?;
        rest = after;
        if line == MARKER {
            break;
        }
    }
    let mut line = || {
        let (line, after) = rest.split_once('\n').context(UNEXPECTED)?;
        rest = after;
        anyhow::Ok(line)
    };
    let (program, flavor, name) = (line()?, line()?, line()?);
    let (tls, endpoint, version) = (line()? == "tls", line()?, line()?);
    let info = match flavor {
        "docker" => {
            let engine = Resolved {
                context: set(Some(name)).map(ContextName::parse).transpose()?,
                endpoint: EngineEndpoint::parse(endpoint)?,
                tls,
            };
            EngineInfo::docker(&engine, version)?
        }
        "podman" => EngineInfo::podman(version, Some(endpoint))?,
        _ => anyhow::bail!(UNEXPECTED),
    };
    Ok(FirstPaint {
        program: match program {
            "docker" => "docker",
            "podman" => "podman",
            _ => anyhow::bail!(UNEXPECTED),
        },
        unencrypted: info.unencrypted(tls),
        info,
        containers: listing::containers(rest).shown(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "[\"29.1.0\",\"Engine\",\"containerd\",\"runc\",\"docker-init\"]\n";

    /// Podman 6.2.1, recorded and shortened.
    const PODMAN_HELP: &str = "Options:
      --cgroup-manager string       Cgroup manager to use
  -r, --remote                      Access remote Podman service
";
    const PODMAN_REMOTE_HELP: &str = "Options:
  -c, --connection string    Connection to use for remote Podman service
";

    fn auto(host: Option<&str>, context: Option<&str>) -> Result<Origin> {
        DockerEngine::Auto.origin(host, context)
    }

    #[test]
    fn auto_follows_the_order_of_the_cli() {
        let address = |text| Origin::Address(EngineEndpoint::parse(text).unwrap());
        let named = |text| Origin::Context(Some(ContextName::parse(text).unwrap()));
        let host = "tcp://192.0.2.4:2375";
        assert_eq!(auto(Some(host), Some("build")).unwrap(), address(host));
        assert_eq!(auto(Some(""), Some("build")).unwrap(), named("build"));
        assert_eq!(auto(None, None).unwrap(), Origin::Context(None));
        assert_eq!(auto(None, Some("")).unwrap(), Origin::Context(None));
        for (host, text) in [
            ("ssh://demo@example", SSH_ENDPOINT),
            ("fd://", BAD_ENDPOINT),
            ("example:2375", BAD_ENDPOINT),
        ] {
            assert_eq!(auto(Some(host), None).unwrap_err().to_string(), text);
        }
        assert!(auto(None, Some("--host")).is_err());
    }

    #[test]
    fn only_listed_engines_can_be_chosen() {
        let contexts = [ContextName::parse("rootless").unwrap()];
        let sockets = ["/run/user/1000/docker.sock".to_owned()];
        let choice = |json: &str| {
            let choice: DockerEngine = serde_json::from_str(json).unwrap();
            choice.listed(&contexts, &sockets)
        };
        assert!(choice(r#"{"kind":"auto"}"#));
        assert!(choice(r#"{"kind":"context","name":"rootless"}"#));
        assert!(!choice(r#"{"kind":"context","name":"other"}"#));
        assert!(choice(
            r#"{"kind":"socket","path":"/run/user/1000/docker.sock"}"#
        ));
        assert!(!choice(r#"{"kind":"socket","path":"/tmp/evil.sock"}"#));
    }

    #[test]
    fn docker_gets_exactly_one_engine_flag() {
        let info = |line: &str, host| {
            let engine = context(line, host).unwrap();
            EngineInfo::docker(&engine, V).unwrap()
        };
        let default = "default plain unix:///var/run/docker.sock\n";
        let engine = info(default, None);
        assert_eq!(engine.flags, ["--context", "default"]);
        assert_eq!((engine.label.as_str(), engine.rootless), ("Docker", false));
        assert_eq!(engine.version, "29.1.0");
        // DOCKER_HOST would redirect `--context default`.
        let shadowed = info(default, Some("ssh://elsewhere"));
        assert_eq!(shadowed.flags, ["--host", "unix:///var/run/docker.sock"]);
        let named = info(
            "rootless plain unix:///run/user/1000/docker.sock",
            Some("ssh://elsewhere"),
        );
        assert_eq!(named.flags, ["--context", "rootless"]);
        assert!(named.rootless && named.label == "Docker (rootless)");
        assert!(!named.same_engine(&engine));
        let json = serde_json::to_value(&named).unwrap();
        assert!(json.get("flags").is_none() && json["compose"].is_null());
        assert_eq!(json["flavor"], "docker");
    }

    #[test]
    fn contexts_over_ssh_and_unknown_addresses_are_refused() {
        for (line, text) in [
            ("nas plain ssh://demo@nas", SSH_ENDPOINT),
            ("nas plain http://nas", BAD_ENDPOINT),
            ("nas plain <no value>", BAD_ENDPOINT),
            ("nas plain unix:///a\nunix:///b", BAD_ENDPOINT),
            ("nas", BAD_ENDPOINT),
        ] {
            assert_eq!(context(line, None).unwrap_err().to_string(), text);
        }
        let tls = context("nas tls tcp://nas:2376", None).unwrap();
        let info = EngineInfo::docker(&tls, V).unwrap();
        assert!(!info.unencrypted(true) && info.unencrypted(false));
        for version in ["", "[]", "[null]", "[\"29 evil\\n\"]", "\"29\""] {
            assert!(EngineInfo::docker(&tls, version).is_err());
        }
        let parts = "[\"29.1.0\",\"rootlesskit\"]";
        assert!(EngineInfo::docker(&tls, parts).unwrap().rootless);
    }

    #[test]
    fn podman_gets_no_engine_flag() {
        // Podman 6.2.1, recorded.
        let local = r#"[false,true,"6.2.1","/run/user/1000/podman/podman.sock"]"#;
        let info = EngineInfo::podman(local, None).unwrap();
        assert!(info.flags.is_empty() && info.rootless);
        assert_eq!(info.endpoint, "unix:///run/user/1000/podman/podman.sock");
        let older = local.replace("/run/user", "unix:///run/user");
        assert_eq!(EngineInfo::podman(&older, None).unwrap(), info);
        let remote = local.replace("false", "true");
        assert!(EngineInfo::podman(&remote, None).is_err());
        assert!(EngineInfo::podman(&remote, Some("ssh://core@localhost")).is_err());
        assert!(EngineInfo::podman(&remote, Some("unix:///run/p.sock")).is_ok());
    }

    #[test]
    fn a_podman_on_this_device_is_checked_before_it_connects() {
        assert_eq!(podman_host(None, Some("")).unwrap(), None);
        assert_eq!(podman_host(Some(""), None).unwrap(), None);
        let host = podman_host(Some("unix:///run/p.sock"), None).unwrap();
        assert_eq!(host.unwrap().as_str(), "unix:///run/p.sock");
        let ssh = podman_host(Some("ssh://core@localhost"), None);
        assert_eq!(ssh.unwrap_err().to_string(), SSH_ENDPOINT);
        assert!(podman_host(Some("unix:///run/p.sock"), Some("vm")).is_err());

        assert!(podman_local(PODMAN_HELP));
        assert!(!podman_local(PODMAN_REMOTE_HELP) && !podman_local(""));
        let uri = "ssh://core@127.0.0.1:2299/run/podman.sock\n";
        assert_eq!(podman_refusal(uri), SSH_ENDPOINT);
        assert_eq!(podman_refusal("\n"), BAD_ENDPOINT);
    }

    #[test]
    fn an_address_takes_tls_from_the_environment() {
        let host = EngineEndpoint::parse("tcp://192.0.2.4:2376").unwrap();
        for (verify, tls, encrypted) in [
            (None, None, false),
            (Some(""), Some(""), false),
            (Some("1"), None, true),
            (Some(""), Some("1"), true),
        ] {
            let engine = Resolved::address(host.clone(), verify, tls);
            assert_eq!((engine.tls, &engine.context), (encrypted, &None));
            let info = EngineInfo::docker(&engine, V).unwrap();
            assert_eq!(info.flags, ["--host", "tcp://192.0.2.4:2376"]);
            assert_eq!(info.unencrypted(engine.tls), !encrypted);
        }
    }

    #[cfg(target_os = "linux")]
    mod script {
        use super::*;
        use crate::docker::guard::testing::{Bin, shells};

        const ROW: &str = r#"["0fdb7e7e86d35c6378decd8c2349dda93f1585dff4d00f9d148178f3f7c59f43","web","demo:v1","running","Up 1 hour","","2026-12-25 12:28:16 +0530 IST","",""]"#;
        const DOCKER: &str = r#"#!/bin/sh
echo "$*" >>"$LOG"
case "$*" in
--version) echo "Docker version 29.1.0, build 0";;
"context inspect"*) for last do :; done
  case $last in --format|*"{{"*) last=${DOCKER_CONTEXT:-$CURRENT};; esac
  case $last in
  default) echo "default plain ${DOCKER_HOST:-unix:///var/run/docker.sock}";;
  nas) echo "nas plain ssh://demo@nas";;
  secure) echo "secure tls tcp://build:2376";;
  *) exit 1;; esac;;
*" version "*) echo '["29.1.0","Engine"]';;
*" container ls "*) echo "$ROW";;
*) exit 9;; esac
"#;
        const PODMAN: &str = r#"#!/bin/sh
echo "$*" >>"$LOG"
case "$*" in
--version) echo "podman version 6.2.1";;
--help) if [ -n "$REMOTE$CONTAINER_HOST" ]; then echo "$REMOTE_HELP"; else echo "$HELP"; fi;;
"system connection list"*) echo "$REMOTE";;
"info "*) if [ -n "$REMOTE$CONTAINER_HOST" ]; then r=true; else r=false; fi
  echo "[$r,true,\"6.2.1\",\"/run/user/1000/podman/podman.sock\"]";;
"container ls "*) echo "$ROW";;
*) exit 9;; esac
"#;

        /// The parsed answer or the exit code, and the CLI calls.
        fn run(
            name: &str,
            stub: &str,
            choice: DockerEngine,
            env: &[(&str, &str)],
        ) -> Vec<(Result<FirstPaint, i32>, Vec<String>)> {
            let remote = first_paint(&choice).unwrap();
            let bin = Bin::new();
            if !stub.is_empty() {
                bin.script(name, stub);
            }
            // The login shell is one of them, and `/bin/sh` runs the script. Run
            // the script itself in each of them as well.
            let mut results = Vec::new();
            for shell in shells() {
                for direct in [false, true] {
                    let log = bin.path("log");
                    std::fs::write(&log, "").unwrap();
                    let line = if direct {
                        remote.replacen("exec /bin/sh", &format!("exec {}", shell.display()), 1)
                    } else {
                        format!("echo noise; {remote}")
                    };
                    let output = bin
                        .command(&shell)
                        .args(["-c", &line])
                        .env("LOG", &log)
                        .env("ROW", ROW)
                        .env("CURRENT", "default")
                        .env("HELP", PODMAN_HELP)
                        .env("REMOTE_HELP", PODMAN_REMOTE_HELP)
                        .envs(env.iter().copied())
                        .output()
                        .unwrap();
                    let calls = std::fs::read_to_string(&log).unwrap();
                    let calls = calls.lines().map(str::to_owned).collect();
                    let result = match output.status.code() {
                        Some(0) => {
                            let text = String::from_utf8(output.stdout).unwrap();
                            Ok(parse_first_paint(&text).unwrap())
                        }
                        code => Err(code.unwrap()),
                    };
                    results.push((result, calls));
                }
            }
            results
        }

        #[test]
        fn docker_engines_resolve() {
            let context = |name: &str| DockerEngine::Context { name: name.into() };
            let sock = "/run/user/1000/docker.sock";
            for (choice, env, flags, tls) in [
                (DockerEngine::Auto, vec![], ["--context", "default"], false),
                (
                    DockerEngine::Auto,
                    vec![("DOCKER_CONTEXT", "secure")],
                    ["--context", "secure"],
                    true,
                ),
                (
                    DockerEngine::Auto,
                    vec![
                        ("DOCKER_CONTEXT", "secure"),
                        ("DOCKER_HOST", "tcp://192.0.2.4:2375"),
                    ],
                    ["--host", "tcp://192.0.2.4:2375"],
                    false,
                ),
                (
                    context("default"),
                    vec![("DOCKER_HOST", "ssh://demo@nas")],
                    ["--host", "unix:///var/run/docker.sock"],
                    false,
                ),
                (
                    DockerEngine::Socket { path: sock.into() },
                    vec![("DOCKER_HOST", "ssh://demo@nas")],
                    ["--host", "unix:///run/user/1000/docker.sock"],
                    false,
                ),
            ] {
                for (result, calls) in run("docker", DOCKER, choice.clone(), &env) {
                    let paint = result.unwrap();
                    assert_eq!(paint.info.flags, flags);
                    assert_eq!(paint.program, "docker");
                    assert_eq!(paint.containers.rows[0].name, "web");
                    let tcp = paint.info.endpoint.starts_with("tcp:");
                    assert_eq!(paint.unencrypted, tcp && !tls);
                    let last = calls.last().unwrap();
                    assert!(last.starts_with(&format!("{} container ls", flags.join(" "))));
                }
            }
        }

        #[test]
        fn refused_addresses_never_reach_the_cli() {
            for (host, exit) in [
                ("ssh://demo@nas", SSH_EXIT),
                ("fd://", BAD_EXIT),
                ("http://nas:2375", BAD_EXIT),
                ("nas:2375", BAD_EXIT),
                ("unix://x", BAD_EXIT),
                ("unix:///run/../x", BAD_EXIT),
                ("unix:///run/a\nssh://x", BAD_EXIT),
                ("unix:///run/$(id)", BAD_EXIT),
                ("tcp://user@nas:2375", BAD_EXIT),
                ("tcp://nas", BAD_EXIT),
                ("tcp://nas:99999", BAD_EXIT),
                ("tcp://a:b:c", BAD_EXIT),
                ("unix:///run/[x]", BAD_EXIT),
            ] {
                assert!(EngineEndpoint::parse(host).is_err());
                for (result, calls) in run(
                    "docker",
                    DOCKER,
                    DockerEngine::Auto,
                    &[("DOCKER_HOST", host)],
                ) {
                    assert_eq!(result.unwrap_err(), exit, "{host}");
                    assert_eq!(calls, ["--version"]);
                }
            }
            let nas = [("DOCKER_CONTEXT", "nas")];
            for (result, calls) in run("docker", DOCKER, DockerEngine::Auto, &nas) {
                let exit = result.unwrap_err();
                assert_eq!(refusal(Some(exit)), Some(SSH_ENDPOINT));
                assert!(calls.iter().all(|call| !call.contains("nas version")));
                assert_eq!(calls.len(), 2);
            }
            let sock = [("DOCKER_HOST", "tcp://[::1]:2375")];
            for (result, _) in run("docker", DOCKER, DockerEngine::Auto, &sock) {
                assert_eq!(result.unwrap().info.endpoint, "tcp://[::1]:2375");
            }
        }

        /// `check` and [`EngineEndpoint`] agree, character by character.
        #[test]
        fn the_script_has_the_rules_of_the_full_check() {
            let mut addresses: Vec<String> = [
                "ssh://demo@nas",
                "SSH://nas",
                "fd://",
                "",
                "unix://",
                "unix:///",
                "unix://x",
                "unix:///run/..",
                "unix:///run/../x",
                "unix:///run/..x/a b",
                "unix:///home/j\u{fc}rgen/docker.sock",
                "npipe:////./pipe/docker_engine",
                "tcp://nas",
                "tcp://1",
                "tcp://:1",
                "tcp://nas:",
                "tcp://nas:0",
                "tcp://nas:01",
                "tcp://nas:1",
                "tcp://nas:65535",
                "tcp://nas:65536",
                "tcp://nas:99999",
                "tcp://nas:99999999999999999999",
                "tcp://docker_host:2375",
                "tcp://a.b-c.d:1",
                "tcp://-x:1",
                "tcp://x-:1",
                "tcp://a.-b:1",
                "tcp://a-.b:1",
                "tcp://a..b:1",
                "tcp://.a:1",
                "tcp://a.:1",
                "tcp://a:b:c",
                "tcp://a:1:2",
                "tcp://u@nas:1",
                "tcp://nas:1/x",
                "tcp://j\u{fc}rgen:1",
                "tcp://[::1]:2375",
                "tcp://[::1]",
                "tcp://[x::1]:1",
                "tcp://[:::1]:1",
                "tcp://[]:1",
                "tcp://::1:1",
            ]
            .map(str::to_owned)
            .into();
            for c in (1..=127u8).map(char::from) {
                addresses.push(format!("unix:///run/a{c}b"));
                addresses.push(format!("tcp://a{c}b:1"));
            }
            let script = concat!(
                "LC_ALL=C; export LC_ALL; ",
                check!(),
                "for u do (check \"$u\"); echo $?; done"
            );
            let expected: Vec<_> = addresses
                .iter()
                .map(|text| match EngineEndpoint::parse(text) {
                    Ok(_) => 0,
                    Err(error) if error.to_string() == SSH_ENDPOINT => SSH_EXIT,
                    Err(_) => BAD_EXIT,
                })
                .collect();
            assert!(FIRST_PAINT.contains(check!()));
            for shell in shells() {
                let output = Bin::new()
                    .command(&shell)
                    .args(["-c", script, "sh"])
                    .args(&addresses)
                    .output()
                    .unwrap();
                let text = String::from_utf8(output.stdout).unwrap();
                let codes: Vec<i32> = text.lines().map(|code| code.parse().unwrap()).collect();
                assert_eq!(codes.len(), addresses.len());
                for ((address, code), expected) in addresses.iter().zip(codes).zip(&expected) {
                    assert_eq!(code, *expected, "{address:?} in {}", shell.display());
                }
            }
        }

        #[test]
        fn podman_is_found_as_shim_and_by_name() {
            for name in ["docker", "podman"] {
                for (result, calls) in run(name, PODMAN, DockerEngine::Auto, &[]) {
                    let paint = result.unwrap();
                    assert_eq!(paint.info.flavor, Flavor::Podman);
                    assert_eq!(paint.program, name);
                    assert!(calls.last().unwrap().starts_with("container ls"));
                }
            }
            let ssh = ("CONTAINER_HOST", "ssh://core@localhost/run/podman.sock");
            for (env, exit) in [
                (ssh, SSH_EXIT),
                (("CONTAINER_CONNECTION", "vm"), BAD_EXIT),
                (("REMOTE", " "), BAD_EXIT),
                (("REMOTE", "tcp://192.0.2.4:2375"), BAD_EXIT),
                (("REMOTE", "ssh://core@localhost:2299/run/p.sock"), SSH_EXIT),
            ] {
                for (result, calls) in run("podman", PODMAN, DockerEngine::Auto, &[env]) {
                    assert_eq!(result.unwrap_err(), exit);
                    // These do not connect. `info` and `container ls` do.
                    assert!(
                        calls.iter().all(|call| call == "--version"
                            || call == "--help"
                            || call.starts_with("system connection list")),
                        "{calls:?}"
                    );
                }
            }
            let sock = ("CONTAINER_HOST", "unix:///run/p.sock");
            for (result, _) in run("podman", PODMAN, DockerEngine::Auto, &[sock]) {
                assert_eq!(result.unwrap().info.endpoint, sock.1);
            }
            for (result, _) in run("docker", "", DockerEngine::Auto, &[]) {
                assert_eq!(result.unwrap_err(), 127);
            }
        }
    }

    #[test]
    fn a_strange_answer_is_an_error() {
        let good = format!(
            "noise\n{MARKER}\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n{V}"
        );
        assert!(parse_first_paint(&good).unwrap().containers.rows.is_empty());
        for bad in [
            String::new(),
            "noise\n".into(),
            good.replace("docker\ndocker", "rm\ndocker"),
            good.replace("docker\ndocker", "docker\nother"),
            good.replace("unix:///var/run/docker.sock", "ssh://nas"),
            good.replace("default", "--host"),
        ] {
            assert!(parse_first_paint(&bad).is_err());
        }
        assert_eq!(refusal(Some(1)), None);
        assert_eq!(refusal(None), None);
        // The script's fixed codes and marker are repeated in it as text.
        for part in ["exit 90;", "exit 91;", MARKER] {
            assert!(FIRST_PAINT.contains(part));
        }
        // `printf` has the only backslash.
        assert_eq!(FIRST_PAINT.matches('\\').count(), 1);
        assert!(!FIRST_PAINT.contains('\n'));
    }
}
