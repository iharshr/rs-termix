//! Merge policy for a device that syncs unattended.
//!
//! Another device can delete a host or move it to a new destination while this device has
//! something to lose: an attached key, scripts, folders or its own edits. Such a change is
//! held. The merge sees this device's host as unchanged, so the remote version is published
//! as it was and every other record syncs. This device keeps its own version, with the old
//! ancestor for that host, so the next merge finds the same pending change again until
//! [`resolve`] settles it or both devices agree. That ancestor keeps only the host itself:
//! the remote change already removed its scripts and folders there, so if the host returns,
//! the ones saved here merge as additions instead of being deleted.
use super::*;

/// Device state that a snapshot cannot carry and a merge must not destroy.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DeviceData {
    /// Hosts with an attached private key.
    pub host_keys: BTreeSet<String>,
    /// Saved scripts per host, including any that are excluded from the snapshot.
    pub host_scripts: BTreeMap<String, usize>,
    /// Network profiles with a saved login, passphrase, certificate or key. These are bound
    /// to the profile ID, so such a profile never takes over the ID of an equal remote one.
    pub network_logins: BTreeSet<String>,
}
impl fmt::Debug for DeviceData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceData { <redacted> }")
    }
}

/// The scripts and folders that one side saved for a host. Sensitive; Debug redacts them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HostData {
    /// Scripts in ID order.
    pub scripts: Vec<Script>,
    /// Folder paths in order.
    pub folders: Vec<String>,
}
impl HostData {
    fn of(s: &Snapshot, id: &str) -> Self {
        Self {
            scripts: s
                .scripts
                .iter()
                .filter(|v| v.host_id == id)
                .cloned()
                .collect(),
            folders: s.bookmarks.get(id).cloned().unwrap_or_default(),
        }
    }
}
impl fmt::Debug for HostData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HostData { <redacted> }")
    }
}

/// A remote host deletion or new destination that was not applied on this device.
///
/// Both versions passed snapshot validation. They are sensitive; Debug redacts them.
#[derive(Clone, PartialEq, Eq)]
pub struct HeldChange {
    /// Stable host ID.
    pub id: String,
    /// Host name on this device, or the last shared name if it was deleted here.
    pub label: String,
    /// What the other device did: `Deleted`, or `Modified` when the address, port or
    /// username changed.
    pub change: Change,
    /// Whether this device also changed or deleted the host itself.
    pub edited: bool,
    /// This device's version, or `None` if it was deleted here.
    pub local: Option<Profile>,
    /// The other device's version, or `None` if it was deleted there.
    pub remote: Option<Profile>,
    /// Whether a private key is attached here.
    pub key: bool,
    /// Scripts saved for the host here.
    pub scripts: usize,
    /// Folders saved for the host here.
    pub folders: usize,
    /// Contents of the scripts and folders here, so a decision covers exactly these.
    /// Scripts that are excluded from the snapshot are only counted in `scripts`.
    pub local_data: HostData,
    /// The other device's scripts and folders for the host. `KeepMine` removes them.
    pub remote_data: HostData,
}
impl fmt::Debug for HeldChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeldChange")
            .field("change", &self.change)
            .finish_non_exhaustive()
    }
}

/// The user's answer to a [`HeldChange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Publish this device's host, folders and scripts over the other device's change and
    /// over the scripts and folders saved there.
    KeepMine,
    /// Apply the other device's change. Folders and scripts saved here are dropped, and
    /// so is an attached key unless the destination stays the same.
    AcceptTheirs,
}

/// The three snapshots to store after a conflict-free merge. They are equal unless
/// a change is held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPlan {
    /// The complete merge, for the remote.
    pub published: Snapshot,
    /// The new state of this device.
    pub applied: Snapshot,
    /// The common ancestor for this device's next merge.
    pub base: Snapshot,
    /// Changes waiting for a decision, in host ID order.
    pub held: Vec<HeldChange>,
    /// Local records that took over the ID of an identical remote record.
    pub adopted: usize,
}

/// Outcome of [`reconcile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconciled {
    /// Nothing conflicts; some changes may still be held.
    Ready(Box<SyncPlan>),
    /// Nothing may be published or applied.
    Conflicts(Vec<Conflict>),
}

/// Merge for an unattended sync.
///
/// Records that both devices created independently with the same content take the ID that
/// is already published, and local references follow. Records that share an endpoint or
/// name but differ, or whose ID change would drop a key or login, are reported as
/// duplicates. Snapshots without workspace data never change IDs.
pub fn reconcile(
    ancestor: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    device: &DeviceData,
) -> Result<Reconciled, Error> {
    settle(ancestor, local, remote, device, None)
}

/// [`reconcile`], with the user's decision about one held change. Other holds remain.
///
/// `held` must be exactly what the user reviewed. If either version of the host, its
/// scripts or its folders has changed since, or a key was attached or removed here, the
/// result is [`Error::StaleDecision`].
pub fn resolve(
    ancestor: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    device: &DeviceData,
    held: &HeldChange,
    decision: Decision,
) -> Result<Reconciled, Error> {
    settle(ancestor, local, remote, device, Some((held, decision)))
}

