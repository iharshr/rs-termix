//! What can be removed to free space. The review shows these objects, and the
//! approval removes exactly them: `system prune` would decide again.
//! A removal of single objects goes the same way.
use super::{
    RemoveKind, Target,
    containers::{self, ends_all, outcome, reason, short},
    failure::Kind,
    images,
    jobs::{Ended, Outcome},
    listing::{
        self, ContainerRow, DiskUsage, ImageRow, NetworkRow, State, UsageKind, VolumeRow,
        builtin_network,
    },
    networks,
    select::Flavor,
    values::{Checked, ContainerId, ImageId, ImageRef, NetworkId, VolumeName},
    volume,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;

/// Shown on images that hold a rollback tag.
pub(crate) const KEPT: &str = "Kept for rollback";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum GroupKind {
    StoppedContainers,
    DanglingImages,
    UnusedImages,
    UnusedNetworks,
    BuildCache,
    UnusedVolumes,
}

/// The identity that the approval compares and removes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Object {
    Container {
        id: ContainerId,
    },
    /// By tag. By ID only without one.
    Image {
        id: ImageId,
        tags: Vec<ImageRef>,
    },
    Network {
        id: NetworkId,
    },
    Volume {
        name: VolumeName,
        created: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Item {
    pub object: Object,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Group {
    pub kind: GroupKind,
    pub selected: bool,
    /// Needs a second confirmation.
    pub confirm: bool,
    pub items: Vec<Item>,
    /// Of the build cache, which has no items.
    pub count: u64,
    /// Sum of the known sizes. None if the engine reports none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// Complete, unfiltered listings, never [`super::listing::Listing::shown`], except `networks` and `volumes`, which are
/// those of `--filter dangling=true`.
pub(crate) struct Inventory<'a> {
    pub containers: &'a [ContainerRow],
    pub images: &'a [ImageRow],
    /// Image of every container. None if it is not known for all of them. Then
    /// no image is called unused.
    pub used: Option<&'a HashSet<ImageId>>,
    pub networks: &'a [NetworkRow],
    pub volumes: &'a [VolumeRow],
    pub usage: &'a [DiskUsage],
}

fn group(kind: GroupKind, selected: bool, items: Vec<Item>) -> Group {
    let sizes: Vec<u64> = items.iter().filter_map(|item| item.size).collect();
    Group {
        kind,
        selected,
        confirm: kind == GroupKind::UnusedVolumes,
        count: items.len() as u64,
        size: (!sizes.is_empty()).then(|| sizes.iter().fold(0u64, |a, &b| a.saturating_add(b))),
        items,
    }
}

fn image(row: &ImageRow, selected: bool) -> Item {
    let tags: Vec<_> = row.tags.iter().map(ImageRef::as_str).collect();
    Item {
        object: Object::Image {
            id: row.id.clone(),
            tags: row.tags.clone(),
        },
        name: if tags.is_empty() {
            row.id.as_str().chars().take(19).collect()
        } else {
            tags.join(", ")
        },
        size: row.size,
        selected: selected && !row.recovery,
        note: row.recovery.then_some(KEPT),
    }
}

/// The groups in the order of the review. Empty ones are left out.
pub(crate) fn reclaimable(inventory: &Inventory) -> Vec<Group> {
    use GroupKind as G;
    let stopped =
        |row: &&ContainerRow| matches!(row.state, State::Exited | State::Created | State::Dead);
    let containers = inventory.containers.iter().filter(stopped).map(|row| Item {
        object: Object::Container { id: row.id.clone() },
        name: row.name.clone(),
        size: None,
        selected: true,
        note: None,
    });
    let free = |row: &&ImageRow| inventory.used.is_some_and(|used| !used.contains(&row.id));
    let dangling = inventory.images.iter().filter(|row| row.dangling);
    let unused = inventory.images.iter().filter(|row| !row.dangling);
    let networks = inventory
        .networks
        .iter()
        .filter(|row| !row.builtin && !builtin_network(&row.name))
        .map(|row| Item {
            object: Object::Network { id: row.id.clone() },
            name: row.name.clone(),
            size: None,
            selected: true,
            note: None,
        });
    let volumes = inventory.volumes.iter().map(|row| Item {
        object: Object::Volume {
            name: row.name.clone(),
            created: row.created.clone(),
        },
        name: row.name.as_str().to_owned(),
        size: None,
        selected: false,
        note: None,
    });
    let mut groups = vec![
        group(G::StoppedContainers, true, containers.collect()),
        group(
            G::DanglingImages,
            true,
            dangling.filter(free).map(|row| image(row, true)).collect(),
        ),
        group(
            G::UnusedImages,
            false,
            unused.filter(free).map(|row| image(row, false)).collect(),
        ),
        group(G::UnusedNetworks, true, networks.collect()),
    ];
    let cache = inventory
        .usage
        .iter()
        .find(|usage| usage.kind == UsageKind::BuildCache);
    if let Some(cache) = cache {
        groups.push(Group {
            count: cache.count,
            size: Some(cache.reclaimable),
            ..group(G::BuildCache, false, Vec::new())
        });
    }
    groups.push(group(G::UnusedVolumes, false, volumes.collect()));
    groups.retain(|group| group.count > 0);
    groups
}

/// Commands take this many objects at once.
const BATCH: usize = 64;
const READ: Duration = Duration::from_secs(60);
const GONE: &str = "It is not there any more.";
const NEW_TAG: &str = "This image got another tag since. Review it again.";
const MOVED: &str = "A reviewed tag points elsewhere now. Review it again.";
const RECREATED: &str = "This volume was recreated since. Review it again.";

async fn inventory_of(target: &Target) -> Result<Vec<Group>> {
    let listed = containers::all(target).await?;
    let images = images::all(target).await?.rows;
    let used: Option<HashSet<ImageId>> = images::users(target, &listed)
        .await
        .ok()
        .map(|users| users.into_keys().collect());
    let networks = networks::all(target, Some("dangling=true")).await?.rows;
    let dangling = ["volume", "ls", "--filter", "dangling=true"];
    let dangling = [&dangling[..], &["--format", listing::VOLUMES]].concat();
    let volumes = volume::named(target, &dangling).await?.rows;
    // Only Docker has a build cache, and an unreadable one is not offered.
    let usage = match target.selected()?.info.flavor {
        Flavor::Docker => {
            let args = ["system", "df", "--format", "json"];
            let text = target.read(&args, false).await.unwrap_or_default();
            listing::disk_usage(&text)
        }
        Flavor::Podman => Vec::new(),
    };
    Ok(reclaimable(&Inventory {
        containers: &listed.rows,
        images: &images,
        used: used.as_ref(),
        networks: &networks,
        volumes: &volumes,
        usage: &usage,
    }))
}

/// What can be cleaned up, for the page.
pub(super) async fn report(target: &Target) -> Result<Vec<Group>> {
    inventory_of(target).await
}

/// One reviewed object and what was true of it.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Doomed {
    object: Object,
    name: String,
    /// A container that was running at the review.
    force: bool,
}

impl Doomed {
    fn id(&self) -> &str {
        match &self.object {
            Object::Container { id } => id.as_str(),
            Object::Image { id, .. } => id.as_str(),
            Object::Network { id } => id.as_str(),
            Object::Volume { name, .. } => name.as_str(),
        }
    }
}

/// What a review shows and the approval removes, and nothing else.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Cleanup {
    items: Vec<Doomed>,
    /// `container rm --volumes`
    anonymous: bool,
    /// The build cache has no IDs.
    cache: bool,
    #[serde(skip)]
    pub(super) lines: Vec<String>,
    #[serde(skip)]
    pub(super) warnings: Vec<String>,
}

impl Cleanup {
    pub(super) fn has_volumes(&self) -> bool {
        let volume = |item: &Doomed| matches!(item.object, Object::Volume { .. });
        self.items.iter().any(volume)
    }

    /// The single volume of a removal.
    pub(super) fn volume(&self) -> Option<&str> {
        match self.items.as_slice() {
            [item] if self.has_volumes() => Some(item.id()),
            _ => None,
        }
    }

    /// The review of the removal of the listed objects.
    pub(super) async fn remove(
        target: &Target,
        kind: RemoveKind,
        ids: &[String],
        force: bool,
        anonymous: bool,
    ) -> Result<Self> {
        let mut plan = Cleanup {
            anonymous: anonymous && kind == RemoveKind::Container,
            ..Cleanup::default()
        };
        match kind {
            RemoveKind::Container => plan.containers(target, ids, force).await?,
            RemoveKind::Image => plan.images(target, ids).await?,
            RemoveKind::Volume => plan.volumes(target, ids).await?,
            RemoveKind::Network => plan.networks(target, ids).await?,
        }
        Ok(plan)
    }

    async fn containers(&mut self, target: &Target, ids: &[String], force: bool) -> Result<()> {
        let found = containers::all(target).await?.rows;
        for id in ids {
            let row = found.iter().find(|row| row.id.as_str() == id);
            let row = row.context("No such container on this engine. Refresh the list.")?;
            let running = matches!(
                row.state,
                State::Running | State::Restarting | State::Paused
            );
            ensure!(
                force || !running,
                "{} is running. Stop it first, or remove it while stopping it.",
                row.name
            );
            self.lines.push(format!("Remove container {}", row.name));
            if running {
                let warning = format!("{} is running and will be stopped first.", row.name);
                self.warnings.push(warning);
            }
            self.items.push(Doomed {
                object: Object::Container { id: row.id.clone() },
                name: row.name.clone(),
                force: running,
            });
        }
        self.lines.push(
            "Files written inside a container are deleted. Named volumes and images are kept."
                .into(),
        );
        if self.anonymous {
            self.lines
                .push("Their anonymous volumes are deleted too.".into());
        }
        Ok(())
    }

    async fn images(&mut self, target: &Target, ids: &[String]) -> Result<()> {
        let found = images::all(target).await?.rows;
        let rollbacks = ["container", "ls", "--all", "--no-trunc", "--filter"];
        let rest = [
            "label=io.rs-termix.previous",
            "--format",
            listing::ROLLBACKS,
        ];
        let args = [&rollbacks[..], &rest[..]].concat();
        let rollbacks = match target.read_whole(&args, listing::LISTING_LIMIT).await {
            Ok(text) => listing::rollbacks(&text),
            Err(_) => Vec::new(),
        };
        for id in ids {
            let row = found.iter().find(|row| row.id.as_str() == id);
            let row = row.context("No such image on this engine. Refresh the list.")?;
            let tags: Vec<_> = row.tags.iter().map(ImageRef::as_str).collect();
            let name = if tags.is_empty() {
                short(id)
            } else {
                tags.join(", ")
            };
            self.lines.push(format!("Remove image {name}"));
            if row.recovery {
                let mut services: Vec<_> = rollbacks
                    .iter()
                    .filter(|(previous, ..)| *previous == row.id)
                    .map(|(_, p, s)| format!("{} / {}", p.as_str(), s.as_str()))
                    .collect();
                services.sort();
                services.dedup();
                let of = match services.is_empty() {
                    true => "a Compose update".into(),
                    false => services.join(", "),
                };
                self.warnings
                    .push(format!("Includes the rollback copy of {of}."));
            }
            self.items.push(Doomed {
                object: Object::Image {
                    id: row.id.clone(),
                    tags: row.tags.clone(),
                },
                name,
                force: false,
            });
        }
        self.lines
            .push("You need to pull or build an image again to use it.".into());
        Ok(())
    }

    async fn volumes(&mut self, target: &Target, ids: &[String]) -> Result<()> {
        let found = volume::details(target).await?.rows;
        for id in ids {
            let row = found.iter().find(|row| row.name.as_str() == id);
            let row = row.context("No such volume on this engine. Refresh the list.")?;
            ensure!(
                row.created.is_some(),
                "The engine does not say when this volume was created, so it cannot be removed safely."
            );
            self.lines.push(format!("Delete volume {id}"));
            self.items.push(Doomed {
                object: Object::Volume {
                    name: row.name.clone(),
                    created: row.created.clone(),
                },
                name: id.clone(),
                force: false,
            });
        }
        self.warnings
            .push("All data in the volume is permanently deleted. It cannot be undone.".into());
        Ok(())
    }

    async fn networks(&mut self, target: &Target, ids: &[String]) -> Result<()> {
        let found = networks::all(target, None).await?.rows;
        for id in ids {
            let row = found.iter().find(|row| row.id.as_str() == id);
            let row = row.context("No such network on this engine. Refresh the list.")?;
            ensure!(
                !row.builtin,
                "bridge, host, none and podman belong to the engine and cannot be removed."
            );
            self.lines.push(format!("Remove network {}", row.name));
            self.items.push(Doomed {
                object: Object::Network { id: row.id.clone() },
                name: row.name.clone(),
                force: false,
            });
        }
        Ok(())
    }

    /// The review of a clean up of whole groups. Rollback copies are left out.
    pub(super) async fn prune(target: &Target, chosen: &[GroupKind]) -> Result<Self> {
        let mut plan = Cleanup::default();
        let (mut counts, mut size, mut unnamed) = ([0usize; 4], 0u64, 0usize);
        for group in inventory_of(target).await? {
            if !chosen.contains(&group.kind) {
                continue;
            }
            if group.kind == GroupKind::BuildCache {
                plan.cache = true;
                size = size.saturating_add(group.size.unwrap_or(0));
                continue;
            }
            for item in group.items {
                if item.note == Some(KEPT) {
                    continue;
                }
                let (kind, label) = match &item.object {
                    Object::Container { .. } => (0, "Container"),
                    Object::Image { .. } => (1, "Image"),
                    Object::Network { .. } => (2, "Network"),
                    Object::Volume { created: None, .. } => {
                        unnamed += 1;
                        continue;
                    }
                    Object::Volume { .. } => (3, "Volume"),
                };
                counts[kind] += 1;
                size = size.saturating_add(item.size.unwrap_or(0));
                plan.lines.push(format!("{label} {}", item.name));
                plan.items.push(Doomed {
                    object: item.object,
                    name: item.name,
                    force: false,
                });
            }
        }
        ensure!(
            !plan.items.is_empty() || plan.cache,
            "There is nothing to clean up. Refresh the list."
        );
        let [containers, images, networks, volumes] = counts;
        let parts: Vec<_> = [
            (containers, "containers"),
            (images, "images"),
            (networks, "networks"),
            (volumes, "volumes"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
        let mut title = match parts.is_empty() {
            true => "Remove the build cache.".into(),
            false => format!("Remove {}.", parts.join(", ")),
        };
        if size > 0 {
            title.push_str(&format!(" Frees about {} MB.", size / 1_000_000));
        }
        title.push_str(" Only the items listed here are removed.");
        plan.lines.insert(0, title);
        if plan.cache {
            plan.lines.push("Build cache".into());
            plan.warnings.push(
                "The build cache has no list of its items. All unused entries are removed.".into(),
            );
        }
        if volumes > 0 {
            let warning = format!("{volumes} volumes with their data are permanently deleted.");
            plan.warnings.push(warning);
        }
        if unnamed > 0 {
            let warning = format!("{unnamed} volumes cannot be identified and are kept.");
            plan.warnings.push(warning);
        }
        Ok(plan)
    }

    /// Remove what was reviewed: containers first, volumes last.
    pub(super) async fn run(self, target: &Target) -> Ended {
        let mut results = Vec::new();
        let mut stopped = None;
        let order: [fn(&Object) -> bool; 4] = [
            |o| matches!(o, Object::Container { .. }),
            |o| matches!(o, Object::Image { .. }),
            |o| matches!(o, Object::Network { .. }),
            |o| matches!(o, Object::Volume { .. }),
        ];
        for (at, wanted) in order.into_iter().enumerate() {
            // The build cache goes before the volumes.
            if at == 3 && self.cache {
                results.push(self.clear_cache(target, &mut stopped).await);
            }
            let items: Vec<_> = self.items.iter().filter(|i| wanted(&i.object)).collect();
            // Only containers that were running are removed with `--force`.
            for force in [false, true] {
                let same: Vec<_> = items.iter().filter(|i| i.force == force).copied().collect();
                for chunk in same.chunks(BATCH) {
                    self.chunk(target, chunk, false, &mut results, &mut stopped)
                        .await;
                }
            }
        }
        let done = results.iter().filter(|r| r.ok).count();
        let mut text = containers::summary("Removed", done, &results);
        if let Some(reason) = &stopped {
            text = format!("Stopped. {reason}\n{text}");
        }
        let mut ended = Ended::done(text);
        ended.failed = stopped.is_some();
        ended.results = results;
        ended
    }

    async fn clear_cache(&self, target: &Target, stopped: &mut Option<String>) -> Outcome {
        let failed = match stopped {
            Some(reason) => Some((reason.clone(), None)),
            None => {
                let done = target.act(
                    &["builder", "prune", "--force"],
                    &[],
                    "Docker build cache removal failed",
                );
                done.await.err().map(|error| {
                    if ends_all(&error) {
                        *stopped = Some(error.to_string());
                    }
                    reason(&error)
                })
            }
        };
        outcome("build-cache", "Build cache".into(), failed)
    }

    /// One command for up to [`BATCH`] objects. When it fails, those that are
    /// still there are tried one by one, to say why each was kept.
    async fn chunk(
        &self,
        target: &Target,
        chunk: &[&Doomed],
        again: bool,
        results: &mut Vec<Outcome>,
        stopped: &mut Option<String>,
    ) {
        let done = |item: &Doomed, failed| outcome(item.id(), item.name.clone(), failed);
        if let Some(reason) = stopped {
            let failed = Some((reason.clone(), None));
            results.extend(chunk.iter().map(|item| done(item, failed.clone())));
            return;
        }
        let (ready, refused) = match timeout(READ, self.check(target, chunk, again)).await {
            Ok(Ok(checked)) => checked,
            Ok(Err(error)) => {
                if ends_all(&error) {
                    *stopped = Some(error.to_string());
                }
                let failed = Some(reason(&error));
                results.extend(chunk.iter().map(|item| done(item, failed.clone())));
                return;
            }
            Err(_) => {
                let failed = Some(("Docker timed out.".to_owned(), None));
                results.extend(chunk.iter().map(|item| done(item, failed.clone())));
                return;
            }
        };
        results.extend(refused.into_iter().map(|(item, why)| done(item, Some(why))));
        if ready.is_empty() {
            return;
        }
        let ready: Vec<&Doomed> = ready.iter().collect();
        let Err(error) = self.command(target, &ready).await else {
            results.extend(ready.iter().map(|item| done(item, None)));
            return;
        };
        let present = match timeout(READ, self.present(target, &ready)).await {
            Ok(Ok(present)) if !ends_all(&error) => present,
            _ => {
                if ends_all(&error) {
                    *stopped = Some(error.to_string());
                }
                let failed = Some(reason(&error));
                results.extend(ready.iter().map(|item| done(item, failed.clone())));
                return;
            }
        };
        let alone = ready.len() == 1;
        for item in ready {
            if !present.contains(item.id()) {
                results.push(done(item, None));
            } else if alone {
                results.push(done(item, Some(reason(&error))));
            } else {
                // Checks the identity again directly before the removal.
                Box::pin(self.chunk(target, &[item], true, results, stopped)).await;
            }
        }
    }

    /// Whether each object is still what was reviewed and free to go. `again`:
    /// a command of ours may already have removed some of its tags.
    async fn check<'a>(
        &self,
        target: &Target,
        chunk: &[&'a Doomed],
        again: bool,
    ) -> Result<Verdict<'a>> {
        let (mut ready, mut refused) = (Vec::new(), Vec::new());
        match chunk.first().map(|item| &item.object) {
            Some(Object::Image { .. }) => {
                let now = images::all(target).await?.rows;
                let found = containers::all(target).await?;
                let users = images::users(target, &found).await?;
                for &item in chunk {
                    let Object::Image { id, tags } = &item.object else {
                        continue;
                    };
                    let row = now.iter().find(|row| row.id == *id);
                    match row {
                        Some(row) if row.tags.iter().any(|tag| !tags.contains(tag)) => {
                            refused.push((item, (NEW_TAG.into(), Some("conflict"))));
                        }
                        Some(row) if !again && tags.iter().any(|tag| !row.tags.contains(tag)) => {
                            refused.push((item, (MOVED.into(), Some("conflict"))));
                        }
                        Some(row) => match users.get(id) {
                            Some(names) => refused.push((item, in_use(target, names))),
                            None => {
                                // A tag that left this image is not removed.
                                let mut left = item.clone();
                                if let Object::Image { tags, .. } = &mut left.object {
                                    tags.retain(|tag| row.tags.contains(tag));
                                }
                                ready.push(left);
                            }
                        },
                        None => refused.push((item, (GONE.into(), Some("no-image")))),
                    }
                }
            }
            Some(Object::Volume { .. }) => {
                let now = volume::details(target).await?.rows;
                for &item in chunk {
                    let Object::Volume { name, created } = &item.object else {
                        continue;
                    };
                    match now.iter().find(|row| row.name == *name) {
                        Some(row) if row.created == *created => ready.push(item.clone()),
                        Some(_) => refused.push((item, (RECREATED.into(), Some("conflict")))),
                        None => refused.push((item, (GONE.into(), Some("no-volume")))),
                    }
                }
            }
            _ => ready.extend(chunk.iter().map(|&item| item.clone())),
        }
        Ok((ready, refused))
    }

    async fn command(&self, target: &Target, ready: &[&Doomed]) -> Result<()> {
        let mut fixed: Vec<&'static str> = Vec::new();
        let mut values: Vec<&dyn Checked> = Vec::new();
        for item in ready {
            match &item.object {
                Object::Container { id } => values.push(id),
                Object::Image { id, tags } if tags.is_empty() => values.push(id),
                Object::Image { tags, .. } => {
                    values.extend(tags.iter().map(|tag| tag as &dyn Checked));
                }
                Object::Network { id } => values.push(id),
                Object::Volume { name, .. } => values.push(name),
            }
        }
        let action = match ready.first().map(|item| &item.object) {
            Some(Object::Container { .. }) => {
                fixed.extend(["container", "rm"]);
                if ready.iter().all(|item| item.force) {
                    fixed.push("--force");
                }
                if self.anonymous {
                    fixed.push("--volumes");
                }
                "Docker container removal failed"
            }
            Some(Object::Image { .. }) => {
                fixed.extend(["image", "rm"]);
                "Docker image removal failed"
            }
            Some(Object::Network { .. }) => {
                fixed.extend(["network", "rm"]);
                "Docker network removal failed"
            }
            Some(Object::Volume { .. }) => {
                fixed.extend(["volume", "rm"]);
                "Docker volume removal failed"
            }
            None => return Ok(()),
        };
        target.act(&fixed, &values, action).await
    }

    /// Which of these are still there.
    async fn present(&self, target: &Target, items: &[&Doomed]) -> Result<HashSet<String>> {
        let mut present = HashSet::new();
        match items.first().map(|item| &item.object) {
            Some(Object::Container { .. }) => {
                let found = containers::all(target).await?.rows;
                present.extend(found.into_iter().map(|row| row.id.as_str().to_owned()));
            }
            Some(Object::Network { .. }) => {
                let found = networks::all(target, None).await?.rows;
                present.extend(found.into_iter().map(|row| row.id.as_str().to_owned()));
            }
            Some(Object::Volume { .. }) => {
                let found = volume::details(target).await?.rows;
                present.extend(found.into_iter().map(|row| row.name.as_str().to_owned()));
            }
            Some(Object::Image { .. }) => {
                let found = images::all(target).await?.rows;
                let now: HashMap<_, _> = found.iter().map(|row| (&row.id, &row.tags)).collect();
                for item in items {
                    let Object::Image { id, tags } = &item.object else {
                        continue;
                    };
                    let kept = now.get(id).is_some_and(|left| {
                        tags.is_empty() || tags.iter().any(|tag| left.contains(tag))
                    });
                    if kept {
                        present.insert(id.as_str().to_owned());
                    }
                }
            }
            None => {}
        }
        Ok(present)
    }
}

/// Those that may be removed, and those that are kept with the reason.
type Verdict<'a> = (
    Vec<Doomed>,
    Vec<(&'a Doomed, (String, Option<&'static str>))>,
);

