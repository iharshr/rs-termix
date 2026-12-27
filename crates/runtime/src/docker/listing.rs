//! Listings as one JSON array per line. Names and labels come from images and
//! other users. They can hold tabs, newlines and complete forged rows, so every
//! field goes through `json` and is checked again after decoding.
use super::{
    logline,
    sample::{Count, bytes},
    values::{
        ComposeDir, ComposeFile, ContainerId, Driver, ImageId, ImageRef, NetworkId, NewName,
        ProjectName, ServiceName, Subnet, VolumeName, moment, number,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, HashMap};

/// Rows shown. The count of all valid ones is kept.
pub(crate) const MAX_ROWS: usize = 1000;
/// Read at most this much of a listing. A cut last line counts as skipped.
pub(crate) const LISTING_LIMIT: u64 = 8 * 1024 * 1024;

macro_rules! containers_template {
    () => {
        "[{{json .ID}},{{json .Names}},{{json .Image}},{{json .State}},{{json .Status}},{{json .Ports}},{{json .CreatedAt}},{{json (.Label \"com.docker.compose.project\")}},{{json (.Label \"com.docker.compose.service\")}}]"
    };
}
pub(super) use containers_template;

/// `container ls --all --no-trunc --format`
pub(crate) const CONTAINERS: &str = containers_template!();
/// `container ls --all --no-trunc --filter label=com.docker.compose.project --format`
pub(crate) const COMPOSE: &str = "[{{json .ID}},{{json .Image}},{{json .State}},{{json (.Label \"com.docker.compose.project\")}},{{json (.Label \"com.docker.compose.service\")}},{{json (.Label \"com.docker.compose.project.working_dir\")}},{{json (.Label \"com.docker.compose.project.config_files\")}},{{json (.Label \"com.docker.compose.oneoff\")}},{{json (.Label \"com.docker.compose.container-number\")}},{{json (.Label \"io.rs-termix.track\")}}]";
/// `container inspect --format`, because no listing has the image ID.
pub(crate) const CONTAINER_IMAGES: &str = "[{{json .ID}},{{json .Image}}]";
/// `image ls --no-trunc --format`
pub(crate) const IMAGES: &str =
    "[{{json .ID}},{{json .Repository}},{{json .Tag}},{{json .CreatedAt}},{{json .Size}}]";
/// `volume ls --format`. Podman has no `.Label` here.
pub(crate) const VOLUMES: &str = "[{{json .Name}},{{json .Driver}}]";
/// `volume inspect --format`
pub(crate) const VOLUME_DETAILS: &str =
    "[{{json .Name}},{{json .CreatedAt}},{{json (index .Labels \"rs-termix.restore\")}}]";
/// `network ls --no-trunc --format`
pub(crate) const NETWORKS: &str =
    "[{{json .ID}},{{json .Name}},{{json .Driver}},{{json .Internal}}]";
/// `network inspect --format`
pub(crate) const NETWORK_DETAILS_DOCKER: &str =
    "[{{json .ID}},{{json .IPAM.Config}},{{json .Containers}}]";
pub(crate) const NETWORK_DETAILS_PODMAN: &str =
    "[{{json .ID}},{{json .Subnets}},{{json .Containers}}]";

/// `container ls --all --filter label=io.rs-termix.previous --format`: the
/// image that each reviewed Compose update can roll back to.
pub(crate) const ROLLBACKS: &str = "[{{json (.Label \"io.rs-termix.previous\")}},{{json (.Label \"com.docker.compose.project\")}},{{json (.Label \"com.docker.compose.service\")}}]";
/// The prefix of the tags that a reviewed Compose update keeps for rollback.
const RECOVERY: &str = "rs-termix-recovery";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Listing<T> {
    /// All of them, until [`Listing::shown`] cuts them.
    pub rows: Vec<T>,
    /// Valid rows, including those that were cut.
    pub total: usize,
    /// Lines that did not parse or failed a check.
    pub skipped: usize,
}

impl<T> Listing<T> {
    fn all((rows, skipped): (Vec<T>, usize)) -> Self {
        Self {
            total: rows.len(),
            rows,
            skipped,
        }
    }

    /// At most [`MAX_ROWS`] rows, for a page. A review, a prune report and a
    /// check of what is in use need the complete listing.
    pub fn shown(mut self) -> Self {
        self.rows.truncate(MAX_ROWS);
        self
    }
}

/// Every valid row, and the number of skipped lines.
fn rows<F: DeserializeOwned, T>(text: &str, check: impl Fn(F) -> Option<T>) -> (Vec<T>, usize) {
    let (mut rows, mut skipped) = (Vec::new(), 0);
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str(line).ok().and_then(&check) {
            Some(row) => rows.push(row),
            None => skipped += 1,
        }
    }
    (rows, skipped)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Created,
    Restarting,
    Running,
    Removing,
    Paused,
    Exited,
    Dead,
    Unknown,
}
impl State {
    pub(super) fn parse(state: &str) -> Self {
        match state {
            "created" => Self::Created,
            "restarting" => Self::Restarting,
            "running" => Self::Running,
            "removing" => Self::Removing,
            "paused" => Self::Paused,
            "exited" => Self::Exited,
            "dead" => Self::Dead,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Health {
    Starting,
    Healthy,
    Unhealthy,
}
impl Health {
    /// From the end of a status such as `Up 3 hours (healthy)`. Not every CLI
    /// has a field of its own for it.
    fn of_status(status: &str) -> Option<Self> {
        let (_, state) = status.strip_suffix(')')?.rsplit_once('(')?;
        Self::parse(state.strip_prefix("health: ").unwrap_or(state))
    }
    pub(super) fn parse(state: &str) -> Option<Self> {
        match state {
            "starting" => Some(Self::Starting),
            "healthy" => Some(Self::Healthy),
            "unhealthy" => Some(Self::Unhealthy),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Port {
    /// Address and port on the host. None if the port is not published.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub container: String,
}

/// `8000` or `8000-8010`
pub(super) fn port_range(text: &str) -> bool {
    match text.split_once('-') {
        Some((from, to)) => number::<u16>(from).is_some() && number::<u16>(to).is_some(),
        None => number::<u16>(text).is_some(),
    }
}
pub(super) fn protocol(text: &str) -> bool {
    matches!(text, "tcp" | "udp" | "sctp")
}

fn ports(text: &str) -> Option<Vec<Port>> {
    text.split(", ")
        .filter(|port| !port.is_empty())
        .map(|port| {
            let (host, container) = match port.split_once("->") {
                Some((host, container)) => (Some(host), container),
                None => (None, port),
            };
            let (range, kind) = container.split_once('/')?;
            let published = host.is_none_or(|host| {
                host.rsplit_once(':').is_some_and(|(address, range)| {
                    port_range(range)
                        && address.len() <= 64
                        && address
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() || b".:[]".contains(&b))
                })
            });
            (published && port_range(range) && protocol(kind)).then(|| Port {
                host: host.map(str::to_owned),
                container: container.to_owned(),
            })
        })
        .collect()
}

/// Text that the engine writes, with nothing to strip from it.
fn plain(text: String, limit: usize) -> Option<String> {
    (text.chars().count() <= limit && !text.chars().any(|c| c.is_control() || logline::bidi(c)))
        .then_some(text)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ContainerRow {
    pub id: ContainerId,
    pub name: String,
    /// As it was given to `run`. Empty for a Podman root file system.
    pub image: String,
    pub state: State,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    pub ports: Vec<Port>,
    /// Seconds since 1970.
    pub created: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<ServiceName>,
}

fn container(
    (id, names, image, state, status, published, created, project, service): (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    ),
) -> Option<ContainerRow> {
    // Docker adds the names from old container links as `other/alias`.
    let name = names
        .split(',')
        .find(|name| NewName::parse(name).is_ok())?
        .to_owned();
    if !image.is_empty() {
        ImageRef::parse(&image).ok()?;
    }
    Some(ContainerRow {
        id: ContainerId::parse(&id).ok()?,
        name,
        image,
        state: State::parse(&state),
        health: Health::of_status(&status),
        status: plain(status, 128)?,
        ports: ports(&published)?,
        created: moment(&created)?.0,
        // A label that is not a project name belongs to no Compose project. It
        // must not hide the container.
        project: ProjectName::parse(&project).ok(),
        service: ServiceName::parse(&service).ok(),
    })
}

pub(crate) fn containers(text: &str) -> Listing<ContainerRow> {
    Listing::all(rows(text, container))
}

/// Which image each container uses, from [`CONTAINER_IMAGES`].
pub(crate) fn container_images(text: &str) -> Listing<(ContainerId, ImageId)> {
    let (rows, skipped) = rows(text, |(id, image): (String, String)| {
        Some((
            ContainerId::parse(&id).ok()?,
            ImageId::reported(&image).ok()?,
        ))
    });
    // Never to be cut: a missing entry would make an image look unused.
    Listing::all((rows, skipped))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ImageRow {
    pub id: ImageId,
    /// Every `repository:tag` of this ID.
    pub tags: Vec<ImageRef>,
    /// Neither a tag nor a repository points to it.
    pub dangling: bool,
    /// Holds the tag that a rollback needs.
    pub recovery: bool,
    /// Seconds since 1970.
    pub created: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// True for `rs-termix-recovery:ID`, which Podman lists below `localhost/`.
pub(crate) fn recovery_tag(tag: &ImageRef) -> bool {
    let name = tag.as_str();
    let name = name.strip_prefix("localhost/").unwrap_or(name);
    name.split_once(':')
        .is_some_and(|(repository, _)| repository == RECOVERY)
}

/// The engine prints one line per tag. The result has one row per ID.
pub(crate) fn images(text: &str) -> Listing<ImageRow> {
    const NONE: &str = "<none>";
    type Fields = (String, String, String, String, String);
    let (lines, skipped) = rows(text, |(id, repository, tag, created, size): Fields| {
        let named = repository != NONE;
        let reference = if named && tag != NONE {
            Some(ImageRef::parse(&format!("{repository}:{tag}")).ok()?)
        } else {
            if named {
                ImageRef::parse(&repository).ok()?;
            }
            None
        };
        Some(ImageRow {
            id: ImageId::parse(&id).ok()?,
            recovery: reference.as_ref().is_some_and(recovery_tag),
            tags: reference.into_iter().collect(),
            dangling: !named,
            created: moment(&created)?.0,
            size: bytes(&size),
        })
    });
    let mut rows: Vec<ImageRow> = Vec::new();
    let mut seen: HashMap<ImageId, usize> = HashMap::new();
    for line in lines {
        match seen.get(&line.id).and_then(|&at| rows.get_mut(at)) {
            Some(row) => {
                row.dangling &= line.dangling;
                row.recovery |= line.recovery;
                for tag in line.tags {
                    if !row.tags.contains(&tag) {
                        row.tags.push(tag);
                    }
                }
            }
            None => {
                seen.insert(line.id.clone(), rows.len());
                rows.push(line);
            }
        }
    }
    Listing::all((rows, skipped))
}

pub(crate) fn rollbacks(text: &str) -> Vec<(ImageId, ProjectName, ServiceName)> {
    let check = |(previous, project, service): (String, String, String)| {
        Some((
            ImageId::reported(&previous).ok()?,
            ProjectName::parse(&project).ok()?,
            ServiceName::parse(&service).ok()?,
        ))
    };
    rows(text, check).0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct VolumeRow {
    pub name: VolumeName,
    pub driver: String,
    /// As the engine prints it. A volume has no ID, so a review compares this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// The token of our own restore, if one created this volume.
    #[serde(skip)]
    pub restore: Option<String>,
}

fn word(text: String) -> Option<String> {
    (!text.is_empty()
        && text.len() <= 255
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@-".contains(&b)))
    .then_some(text)
}

pub(crate) fn volumes(text: &str) -> Listing<VolumeRow> {
    let (rows, skipped) = rows(text, |(name, driver): (String, String)| {
        Some(VolumeRow {
            name: VolumeName::parse(&name).ok()?,
            driver: word(driver)?,
            created: None,
            restore: None,
        })
    });
    Listing::all((rows, skipped))
}

/// Adds what [`VOLUME_DETAILS`] printed. Returns the number of skipped lines.
pub(crate) fn volume_details(volumes: &mut [VolumeRow], text: &str) -> usize {
    type Fields = (String, Option<String>, String);
    let (details, skipped) = rows(text, |(name, created, restore): Fields| {
        let created = created.filter(|c| !c.is_empty());
        if let Some(created) = &created {
            moment(created)?;
        }
        let ours = restore.len() == 32 && restore.bytes().all(|b| b.is_ascii_hexdigit());
        Some((
            VolumeName::parse(&name).ok()?,
            (created, ours.then_some(restore)),
        ))
    });
    let mut details: HashMap<_, _> = details.into_iter().collect();
    for volume in volumes {
        if let Some((created, restore)) = details.remove(&volume.name) {
            volume.created = created;
            volume.restore = restore;
        }
    }
    skipped
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct NetworkRow {
    pub id: NetworkId,
    pub name: String,
    pub driver: String,
    pub internal: bool,
    pub subnets: Vec<Subnet>,
    /// Names of the attached containers. Docker lists only running ones.
    pub containers: Vec<String>,
    /// Belongs to the engine and cannot be removed.
    pub builtin: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Flag {
    Bool(bool),
    Text(String),
}

pub(crate) fn networks(text: &str) -> Listing<NetworkRow> {
    type Fields = (String, String, String, Flag);
    let (rows, skipped) = rows(text, |(id, name, driver, internal): Fields| {
        NewName::parse(&name).ok()?;
        Some(NetworkRow {
            id: NetworkId::parse(&id).ok()?,
            // `none` has the driver `null`.
            driver: word(driver)?,
            internal: match internal {
                Flag::Bool(internal) => internal,
                Flag::Text(text) => text.parse().ok()?,
            },
            subnets: Vec::new(),
            containers: Vec::new(),
            builtin: builtin_network(&name),
            name,
        })
    });
    Listing::all((rows, skipped))
}

pub(crate) fn builtin_network(name: &str) -> bool {
    matches!(name, "bridge" | "host" | "none" | "podman")
}

/// Adds what either network details template printed. Returns the number of
/// skipped lines.
pub(crate) fn network_details(networks: &mut [NetworkRow], text: &str) -> usize {
    #[derive(Deserialize)]
    struct Range {
        #[serde(alias = "Subnet", default)]
        subnet: String,
    }
    #[derive(Deserialize)]
    struct Attached {
        #[serde(alias = "Name", default)]
        name: String,
    }
    type Fields = (
        String,
        Option<Vec<Range>>,
        Option<BTreeMap<String, Attached>>,
    );
    let (details, skipped) = rows(text, |(id, subnets, attached): Fields| {
        let subnets = subnets
            .unwrap_or_default()
            .into_iter()
            .filter(|range| !range.subnet.is_empty())
            .map(|range| Subnet::parse(&range.subnet).ok())
            .collect::<Option<Vec<_>>>()?;
        let mut names: Vec<_> = attached
            .unwrap_or_default()
            .into_values()
            .map(|container| container.name)
            .filter(|name| NewName::parse(name).is_ok())
            .collect();
        names.sort();
        Some((NetworkId::parse(&id).ok()?, (subnets, names)))
    });
    let mut details: HashMap<_, _> = details.into_iter().collect();
    for network in networks {
        if let Some((subnets, containers)) = details.remove(&network.id) {
            network.subnets = subnets;
            network.containers = containers;
        }
    }
    skipped
}

/// A container with Compose labels, for [`super::stack::group`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComposeContainer {
    pub id: ContainerId,
    pub image: ImageRef,
    pub state: State,
    pub project: ProjectName,
    pub service: ServiceName,
    pub directory: Option<ComposeDir>,
    /// Empty if the label is missing or names anything but Compose files.
    pub files: Vec<ComposeFile>,
    pub one_off: bool,
    pub number: Option<u32>,
    /// The tag that the reviewed update follows, if it created this container.
    pub track: Option<ImageRef>,
}

pub(crate) fn compose(text: &str) -> Listing<ComposeContainer> {
    type Fields = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    );
    let check = |(
        id,
        image,
        state,
        project,
        service,
        directory,
        files,
        one_off,
        number_,
        track,
    ): Fields| {
        // Can come from an image, so a strange one must not hide the service.
        let track = ImageRef::parse(&track).ok();
        // Our update passes its override on stdin, which Compose records as `-`.
        let listed = match &track {
            Some(_) => files.strip_suffix(",-").unwrap_or(&files),
            None => &files,
        };
        Some(ComposeContainer {
            id: ContainerId::parse(&id).ok()?,
            image: ImageRef::parse(&image).ok()?,
            state: State::parse(&state),
            project: ProjectName::parse(&project).ok()?,
            service: ServiceName::parse(&service).ok()?,
            directory: ComposeDir::parse(&directory).ok(),
            files: listed
                .split(',')
                .map(|file| ComposeFile::parse(file).ok())
                .collect::<Option<_>>()
                .unwrap_or_default(),
            one_off: one_off.eq_ignore_ascii_case("true"),
            number: number(&number_),
            track,
        })
    };
    let (rows, skipped) = rows(text, check);
    // Never to be cut: Down compares complete sets.
    Listing::all((rows, skipped))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UsageKind {
    Images,
    Containers,
    Volumes,
    BuildCache,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DiskUsage {
    pub kind: UsageKind,
    pub count: u64,
    pub active: u64,
    pub size: u64,
    pub reclaimable: u64,
}

/// `system df --format json`: one array from Podman, one object per line from
/// Docker. Rows that make no sense are left out.
pub(crate) fn disk_usage(text: &str) -> Vec<DiskUsage> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Entry {
        #[serde(rename = "Type")]
        kind: String,
        total_count: Count,
        active: Count,
        size: String,
        reclaimable: String,
    }
    let check = |entry: Entry| {
        // The share follows in brackets: `11.7kB (50%)`.
        let reclaimable = entry.reclaimable.split(" (").next()?;
        Some(DiskUsage {
            kind: match entry.kind.as_str() {
                "Images" => UsageKind::Images,
                "Containers" => UsageKind::Containers,
                "Local Volumes" => UsageKind::Volumes,
                "Build Cache" => UsageKind::BuildCache,
                _ => return None,
            },
            count: entry.total_count.get()?,
            active: entry.active.get()?,
            size: bytes(&entry.size)?,
            reclaimable: bytes(reclaimable)?,
        })
    };
    if text.trim_start().starts_with('[') {
        let entries: Vec<serde_json::Value> = serde_json::from_str(text).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|entry| check(serde_json::from_value(entry).ok()?))
            .collect()
    } else {
        rows(text, check).0
    }
}

/// The drivers in `info --format '{{json .Plugins.Network}}'`.
pub(crate) fn network_drivers(text: &str) -> Vec<Driver> {
    let listed: Vec<String> = serde_json::from_str(text.trim()).unwrap_or_default();
    listed
        .iter()
        .filter_map(|driver| Driver::parse(driver, &listed).ok())
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Podman 6.2.1, recorded with the template above. The project label of the
    /// second container holds a tab and a newline.
    const PODMAN: &str = r#"["0fdb7e7e86d35c6378decd8c2349dda93f1585dff4d00f9d148178f3f7c59f43","web","docker.io/library/alpine:3","created","Created","0.0.0.0:9000-9002->9000-9002/udp, 127.0.0.1:18080->80/tcp","2026-12-25 12:28:16.037994376 +0530 IST","shop","web"]
["a0737fd9c93c29b1112918d1658c05d8deae87dade14b46f1b61cf4655cf4580","runner","docker.io/library/alpine:3","running","Up 12 seconds","","2026-12-25 12:28:16.260836445 +0530 IST","sh\top\n",""]
["abfa7292c1811401bb554d6fa1c4875e45817584e00a969ba9860b1692a941ec","hc","docker.io/library/alpine:3","running","Up 1 second (healthy)","","2026-12-25 12:28:57.1 +0530 IST","",""]
["690b42714608f871141cf1fd6c605da281deab5b61c3acbeed395abbfeebc250","hc2","docker.io/library/alpine:3","running","Up Less than a second (starting)","","2026-12-25 12:28:58.1 +0530 IST","",""]
["76218ac118180ae56ff1cd4abc69202b5725c7976c4d2bfd613c905634c319c1","gone","docker.io/library/alpine:3","exited","Exited (3) 11 seconds ago","","2026-12-25 12:28:16.690757166 +0530 IST","",""]
"#;

    fn docker_row(n: usize, name: &str, project: &str) -> String {
        // Written by hand for Docker 29, not checked against a real Docker.
        serde_json::to_string(&(
            format!("{n:064x}"),
            name,
            "demo:stable",
            "running",
            "Up 3 hours (health: starting)",
            "0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 443/tcp",
            "2026-12-25 07:11:09 +0100 CET",
            project,
            "web",
        ))
        .unwrap()
    }

    #[test]
    fn containers_of_podman() {
        let list = containers(PODMAN);
        assert_eq!((list.rows.len(), list.total, list.skipped), (5, 5, 0));
        let web = &list.rows[0];
        assert_eq!((web.name.as_str(), web.state), ("web", State::Created));
        assert_eq!(web.project.as_ref().unwrap().as_str(), "shop");
        assert_eq!(web.ports[0].host.as_deref(), Some("0.0.0.0:9000-9002"));
        assert_eq!(web.ports[1].container, "80/tcp");
        assert_eq!(list.rows[1].project, None);
        assert_eq!(list.rows[1].service, None);
        let health: Vec<_> = list.rows.iter().map(|row| row.health).collect();
        assert_eq!(
            health,
            [
                None,
                None,
                Some(Health::Healthy),
                Some(Health::Starting),
                None
            ]
        );
    }

    #[test]
    fn containers_of_docker_match_the_wire_format() {
        let list = containers(&docker_row(1, "web,db/web", "shop"));
        let json = serde_json::to_value(&list.rows[0]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": format!("{:064x}", 1), "name": "web", "image": "demo:stable",
                "state": "running", "status": "Up 3 hours (health: starting)", "health": "starting",
                "ports": [
                    {"host": "0.0.0.0:8080", "container": "80/tcp"},
                    {"host": "[::]:8080", "container": "80/tcp"},
                    {"container": "443/tcp"}
                ],
                "created": 1_798_179_069_i64, "project": "shop", "service": "web"
            })
        );
    }

    #[test]
    fn a_label_with_a_forged_row_stays_one_label() {
        let forged = format!("x\t\"]\n{}\n[\"", docker_row(7, "forged", "shop"));
        let text = format!(
            "{}\n{}\n",
            docker_row(1, "real", &forged),
            docker_row(2, "other", "shop")
        );
        let list = containers(&text);
        let names: Vec<_> = list.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["real", "other"]);
        assert_eq!(list.rows[0].project, None);

        let id = "a".repeat(64);
        let line = |project: &str| {
            serde_json::to_string(&(
                &id,
                "demo:v1",
                "running",
                project,
                "web",
                "/srv",
                "/srv/a.yml",
                "False",
                "1",
                "",
            ))
            .unwrap()
        };
        let list = compose(&format!("{}\n{}\n", line(&forged), line("shop")));
        assert_eq!((list.rows.len(), list.skipped), (1, 1));
    }

    #[test]
    fn bad_lines_are_skipped_and_counted() {
        let good = docker_row(1, "web", "shop");
        for bad in [
            "garbage".to_owned(),
            "[]".into(),
            "{}".into(),
            "[\"cut".into(),
            good.replace("\"web\",\"demo", "\"--help\",\"demo"),
            good.replace("demo:stable", "demo stable"),
            good.replace("Up 3 hours", "Up\\n3 hours"),
            good.replace("Up 3 hours", "Up\\u202e hours"),
            good.replace("8080->80/tcp", "8080->80/xyz"),
            good.replace("8080->80/tcp", "99999->80/tcp"),
            good.replace("2026-", "soon-"),
            good.replace(&format!("{:064x}", 1), "abc"),
            good.replace("]", ",\"extra\"]"),
        ] {
            assert_ne!(bad, good);
            let list = containers(&format!("{bad}\n\n{good}\n"));
            assert_eq!((list.rows.len(), list.skipped), (1, 1), "{bad}");
        }
        let odd = containers(&good.replace("\"running\"", "\"melting\""));
        assert_eq!(odd.rows[0].state, State::Unknown);
    }

    #[test]
    fn a_long_listing_is_cut_with_its_count() {
        let text: String = (0..5000)
            .map(|n| docker_row(n, &format!("web-{n}"), "shop") + "\n")
            .collect();
        assert!((text.len() as u64) < LISTING_LIMIT);
        let list = containers(&(text + "broken\n"));
        assert_eq!((list.rows.len(), list.total), (5000, 5000));
        let list = list.shown();
        assert_eq!(
            (list.rows.len(), list.total, list.skipped),
            (MAX_ROWS, 5000, 1)
        );
    }

    #[test]
    fn images_are_grouped_by_id() {
        // Podman 6.2.1, recorded.
        let text = r#"["sha256:846446f1570e732233d3026bfa80b922f2b2dee4a2bc9f0bf57825171ef9bd49","localhost/rs-termix-recovery","846446f1570e732233d3026bfa80b922f2b2dee4a2bc9f0bf57825171ef9bd49","2026-12-16 01:13:48 +0000 UTC","8.75 MB"]
["sha256:846446f1570e732233d3026bfa80b922f2b2dee4a2bc9f0bf57825171ef9bd49","localhost/demo","v1","2026-12-16 01:13:48 +0000 UTC","8.75 MB"]
["sha256:846446f1570e732233d3026bfa80b922f2b2dee4a2bc9f0bf57825171ef9bd49","docker.io/library/alpine","3","2026-12-16 01:13:48 +0000 UTC","8.75 MB"]
["sha256:55af6f97cce85b7d3e04e6062e56a4d010a9f2bd49882d26ca4b7e14e3463c40","<none>","<none>","2026-12-25 06:59:03 +0000 UTC","8.75 MB"]
"#;
        let list = images(text);
        assert_eq!((list.total, list.skipped), (2, 0));
        assert_eq!(list.rows[0].tags.len(), 3);
        assert!(list.rows[0].recovery && !list.rows[0].dangling);
        assert_eq!(list.rows[0].size, Some(8_750_000));
        assert!(list.rows[1].dangling && list.rows[1].tags.is_empty());

        // Pulled by digest: no tag, but not dangling either.
        let id = format!("sha256:{}", "a".repeat(64));
        let line = |repository: &str, tag: &str| {
            format!(
                "[\"{id}\",\"{repository}\",\"{tag}\",\"2026-12-16 01:13:48 +0000 UTC\",\"1.2GB\"]\n"
            )
        };
        let list = images(&line("demo", "<none>"));
        assert!(!list.rows[0].dangling && list.rows[0].tags.is_empty());
        let list = images(&(line("--all", "v1") + &line("demo", "a b") + &line("demo", "v1")));
        assert_eq!((list.total, list.skipped), (1, 2));
        let many: String = (0..5000).map(|n| line("demo", &format!("v{n}"))).collect();
        assert_eq!(images(&many).rows[0].tags.len(), 5000);
    }

    #[test]
    fn recovery_tags_are_recognized() {
        for (tag, ours) in [
            ("rs-termix-recovery:ab", true),
            ("localhost/rs-termix-recovery:ab", true),
            ("evil/rs-termix-recovery:ab", false),
            ("rs-termix-recovery-2:ab", false),
        ] {
            assert_eq!(recovery_tag(&ImageRef::parse(tag).unwrap()), ours, "{tag}");
        }
    }

    #[test]
    fn volumes_with_details() {
        let mut list =
            volumes("[\"demo-data\",\"local\"]\n[\"other\",\"local\"]\n[\"a,b\",\"local\"]\n");
        assert_eq!((list.total, list.skipped), (2, 1));
        let token = "0123456789abcdef0123456789abcdef";
        let details = format!(
            "[\"demo-data\",\"2026-12-25T12:28:15.943225009+05:30\",\"{token}\"]\n[\"other\",null,\"not\\nours\"]\n[\"x\",\"never\",\"\"]\n"
        );
        assert_eq!(volume_details(&mut list.rows, &details), 1);
        assert_eq!(list.rows[0].restore.as_deref(), Some(token));
        assert_eq!(
            list.rows[0].created.as_deref(),
            Some("2026-12-25T12:28:15.943225009+05:30")
        );
        assert_eq!(list.rows[1].created, None);
        assert_eq!(list.rows[1].restore, None);
    }

    #[test]
    fn networks_of_both_engines() {
        // Podman 6.2.1, recorded.
        let mut podman = networks(
            r#"["f1a21b4c3c64ff31be93551d94e42dfe650fcfe5cee20f7d3c38d8ea6a451ea3","demo-net","bridge",true]
["2f259bab93aaaaa2542ba43ef33eb990d0999ee1b9924b557b7be53c0b7a1bb9","podman","bridge",false]"#,
        );
        let details = r#"["f1a21b4c3c64ff31be93551d94e42dfe650fcfe5cee20f7d3c38d8ea6a451ea3",[{"subnet":"10.89.7.0/24","gateway":"10.89.7.1"}],{}]"#;
        assert_eq!(network_details(&mut podman.rows, details), 0);
        assert!(podman.rows[0].internal && !podman.rows[0].builtin);
        assert_eq!(podman.rows[0].subnets[0].as_str(), "10.89.7.0/24");
        assert!(podman.rows[1].builtin && podman.rows[1].subnets.is_empty());

        // Written by hand for Docker 29, not checked against a real Docker.
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let mut docker = networks(&format!(
            "[\"{a}\",\"shop_default\",\"bridge\",\"false\"]\n[\"{b}\",\"none\",\"null\",\"false\"]\n[\"{b}\",\"x\",\"bridge\",\"maybe\"]\n"
        ));
        assert_eq!((docker.total, docker.skipped), (2, 1));
        let details = format!(
            "[\"{a}\",[{{\"Subnet\":\"172.18.0.0/16\",\"Gateway\":\"172.18.0.1\"}}],{{\"{b}\":{{\"Name\":\"web\",\"IPv4Address\":\"172.18.0.2/16\"}}}}]\n[\"{b}\",null,{{}}]\n[\"{b}\",[{{\"Subnet\":\"x\"}}],null]\n"
        );
        assert_eq!(network_details(&mut docker.rows, &details), 1);
        assert_eq!(docker.rows[0].containers, ["web"]);
        assert!(docker.rows[1].builtin);
    }

    #[test]
    fn compose_labels() {
        let id = "a".repeat(64);
        let row = |files: &str, track: &str| {
            let text = serde_json::to_string(&(
                &id,
                "demo:v1",
                "running",
                "shop",
                "web",
                "/srv/shop",
                files,
                "False",
                "2",
                track,
            ))
            .unwrap();
            compose(&text).rows.remove(0)
        };
        let two = row("/srv/shop/a.yml,/srv/shop/b.yml", "");
        assert_eq!((two.files.len(), two.number), (2, Some(2)));
        assert!(!two.one_off);
        assert_eq!(row("/srv/shop/a.yml,-", "").files, []);
        assert_eq!(row("/srv/shop/a.yml,-", "demo:v1").files.len(), 1);
        assert_eq!(row("", "").files, []);
        // A label of the image cannot hide the service.
        let odd = row("/srv/shop/a.yml", "not a reference");
        assert_eq!((odd.track, odd.files.len()), (None, 1));
        assert_eq!(row("/srv/../a.yml", "").files, []);
    }

    #[test]
    fn both_shapes_of_disk_usage() {
        // Podman 6.2.1, recorded.
        let podman = disk_usage(
            r#"[
    {"Type":"Images","Total":4,"Active":1,"RawSize":8751033,"RawReclaimable":0,"TotalCount":4,"Size":"8.751MB","Reclaimable":"0B (0%)"},
    {"Type":"Containers","Total":3,"Active":1,"RawSize":23512,"RawReclaimable":11698,"TotalCount":3,"Size":"23.51kB","Reclaimable":"11.7kB (50%)"},
    {"Type":"Surprise"}
]"#,
        );
        assert_eq!(podman.len(), 2);
        assert_eq!((podman[1].count, podman[1].reclaimable), (3, 11_700));
        // Written by hand for Docker 29, not checked against a real Docker.
        let docker = disk_usage(
            r#"{"Active":"2","Reclaimable":"1.2GB (50%)","Size":"2.4GB","TotalCount":"5","Type":"Images"}
{"Active":"0","Reclaimable":"300MB","Size":"300MB","TotalCount":"12","Type":"Build Cache"}
nonsense
"#,
        );
        assert_eq!(docker.len(), 2);
        assert_eq!(docker[1].kind, UsageKind::BuildCache);
        assert_eq!(docker[1].reclaimable, 300_000_000);
        assert!(disk_usage("").is_empty() && disk_usage("[1").is_empty());
    }

    #[test]
    fn drivers_come_from_the_engine() {
        let drivers = network_drivers("[\"bridge\",\"host\",\"--x\",\"a b\"]\n");
        let names: Vec<_> = drivers.iter().map(Driver::as_str).collect();
        assert_eq!(names, ["bridge", "host"]);
        assert!(network_drivers("null").is_empty());
    }

    #[test]
    fn templates_print_one_array_of_json_fields() {
        for template in [
            CONTAINERS,
            COMPOSE,
            CONTAINER_IMAGES,
            IMAGES,
            VOLUMES,
            VOLUME_DETAILS,
            NETWORKS,
            NETWORK_DETAILS_DOCKER,
            NETWORK_DETAILS_PODMAN,
            super::super::sample::STATS,
        ] {
            assert!(!template.contains(['\t', '\n', '\'']));
            let inner = template.strip_prefix('[').and_then(|t| t.strip_suffix(']'));
            for field in inner.unwrap().split("}},") {
                assert!(field.starts_with("{{json "), "{template}");
            }
        }
    }
}