fn settle(
    ancestor: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    device: &DeviceData,
    decision: Option<(&HeldChange, Decision)>,
) -> Result<Reconciled, Error> {
    let (mut local, adopted) = adopt(ancestor, local, remote, device)?;
    let mut remote = remote.clone();
    join_moves(ancestor, &mut local, &mut remote);
    let mut held = pending(ancestor, &local, &remote, device);
    // The side listed here is merged as if it had not touched the host.
    let mut ignore_local: BTreeSet<String> = held.iter().map(|h| h.id.clone()).collect();
    let mut ignore_remote = BTreeSet::new();
    if let Some((reviewed, decision)) = decision {
        let index = held.iter().position(|h| h == reviewed);
        held.remove(index.ok_or(Error::StaleDecision)?);
        if decision == Decision::KeepMine {
            ignore_local.remove(&reviewed.id);
            ignore_remote.insert(reviewed.id.clone());
        }
    }
    let outcome = merge(
        ancestor,
        &keep_hosts(&local, ancestor, &ignore_local)?,
        &keep_hosts(&remote, ancestor, &ignore_remote)?,
    )?;
    if !outcome.conflicts().is_empty() {
        return Ok(Reconciled::Conflicts(outcome.conflicts));
    }
    let published = outcome.into_snapshot()?;
    let inputs = [ancestor, &local, &remote];
    let conflicts = duplicates(&published, inputs);
    if !conflicts.is_empty() {
        return Ok(Reconciled::Conflicts(conflicts));
    }
    let ids = held.iter().map(|h| h.id.clone()).collect();
    let applied = keep_hosts(&published, &local, &ids)?;
    // The host may have been recreated elsewhere under a new ID.
    let conflicts = duplicates(&applied, inputs);
    if !conflicts.is_empty() {
        return Ok(Reconciled::Conflicts(conflicts));
    }
    // The remote change consumed the scripts and folders of a held host. Left in the
    // ancestor, they would look deleted there if the host returned to its old endpoint.
    let hosts_only = Snapshot {
        bookmarks: BTreeMap::new(),
        scripts: Vec::new(),
        ..ancestor.clone()
    };
    let base = keep_hosts(&published, &hosts_only, &ids)?;
    Ok(Reconciled::Ready(Box::new(SyncPlan {
        published,
        applied,
        base,
        held,
        adopted,
    })))
}

fn find<'a>(s: &'a Snapshot, id: &str) -> Option<&'a Profile> {
    s.profiles.iter().find(|p| p.id == id)
}

/// When both devices moved a host to the same destination and one of them changed nothing
/// else, the other version already contains both edits.
fn join_moves(ancestor: &Snapshot, local: &mut Snapshot, remote: &mut Snapshot) {
    for base in &ancestor.profiles {
        let row = |s: &Snapshot| s.profiles.iter().position(|p| p.id == base.id);
        let (Some(l), Some(r)) = (row(local), row(remote)) else {
            continue;
        };
        let (l, r) = (&mut local.profiles[l], &mut remote.profiles[r]);
        if endpoint(l) != endpoint(r) || endpoint(l) == endpoint(base) {
            continue;
        }
        let only_moved = |p: &Profile| {
            let back = Profile {
                address: base.address.clone(),
                port: base.port,
                username: base.username.clone(),
                ..p.clone()
            };
            back == *base
        };
        if only_moved(l) {
            *l = r.clone();
        } else if only_moved(r) {
            *r = l.clone();
        }
    }
}

/// Remote deletions and moves that would cost this device something, in host ID order.
fn pending(
    ancestor: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    device: &DeviceData,
) -> Vec<HeldChange> {
    ancestor
        .profiles
        .iter()
        .filter_map(|base| {
            let mine = find(local, &base.id);
            let theirs = find(remote, &base.id);
            if mine == theirs || theirs.map(endpoint) == Some(endpoint(base)) {
                return None;
            }
            let local_data = HostData::of(local, &base.id);
            let held = HeldChange {
                id: base.id.clone(),
                label: mine.unwrap_or(base).name.clone(),
                change: Change::between(Some(base), theirs),
                edited: mine != Some(base),
                local: mine.cloned(),
                remote: theirs.cloned(),
                key: device.host_keys.contains(&base.id),
                scripts: device
                    .host_scripts
                    .get(&base.id)
                    .copied()
                    .unwrap_or_default(),
                folders: local_data.folders.len(),
                local_data,
                remote_data: HostData::of(remote, &base.id),
            };
            (held.edited || held.key || held.scripts + held.folders > 0).then_some(held)
        })
        .collect()
}

/// `target`, with the given hosts, their folders and their scripts taken from `source`.
fn keep_hosts(
    target: &Snapshot,
    source: &Snapshot,
    ids: &BTreeSet<String>,
) -> Result<Snapshot, Error> {
    fn pick<T: Clone>(
        target: &[T],
        source: &[T],
        ids: &BTreeSet<String>,
        host: fn(&T) -> &str,
    ) -> Vec<T> {
        let keep = |v: &&T| ids.contains(host(v));
        target
            .iter()
            .filter(|v| !keep(v))
            .chain(source.iter().filter(keep))
            .cloned()
            .collect()
    }
    let mut result = target.clone();
    if ids.is_empty() {
        return Ok(result);
    }
    result.profiles = pick(&target.profiles, &source.profiles, ids, |p| &p.id);
    if target.has_workspace_data() {
        result.scripts = pick(&target.scripts, &source.scripts, ids, |s| &s.host_id);
    }
    result.bookmarks.retain(|id, _| !ids.contains(id));
    for (id, paths) in &source.bookmarks {
        if ids.contains(id) {
            result.bookmarks.insert(id.clone(), paths.clone());
        }
    }
    rebuild(result)
}

/// Validate and sort a snapshot whose records were edited in place.
fn rebuild(s: Snapshot) -> Result<Snapshot, Error> {
    let result = match s.settings {
        Some(settings) => {
            Snapshot::with_workspace(s.profiles, s.bookmarks, s.scripts, s.networks, settings)
        }
        None => Snapshot::with_bookmarks(s.profiles, s.bookmarks),
    }?;
    if s.layout_data {
        result.with_layouts(s.layouts)
    } else {
        Ok(result)
    }
}