fn in_use(target: &Target, names: &[String]) -> (String, Option<&'static str>) {
    let mut names: Vec<_> = names.iter().map(String::as_str).take(8).collect();
    names.sort_unstable();
    let mut failure = target.failure(Kind::InUse, None, "");
    failure.append(&format!("Used by {}.", names.join(", ")));
    (failure.to_string(), Some(failure.kind.code()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::listing::{containers, disk_usage, images, networks, volumes};

    fn id(n: u8) -> String {
        format!("{n:064x}")
    }

    #[test]
    fn groups_and_defaults() {
        let container = |n: u8, state: &str| {
            format!(
                "[\"{}\",\"c{n}\",\"demo:v1\",\"{state}\",\"x\",\"\",\"2026-12-25 12:28:16 +0000 UTC\",\"\",\"\"]\n",
                id(n)
            )
        };
        let states = ["running", "exited", "created", "dead", "paused", "odd"];
        let text: String = states
            .iter()
            .zip(1..)
            .map(|(state, n)| container(n, state))
            .collect();
        let containers = containers(&text).rows;
        let image = |n: u8, name: &str, tag: &str| {
            format!(
                "[\"sha256:{}\",\"{name}\",\"{tag}\",\"2026-12-16 01:13:48 +0000 UTC\",\"10MB\"]\n",
                id(n)
            )
        };
        let images = images(
            &[
                image(1, "demo", "v1"),
                image(2, "<none>", "<none>"),
                image(3, "demo", "v0"),
                image(4, "rs-termix-recovery", &id(4)),
                image(5, "<none>", "<none>"),
            ]
            .concat(),
        )
        .rows;
        let networks = networks(&format!(
            "[\"{}\",\"old\",\"bridge\",\"false\"]\n[\"{}\",\"none\",\"null\",\"false\"]\n",
            id(1),
            id(2)
        ))
        .rows;
        let volumes = volumes("[\"data\",\"local\"]\n").rows;
        let usage = disk_usage(
            "{\"Type\":\"Build Cache\",\"TotalCount\":\"7\",\"Active\":\"0\",\"Size\":\"2GB\",\"Reclaimable\":\"1GB\"}",
        );
        let used = [1, 5]
            .map(|n| ImageId::reported(&id(n)).unwrap())
            .into_iter()
            .collect();
        let mut inventory = Inventory {
            containers: &containers,
            images: &images,
            used: Some(&used),
            networks: &networks,
            volumes: &volumes,
            usage: &usage,
        };
        let groups = reclaimable(&inventory);
        let shape: Vec<_> = groups
            .iter()
            .map(|g| (g.kind, g.selected, g.confirm, g.count, g.size))
            .collect();
        use GroupKind as G;
        assert_eq!(
            shape,
            [
                (G::StoppedContainers, true, false, 3, None),
                (G::DanglingImages, true, false, 1, Some(10_000_000)),
                (G::UnusedImages, false, false, 2, Some(20_000_000)),
                (G::UnusedNetworks, true, false, 1, None),
                (G::BuildCache, false, false, 7, Some(1_000_000_000)),
                (G::UnusedVolumes, false, true, 1, None),
            ]
        );
        assert_eq!(groups[0].items[0].name, "c2");
        let recovery = &groups[2].items[1];
        assert_eq!((recovery.note, recovery.selected), (Some(KEPT), false));
        for group in &groups {
            assert!(
                group
                    .items
                    .iter()
                    .all(|item| item.selected == group.selected)
            );
        }
        // Without knowing what is in use, no image is offered.
        inventory.used = None;
        let kinds: Vec<_> = reclaimable(&inventory).iter().map(|g| g.kind).collect();
        assert!(!kinds.contains(&G::DanglingImages) && !kinds.contains(&G::UnusedImages));
    }

    #[test]
    fn the_review_names_every_object() {
        let mut texts = [const { String::new() }; 4];
        for n in 0..1500 {
            let id = format!("{n:064x}");
            texts[0] += &format!(
                "[\"{id}\",\"c{n}\",\"demo\",\"exited\",\"x\",\"\",\"2026-12-25 12:28:16 +0000 UTC\",\"\",\"\"]\n"
            );
            texts[1] += &format!(
                "[\"sha256:{id}\",\"demo\",\"v{n}\",\"2026-12-16 01:13:48 +0000 UTC\",\"1MB\"]\n"
            );
            texts[2] += &format!("[\"{id}\",\"n{n}\",\"bridge\",\"false\"]\n");
            texts[3] += &format!("[\"v{n}\",\"local\"]\n");
        }
        let groups = reclaimable(&Inventory {
            containers: &containers(&texts[0]).rows,
            images: &images(&texts[1]).rows,
            used: Some(&HashSet::new()),
            networks: &networks(&texts[2]).rows,
            volumes: &volumes(&texts[3]).rows,
            usage: &[],
        });
        assert_eq!(groups.len(), 4);
        for group in groups {
            assert_eq!((group.count, group.items.len()), (1500, 1500));
            assert!(group.items[1499].name.contains("1499"));
        }
    }

    #[test]
    fn a_dangling_image_with_a_recovery_tag_is_never_selected() {
        let row = ImageRow {
            id: ImageId::reported(&id(1)).unwrap(),
            tags: vec![ImageRef::parse("rs-termix-recovery:a").unwrap()],
            dangling: true,
            recovery: true,
            created: 0,
            size: None,
        };
        let groups = reclaimable(&Inventory {
            containers: &[],
            images: &[row],
            used: Some(&HashSet::new()),
            networks: &[],
            volumes: &[],
            usage: &[],
        });
        assert_eq!(groups.len(), 1);
        assert!(!groups[0].items[0].selected);
        assert_eq!(groups[0].size, None);
    }
}