type HostKey = (String, u16, String);
fn host_key(p: &Profile) -> HostKey {
    (p.address.to_lowercase(), p.port, p.username.clone())
}
fn script_key(s: &Script) -> (String, String) {
    (s.host_id.clone(), s.name.to_lowercase())
}
fn network_key(n: &Network) -> String {
    n.spec.name.to_lowercase()
}

/// Remote records created since the ancestor and unknown to this device, by natural key.
fn arrivals<T, K: Ord>(
    [base, local, remote]: [&[T]; 3],
    id: fn(&T) -> &str,
    key: fn(&T) -> K,
) -> BTreeMap<K, &T> {
    let known: BTreeSet<_> = base.iter().chain(local).map(id).collect();
    remote
        .iter()
        .filter(|v| !known.contains(id(v)))
        .map(|v| (key(v), v))
        .collect()
}
/// IDs that exist only on this device, so nothing else can refer to them.
fn unpublished<T>([base, local, remote]: [&[T]; 3], id: fn(&T) -> &str) -> BTreeSet<&str> {
    let known: BTreeSet<_> = base.iter().chain(remote).map(id).collect();
    local
        .iter()
        .map(id)
        .filter(|id| !known.contains(id))
        .collect()
}

fn adopt(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    device: &DeviceData,
) -> Result<(Snapshot, usize), Error> {
    // Without workspace data, references to the old ID would stay behind unseen.
    if !local.has_workspace_data() {
        return Ok((local.clone(), 0));
    }
    let mut result = local.clone();
    let mut adopted = 0;

    let rows = [&base.profiles[..], &local.profiles, &remote.profiles];
    let new = arrivals(rows, |p| &p.id, host_key);
    let own = unpublished(rows, |p| &p.id);
    let mut moved: BTreeMap<&str, (&Profile, &Profile)> = BTreeMap::new();
    for (p, out) in local.profiles.iter().zip(&mut result.profiles) {
        // Keys are sealed for one host ID and cannot follow it.
        if !own.contains(p.id.as_str()) || device.host_keys.contains(&p.id) {
            continue;
        }
        if let Some(&target) = new.get(&host_key(p)) {
            let renamed = Profile {
                id: target.id.clone(),
                address: target.address.clone(),
                ..p.clone()
            };
            if renamed == *target {
                moved.insert(&p.id, (p, target));
                *out = renamed;
                adopted += 1;
            }
        }
    }
    let repoint = |e: &mut Endpoint| {
        if let Some((from, to)) = moved.get(e.id.as_str())
            && (e.address.as_str(), e.port, e.username.as_str()) == endpoint(from)
        {
            e.id = to.id.clone();
            e.address = to.address.clone();
        }
    };
    result.bookmarks = std::mem::take(&mut result.bookmarks)
        .into_iter()
        .map(|(id, paths)| {
            let id = moved.get(id.as_str()).map_or(id, |(_, to)| to.id.clone());
            (id, paths)
        })
        .collect();
    for script in &mut result.scripts {
        if let Some((_, to)) = moved.get(script.host_id.as_str()) {
            script.host_id = to.id.clone();
            script.address = to.address.clone();
        }
    }
    for network in &mut result.networks {
        if let Some(host) = &mut network.spec.host {
            repoint(host);
        }
    }
    for layout in result.layouts.values_mut() {
        let mut next = layout.clone();
        for tab in &mut next.tabs {
            if let LayoutTab::Files(e) | LayoutTab::Scripts(e) | LayoutTab::Terminal(e) = tab {
                repoint(e);
            }
        }
        // A stale tab may already name the new ID. Layouts tolerate unknown hosts.
        if next.validate().is_ok() {
            *layout = next;
        }
    }

    let rows = [&base.scripts[..], &local.scripts, &remote.scripts];
    let new = arrivals(rows, |s| &s.id, script_key);
    let own = unpublished(rows, |s| &s.id);
    for script in &mut result.scripts {
        if own.contains(script.id.as_str())
            && let Some(&target) = new.get(&script_key(script))
        {
            let renamed = Script {
                id: target.id.clone(),
                ..script.clone()
            };
            if renamed == *target {
                *script = renamed;
                adopted += 1;
            }
        }
    }

    let rows = [&base.networks[..], &local.networks, &remote.networks];
    let new = arrivals(rows, |n| &n.id, network_key);
    let own = unpublished(rows, |n| &n.id);
    for network in &mut result.networks {
        if own.contains(network.id.as_str())
            && !device.network_logins.contains(&network.id)
            && let Some(&target) = new.get(&network_key(network))
            && target.spec == network.spec
        {
            network.id = target.id.clone();
            adopted += 1;
        }
    }
    if adopted == 0 {
        return Ok((local.clone(), 0));
    }
    Ok((rebuild(result)?, adopted))
}

fn duplicates(result: &Snapshot, [b, l, r]: [&Snapshot; 3]) -> Vec<Conflict> {
    fn find<T: PartialEq, K: Ord>(
        (record, kind): (RecordKind, ConflictKind),
        rows: &[T],
        [b, l, r]: [&[T]; 3],
        id: fn(&T) -> &str,
        label: fn(&T) -> &str,
        key: fn(&T) -> K,
    ) -> Vec<Conflict> {
        let mut groups = BTreeMap::<K, Vec<&T>>::new();
        for row in rows {
            groups.entry(key(row)).or_default().push(row);
        }
        let version = |rows: &[T], wanted: &str| rows.iter().position(|v| id(v) == wanted);
        groups
            .into_values()
            .filter(|group| group.len() > 1)
            .map(|group| {
                let mine = group.iter().position(|v| l.contains(v)).unwrap_or_default();
                let other = id(group[usize::from(mine == 0)]);
                let mine = group[mine];
                let change = |rows: &[T], id: &str| {
                    Change::between(
                        version(b, id).map(|i| &b[i]),
                        version(rows, id).map(|i| &rows[i]),
                    )
                };
                Conflict {
                    record,
                    kind,
                    id: id(mine).to_owned(),
                    other_id: Some(other.to_owned()),
                    label: label(mine).to_owned(),
                    local_change: change(l, id(mine)),
                    remote_change: change(r, other),
                    ancestor: None,
                    local: None,
                    remote: None,
                }
            })
            .collect()
    }
    let mut found = find(
        (RecordKind::Host, ConflictKind::DuplicateEndpoint),
        &result.profiles,
        [&b.profiles, &l.profiles, &r.profiles],
        |p| &p.id,
        |p| &p.name,
        host_key,
    );
    found.extend(find(
        (RecordKind::Script, ConflictKind::DuplicateName),
        &result.scripts,
        [&b.scripts, &l.scripts, &r.scripts],
        |s| &s.id,
        |s| &s.name,
        script_key,
    ));
    found.extend(find(
        (RecordKind::Network, ConflictKind::DuplicateName),
        &result.networks,
        [&b.networks, &l.networks, &r.networks],
        |n| &n.id,
        |n| &n.spec.name,
        network_key,
    ));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, address: &str) -> Profile {
        Profile {
            id: id.into(),
            name: format!("Host {address}"),
            address: address.into(),
            port: 22,
            username: "tester".into(),
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }
    fn script(id: &str, host: &Profile, name: &str) -> Script {
        Script {
            id: id.into(),
            host_id: host.id.clone(),
            address: host.address.clone(),
            port: host.port,
            username: host.username.clone(),
            name: name.into(),
            command: "true".into(),
            directory: String::new(),
        }
    }
    fn pin(host: &Profile) -> Endpoint {
        Endpoint {
            id: host.id.clone(),
            address: host.address.clone(),
            port: host.port,
            username: host.username.clone(),
        }
    }
    fn tunnel(id: &str, host: &Profile, listen_port: u16) -> Network {
        Network {
            id: id.into(),
            spec: NetworkSpec {
                name: "Proxy".into(),
                kind: NetworkKind::Dynamic,
                host: Some(pin(host)),
                listen_port,
                target: String::new(),
                target_port: 0,
                gateway: String::new(),
                protocol: String::new(),
                username: String::new(),
                group: String::new(),
                os: String::new(),
                needs: vec![],
                openvpn: None,
            },
        }
    }
    fn state(
        hosts: &[Profile],
        folders: &[(&str, &str)],
        scripts: &[Script],
        networks: &[Network],
    ) -> Snapshot {
        let mut bookmarks = BTreeMap::<String, Vec<String>>::new();
        for (id, path) in folders {
            let paths = bookmarks.entry((*id).into()).or_default();
            paths.push((*path).into());
        }
        Snapshot::with_workspace(
            hosts.to_vec(),
            bookmarks,
            scripts.to_vec(),
            networks.to_vec(),
            Settings::default(),
        )
        .unwrap()
    }
    fn device(s: &Snapshot, keys: &[&str]) -> DeviceData {
        let mut data = DeviceData {
            host_keys: keys.iter().map(|k| (*k).to_owned()).collect(),
            ..Default::default()
        };
        for script in &s.scripts {
            *data.host_scripts.entry(script.host_id.clone()).or_default() += 1;
        }
        data
    }
    fn ready(b: &Snapshot, l: &Snapshot, r: &Snapshot, d: &DeviceData) -> SyncPlan {
        match reconcile(b, l, r, d).unwrap() {
            Reconciled::Ready(plan) => *plan,
            Reconciled::Conflicts(c) => panic!("unexpected conflicts {c:?}"),
        }
    }
    fn conflicts(b: &Snapshot, l: &Snapshot, r: &Snapshot, d: &DeviceData) -> Vec<Conflict> {
        match reconcile(b, l, r, d).unwrap() {
            Reconciled::Conflicts(c) => c,
            Reconciled::Ready(_) => panic!("expected conflicts"),
        }
    }

    #[test]
    fn remote_removal_or_retarget_of_a_host_with_local_data_is_held() {
        let (a, b, c) = (
            host("a", "a.test"),
            host("b", "b.test"),
            host("c", "c.test"),
        );
        let retargeted = host("a", "moved.test");
        let run = script("s", &a, "Run");
        // (folders, scripts, keys, held)
        for (folders, scripts, keys, expect) in [
            (vec![], vec![], vec![], false),
            (vec![], vec![], vec!["a"], true),
            (vec![], vec![], vec!["b"], false),
            (vec![("a", "/srv")], vec![], vec![], true),
            (vec![], vec![run.clone()], vec![], true),
            (vec![("a", "/srv")], vec![run], vec!["a"], true),
        ] {
            let base = state(&[a.clone(), b.clone()], &folders, &scripts, &[]);
            // An unrelated local edit and an unrelated remote addition must both sync.
            let mut edited = b.clone();
            edited.name = "Renamed".into();
            let local = state(&[a.clone(), edited.clone()], &folders, &scripts, &[]);
            for next in [None, Some(retargeted.clone())] {
                let mut hosts = vec![b.clone(), c.clone()];
                hosts.extend(next.clone());
                let remote = state(&hosts, &[], &[], &[]);
                let data = device(&local, &keys);
                let plan = ready(&base, &local, &remote, &data);

                let mut published = vec![edited.clone(), c.clone()];
                published.extend(next.clone());
                assert_eq!(plan.published, state(&published, &[], &[], &[]));
                if !expect {
                    assert!(plan.held.is_empty());
                    assert_eq!(plan.applied, plan.published);
                    assert_eq!(plan.base, plan.published);
                    continue;
                }
                let kept = [a.clone(), edited.clone(), c.clone()];
                assert_eq!(plan.applied, state(&kept, &folders, &scripts, &[]));
                assert_eq!(plan.held.len(), 1);
                let held = &plan.held[0];
                assert_eq!((held.id.as_str(), &held.label), ("a", &a.name));
                assert_eq!(held.change == Change::Modified, next.is_some());
                assert_eq!(held.key, keys.contains(&"a"));
                assert_eq!((held.scripts, held.folders), (scripts.len(), folders.len()));
                assert!(!format!("{plan:?}").contains(&a.name));

                // The decision stays pending without another change to any snapshot.
                let again = ready(&plan.base, &plan.applied, &plan.published, &data);
                assert_eq!(again, plan);
                // Later remote edits still arrive.
                let mut later = published.clone();
                later[1].name = "Later".into();
                let next_plan = ready(
                    &plan.base,
                    &plan.applied,
                    &state(&later, &[], &[], &[]),
                    &data,
                );
                assert!(next_plan.applied.profiles.contains(&later[1]));
                assert!(next_plan.applied.profiles.contains(&a));

                // Making the same change here accepts it.
                let accepted = ready(&plan.base, &plan.published, &plan.published, &data);
                assert!(accepted.held.is_empty());
                assert_eq!(accepted.applied, plan.published);
                assert_eq!(accepted.base, plan.published);
            }
        }
    }

    #[test]
    fn hold_works_without_workspace_data() {
        let base = Snapshot::new(vec![host("a", "a.test")]).unwrap();
        let data = DeviceData {
            host_scripts: BTreeMap::from([("a".into(), 2)]),
            ..Default::default()
        };
        let empty = Snapshot::new(vec![]).unwrap();
        let plan = ready(&base, &base, &empty, &data);
        assert_eq!(
            (&plan.published, &plan.applied, &plan.base),
            (&empty, &base, &base)
        );
        assert_eq!(plan.held[0].scripts, 2);
    }

    #[test]
    fn held_host_recreated_elsewhere_is_a_typed_conflict() {
        let a = host("a", "same.test");
        let base = state(std::slice::from_ref(&a), &[], &[], &[]);
        let remote = state(&[host("b", "SAME.test")], &[], &[], &[]);
        let found = conflicts(&base, &base, &remote, &device(&base, &["a"]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, ConflictKind::DuplicateEndpoint);
        assert_eq!(
            (found[0].id.as_str(), found[0].other_id.as_deref()),
            ("a", Some("b"))
        );
        assert_eq!(found[0].local_change, Change::Unchanged);
        assert_eq!(found[0].remote_change, Change::Added);
        // Without device data there is nothing to protect.
        let plan = ready(&base, &base, &remote, &DeviceData::default());
        assert_eq!(plan.applied, remote);
    }

    #[test]
    fn identical_records_adopt_the_published_ids_and_keep_references() {
        let empty = Snapshot::new(vec![]).unwrap();
        let theirs = host("remote", "Same.test");
        let mut mine = host("local", "same.test");
        mine.name = theirs.name.clone();
        let layout = |h: &Profile| {
            let layout = Layout {
                tabs: vec![LayoutTab::Dashboard, LayoutTab::Files(pin(h))],
                visible: vec![0],
                stacked: false,
                split: 0.5,
                cross: 0.5,
                assistant: false,
            };
            BTreeMap::from([("Daily".to_owned(), layout)])
        };
        let remote = state(
            std::slice::from_ref(&theirs),
            &[("remote", "/r")],
            &[script("rs", &theirs, "Run")],
            &[tunnel("rn", &theirs, 1080)],
        );
        let local = state(
            std::slice::from_ref(&mine),
            &[("local", "/l")],
            &[script("ls", &mine, "Run"), script("extra", &mine, "Extra")],
            &[tunnel("ln", &mine, 1080)],
        )
        .with_layouts(layout(&mine))
        .unwrap();
        let expected = state(
            std::slice::from_ref(&theirs),
            &[("remote", "/l"), ("remote", "/r")],
            &[
                script("rs", &theirs, "Run"),
                script("extra", &theirs, "Extra"),
            ],
            &[tunnel("rn", &theirs, 1080)],
        )
        .with_layouts(layout(&theirs))
        .unwrap();
        let plan = ready(&empty, &local, &remote, &device(&local, &[]));
        assert_eq!(plan.applied, expected);
        assert_eq!(plan.published, expected);
        assert_eq!(plan.adopted, 3);
        assert!(plan.held.is_empty());
        // Settled on both devices.
        let settled = ready(&expected, &expected, &expected, &DeviceData::default());
        assert_eq!((settled.applied, settled.adopted), (expected, 0));

        // A sealed key cannot move to another ID.
        let found = conflicts(&empty, &local, &remote, &device(&local, &["local"]));
        assert_eq!(found[0].kind, ConflictKind::DuplicateEndpoint);
        assert_eq!(found[0].id, "local");
        assert_eq!(found[0].other_id.as_deref(), Some("remote"));
    }

    #[test]
    fn different_records_with_one_name_are_typed_conflicts() {
        let h = host("h", "h.test");
        let base = state(std::slice::from_ref(&h), &[], &[], &[]);
        let mut other = script("rs", &h, "RUN");
        other.command = "false".into();
        let local = state(
            std::slice::from_ref(&h),
            &[],
            &[script("ls", &h, "Run")],
            &[tunnel("ln", &h, 1080)],
        );
        let remote = state(
            std::slice::from_ref(&h),
            &[],
            &[other],
            &[tunnel("rn", &h, 1081)],
        );
        let found = conflicts(&base, &local, &remote, &DeviceData::default());
        let ids: Vec<_> = found
            .iter()
            .map(|c| (c.record, c.kind, c.id.as_str(), c.other_id.as_deref()))
            .collect();
        assert_eq!(
            ids,
            [
                (
                    RecordKind::Script,
                    ConflictKind::DuplicateName,
                    "ls",
                    Some("rs")
                ),
                (
                    RecordKind::Network,
                    ConflictKind::DuplicateName,
                    "ln",
                    Some("rn")
                ),
            ]
        );
        assert_eq!(found[0].label, "Run");

        // An identical definition is adopted unless a saved login belongs to it.
        let local = state(std::slice::from_ref(&h), &[], &[], &[tunnel("ln", &h, 1)]);
        let remote = state(std::slice::from_ref(&h), &[], &[], &[tunnel("rn", &h, 1)]);
        let plan = ready(&base, &local, &remote, &DeviceData::default());
        assert_eq!(plan.applied, remote);
        let login = DeviceData {
            network_logins: BTreeSet::from(["ln".into()]),
            ..Default::default()
        };
        assert_eq!(conflicts(&base, &local, &remote, &login).len(), 1);
    }

    #[test]
    fn local_replacement_of_a_published_host_is_not_undone() {
        let old = host("old", "h.test");
        let base = state(std::slice::from_ref(&old), &[], &[], &[]);
        let local = state(&[host("new", "h.test")], &[], &[], &[]);
        let plan = ready(&base, &local, &base, &DeviceData::default());
        assert_eq!((plan.published, plan.adopted), (local, 0));
    }

    fn decide(
        [b, l, r]: [&Snapshot; 3],
        d: &DeviceData,
        held: &HeldChange,
        decision: Decision,
    ) -> SyncPlan {
        match resolve(b, l, r, d, held, decision).unwrap() {
            Reconciled::Ready(plan) => *plan,
            Reconciled::Conflicts(c) => panic!("unexpected conflicts {c:?}"),
        }
    }

    #[test]
    fn any_edit_of_a_held_host_stays_held_and_can_be_settled_either_way() {
        let (a, b) = (host("a", "a.test"), host("b", "b.test"));
        let run = script("s", &a, "Run");
        let base = state(
            &[a.clone(), b.clone()],
            &[("a", "/srv")],
            std::slice::from_ref(&run),
            &[],
        );
        let mut pinned = a.clone();
        pinned.pinned = true;
        let mut renamed = a.clone();
        renamed.name = "Mine".into();
        let elsewhere = host("a", "elsewhere.test");
        let mut edited_run = run.clone();
        edited_run.command = "false".into();
        let extra = script("s2", &a, "Extra");
        let one = |s: &Script| vec![s.clone()];
        // (host here, folders, scripts, key)
        let edits = [
            (Some(pinned), vec![("a", "/srv")], one(&run), true),
            (Some(renamed.clone()), vec![("a", "/srv")], one(&run), true),
            (
                Some(a.clone()),
                vec![("a", "/srv"), ("a", "/new")],
                one(&run),
                true,
            ),
            (Some(a.clone()), vec![], one(&run), true),
            (Some(a.clone()), vec![("a", "/srv")], one(&edited_run), true),
            (
                Some(a.clone()),
                vec![("a", "/srv")],
                vec![run.clone(), extra],
                true,
            ),
            // Moving or deleting the host drops its attachments. The decision remains.
            (Some(elsewhere), vec![], vec![], false),
            (Some(renamed), vec![], vec![], false),
            (None, vec![], vec![], false),
        ];
        let mut moved = host("a", "moved.test");
        moved.name = "Theirs".into();
        for (mine, folders, scripts, key) in edits {
            for theirs in [None, Some(moved.clone())] {
                if mine == theirs {
                    continue;
                }
                // Both sides also change unrelated records.
                let mut other = b.clone();
                other.name = "Edited here".into();
                let added = host("c", "c.test");
                let mut ours = vec![other.clone()];
                ours.extend(mine.clone());
                let mut remote_hosts = vec![b.clone(), added.clone()];
                remote_hosts.extend(theirs.clone());
                let local = state(&ours, &folders, &scripts, &[]);
                let remote = match &theirs {
                    Some(t) => state(
                        &remote_hosts,
                        &[("a", "/theirs")],
                        &[script("t", t, "Theirs")],
                        &[],
                    ),
                    None => state(&remote_hosts, &[], &[], &[]),
                };
                let data = device(&local, if key { &["a"] } else { &[] });
                let plan = ready(&base, &local, &remote, &data);

                assert_eq!(plan.held.len(), 1);
                let held = plan.held[0].clone();
                assert_eq!((&held.local, &held.remote), (&mine, &theirs));
                assert_eq!(held.edited, mine.as_ref() != Some(&a));
                for s in [&plan.published, &plan.applied, &plan.base] {
                    assert!(s.profiles.contains(&other) && s.profiles.contains(&added));
                }
                // Each side keeps its own version in full.
                let ids = BTreeSet::from(["a".to_owned()]);
                let same = |x: &Snapshot, y: &Snapshot| keep_hosts(x, y, &ids).unwrap() == *x;
                assert!(same(&plan.published, &remote));
                assert!(same(&plan.applied, &local));
                // The ancestor keeps the host without the attachments.
                assert!(same(
                    &plan.base,
                    &state(&[a.clone(), b.clone()], &[], &[], &[])
                ));
                let current = [&plan.base, &plan.applied, &plan.published];
                assert_eq!(ready(current[0], current[1], current[2], &data), plan);

                let kept = decide(current, &data, &held, Decision::KeepMine);
                assert!(kept.held.is_empty());
                assert_eq!(kept.published, plan.applied);
                assert_eq!((&kept.applied, &kept.base), (&plan.applied, &plan.applied));
                let accepted = decide(current, &data, &held, Decision::AcceptTheirs);
                assert!(accepted.held.is_empty());
                assert_eq!(accepted.published, plan.published);
                assert_eq!(accepted.applied, plan.published);
                assert_eq!(accepted.base, plan.published);

                // A decision about another version is refused.
                let mut stale = held.clone();
                stale.folders += 1;
                let [b, l, r] = current;
                assert_eq!(
                    resolve(b, l, r, &data, &stale, Decision::AcceptTheirs).unwrap_err(),
                    Error::StaleDecision
                );
                assert_eq!(
                    resolve(
                        &kept.base,
                        &kept.applied,
                        &kept.published,
                        &data,
                        &held,
                        Decision::KeepMine
                    )
                    .unwrap_err(),
                    Error::StaleDecision
                );
            }
        }
    }

    #[test]
    fn local_data_survives_when_the_other_device_undoes_a_held_change() {
        let a = host("a", "one.test");
        let run = script("s", &a, "Run");
        let folders = [("a", "/srv")];
        let base = state(
            std::slice::from_ref(&a),
            &folders,
            std::slice::from_ref(&run),
            &[],
        );
        let back = state(std::slice::from_ref(&a), &[], &[], &[]);
        for keys in [&[][..], &["a"]] {
            let data = device(&base, keys);
            for away in [vec![], vec![host("a", "two.test")]] {
                let away = state(&away, &[], &[], &[]);
                let plan = ready(&base, &base, &away, &data);
                assert_eq!((plan.held.len(), &plan.applied), (1, &base));
                // Several rounds may pass before the host returns without its attachments.
                let plan = ready(&plan.base, &plan.applied, &plan.published, &data);
                let returned = ready(&plan.base, &plan.applied, &back, &data);
                assert!(returned.held.is_empty());
                assert_eq!(returned.applied, base);
                assert_eq!(returned.published, base);
                assert_eq!(returned.base, base);

                // The data that came back with the host is merged, not overwritten.
                let theirs = state(
                    std::slice::from_ref(&a),
                    &[("a", "/theirs")],
                    &[script("t", &a, "Theirs")],
                    &[],
                );
                let returned = ready(&plan.base, &plan.applied, &theirs, &data);
                let both = state(
                    std::slice::from_ref(&a),
                    &[("a", "/srv"), ("a", "/theirs")],
                    &[run.clone(), script("t", &a, "Theirs")],
                    &[],
                );
                assert_eq!((&returned.applied, &returned.published), (&both, &both));

                // Another version of the same script is a conflict, not a silent winner.
                let mut edited = run.clone();
                edited.command = "false".into();
                let theirs = state(std::slice::from_ref(&a), &folders, &[edited], &[]);
                let found = conflicts(&plan.base, &plan.applied, &theirs, &data);
                assert_eq!(found[0].record, RecordKind::Script);
            }
        }
    }

    #[test]
    fn decision_is_bound_to_script_and_folder_contents_on_both_sides() {
        use Decision::{AcceptTheirs, KeepMine};
        let (a, moved) = (host("a", "a.test"), host("a", "moved.test"));
        let side = |h: &Profile, folder: &str, commands: &[&str]| {
            let scripts: Vec<_> = commands
                .iter()
                .enumerate()
                .map(|(i, command)| Script {
                    command: (*command).into(),
                    ..script(&format!("{}{i}", h.address), h, &format!("Run {i}"))
                })
                .collect();
            state(std::slice::from_ref(h), &[("a", folder)], &scripts, &[])
        };
        let local = side(&a, "/srv", &["true"]);
        let remote = side(&moved, "/theirs", &["true"]);
        let data = device(&local, &[]);
        let plan = ready(&local, &local, &remote, &data);
        let held = &plan.held[0];
        assert_eq!((held.scripts, held.folders), (1, 1));
        assert_eq!(held.remote_data.scripts, remote.scripts);
        assert_eq!(held.remote_data.folders, ["/theirs"]);
        let debug = format!("{held:?} {:?}", held.remote_data);
        assert!(!debug.contains("theirs") && !debug.contains("true"));
        for (l, r) in [
            (side(&a, "/srv", &["false"]), remote.clone()),
            (side(&a, "/other", &["true"]), remote.clone()),
            (local.clone(), side(&moved, "/theirs", &["false"])),
            (local.clone(), side(&moved, "/other", &["true"])),
            (local.clone(), side(&moved, "/theirs", &["true", "true"])),
        ] {
            let now = ready(&plan.base, &l, &r, &data).held.remove(0);
            for decision in [KeepMine, AcceptTheirs] {
                assert_eq!(
                    resolve(&plan.base, &l, &r, &data, held, decision).unwrap_err(),
                    Error::StaleDecision
                );
                // The current version can be settled.
                let done = decide([&plan.base, &l, &r], &data, &now, decision);
                let expected = if decision == KeepMine { &l } else { &r };
                assert_eq!((&done.published, &done.applied), (expected, expected));
            }
        }
    }

    #[test]
    fn recreated_host_conflict_ends_when_either_copy_is_deleted() {
        let a = host("a", "same.test");
        let base = state(
            std::slice::from_ref(&a),
            &[("a", "/srv")],
            &[script("s", &a, "Run")],
            &[],
        );
        let empty = state(&[], &[], &[], &[]);
        let recreated = state(&[host("b", "same.test")], &[], &[], &[]);
        for keys in [&[][..], &["a"]] {
            let data = device(&base, keys);
            let held = ready(&base, &base, &empty, &data);
            // Before the hold was stored, and after.
            for ancestor in [&base, &held.base] {
                let found = conflicts(ancestor, &base, &recreated, &data);
                assert_eq!(found[0].kind, ConflictKind::DuplicateEndpoint);
                assert_ne!(found[0].local_change, Change::Added);
                // Deleting the new copy there leaves everything here, on hold.
                let kept = ready(ancestor, &base, &empty, &data);
                assert_eq!((kept.held.len(), &kept.applied), (1, &base));
                // Deleting this device's copy takes the new one.
                let taken = ready(ancestor, &empty, &recreated, &DeviceData::default());
                assert_eq!((taken.held.len(), &taken.applied), (0, &recreated));
            }
        }
    }

    #[test]
    fn one_decision_leaves_other_holds_pending() {
        let hosts = [host("a", "a.test"), host("b", "b.test")];
        let base = state(&hosts, &[], &[], &[]);
        let empty = state(&[], &[], &[], &[]);
        let data = device(&base, &["a", "b"]);
        let plan = ready(&base, &base, &empty, &data);
        assert_eq!(plan.held.len(), 2);
        for decision in [Decision::KeepMine, Decision::AcceptTheirs] {
            let next = decide([&base, &base, &empty], &data, &plan.held[0], decision);
            assert_eq!(next.held, plan.held[1..]);
            assert!(next.applied.profiles.contains(&hosts[1]));
            let kept = decision == Decision::KeepMine;
            assert_eq!(next.applied.profiles.contains(&hosts[0]), kept);
            assert_eq!(next.published.profiles.contains(&hosts[0]), kept);
            assert!(!next.published.profiles.contains(&hosts[1]));
        }
    }

    #[test]
    fn entering_the_new_destination_accepts_the_other_fields() {
        let base = state(&[host("a", "a.test")], &[], &[], &[]);
        let mut only_moved = host("a", "a.test");
        only_moved.address = "moved.test".into();
        let mut moved_and_renamed = only_moved.clone();
        moved_and_renamed.name = "New name".into();
        let (short, full) = (
            state(&[only_moved], &[], &[], &[]),
            state(&[moved_and_renamed.clone()], &[], &[], &[]),
        );
        for (local, remote) in [(&short, &full), (&full, &short)] {
            let plan = ready(&base, local, remote, &device(local, &["a"]));
            assert!(plan.held.is_empty());
            assert_eq!((&plan.published, &plan.applied), (&full, &full));
        }
        // Competing names at the same destination are held, not lost.
        let mut other = moved_and_renamed;
        other.name = "Another name".into();
        let other = state(&[other], &[], &[], &[]);
        let plan = ready(&base, &full, &other, &device(&full, &["a"]));
        assert!(plan.held[0].edited);
        assert_eq!((&plan.published, &plan.applied), (&other, &full));
    }

    #[test]
    fn accepting_also_settles_a_host_recreated_under_a_new_id() {
        let base = state(&[host("a", "same.test")], &[], &[], &[]);
        let empty = state(&[], &[], &[], &[]);
        let remote = state(&[host("b", "same.test")], &[], &[], &[]);
        let data = device(&base, &["a"]);
        let held = ready(&base, &base, &empty, &data).held.remove(0);
        let plan = decide(
            [&base, &base, &remote],
            &data,
            &held,
            Decision::AcceptTheirs,
        );
        assert_eq!((plan.applied, plan.held.len()), (remote, 0));
    }

    /// Every combination of absent, original, renamed and retargeted on three sides, with
    /// and without a local key. Nothing may lose an update or drop protected local data.
    #[test]
    fn exhaustive_single_host_merges_never_lose_data() {
        let mut renamed = host("a", "one.test");
        renamed.name = "Renamed".into();
        let versions = [
            None,
            Some(host("a", "one.test")),
            Some(renamed),
            Some(host("a", "two.test")),
        ];
        let snap = |v: &Option<Profile>| state(v.as_slice(), &[], &[], &[]);
        for b in &versions {
            for l in &versions {
                for r in &versions {
                    for key in [false, true] {
                        let data = DeviceData {
                            host_keys: (key && l.is_some())
                                .then(|| "a".to_owned())
                                .into_iter()
                                .collect(),
                            ..Default::default()
                        };
                        let (base, local, remote) = (snap(b), snap(l), snap(r));
                        let both_changed = l != b && r != b && l != r;
                        // The other device deleted or moved a host that both knew.
                        let moved =
                            b.is_some() && r.as_ref().map(endpoint) != b.as_ref().map(endpoint);
                        let outcome = reconcile(&base, &local, &remote, &data).unwrap();
                        let Reconciled::Ready(plan) = outcome else {
                            assert!(both_changed && !moved);
                            continue;
                        };
                        assert!(!both_changed || moved);
                        let hold = moved && l != r && (l != b || key);
                        assert_eq!(plan.held.len(), usize::from(hold));
                        if hold {
                            assert_eq!(plan.published, remote);
                            assert_eq!(plan.applied, local);
                            assert_eq!(plan.base, base);
                        } else {
                            assert_eq!(plan.published, if l == b { remote } else { local });
                            assert_eq!(plan.applied, plan.published);
                            assert_eq!(plan.base, plan.published);
                        }
                        // Replaying the result changes nothing.
                        let again = ready(&plan.base, &plan.applied, &plan.published, &data);
                        assert_eq!(again, *plan);
                    }
                }
            }
        }
    }
}
