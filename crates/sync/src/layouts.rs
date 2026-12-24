//! Bounded workspace arrangements containing only pinned destinations and pane state.
use super::{BTreeMap, BTreeSet, ConflictKind, Endpoint, Error, Snapshot};
use serde::{Deserialize, Serialize};
use std::fmt;

/// A portable pane category, optionally pinned to an exact SSH endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum LayoutTab {
    /// Dashboard.
    Dashboard,
    /// File browser.
    Files(Endpoint),
    /// Saved scripts.
    Scripts(Endpoint),
    /// Terminal connection definition; contains no session state.
    Terminal(Endpoint),
    /// Account.
    Account,
    /// Docker.
    Docker,
    /// Projects.
    Projects,
    /// Network.
    Network,
    /// MCP.
    Mcp,
    /// Import.
    Import,
}

/// Saved workspace geometry and pane definitions, without commands or drafts.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// Ordered tabs, with exactly one dashboard.
    pub tabs: Vec<LayoutTab>,
    /// One to four unique tab indices.
    pub visible: Vec<usize>,
    /// Stacked split orientation.
    pub stacked: bool,
    /// Primary split ratio.
    pub split: f32,
    /// Secondary split ratio.
    pub cross: f32,
    /// Assistant pane visibility.
    pub assistant: bool,
}
impl PartialEq for Layout {
    fn eq(&self, other: &Self) -> bool {
        self.tabs == other.tabs
            && self.visible == other.visible
            && self.stacked == other.stacked
            && self.assistant == other.assistant
            && self.split.to_bits() == other.split.to_bits()
            && self.cross.to_bits() == other.cross.to_bits()
    }
}
impl Eq for Layout {}
impl fmt::Debug for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Layout { <redacted> }")
    }
}
impl Layout {
    /// Validate an exact saved-layout name without normalizing it.
    pub fn validate_name(name: &str) -> Result<(), Error> {
        if name.len() > 96 {
            return Err(Error::LimitExceeded);
        }
        if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
            return Err(Error::InvalidField("layout name"));
        }
        Ok(())
    }

    /// Validate pane bounds, geometry, and pinned endpoints without requiring live hosts.
    pub fn validate(&self) -> Result<(), Error> {
        if self.tabs.len() > 100 {
            return Err(Error::LimitExceeded);
        }
        if self
            .tabs
            .iter()
            .filter(|t| matches!(t, LayoutTab::Dashboard))
            .count()
            != 1
            || !(1..=4).contains(&self.visible.len())
            || self
                .visible
                .iter()
                .enumerate()
                .any(|(n, i)| *i >= self.tabs.len() || self.visible[..n].contains(i))
            || !(0.2..=0.8).contains(&self.split)
            || !(0.2..=0.8).contains(&self.cross)
        {
            return Err(Error::InvalidField("layout"));
        }
        for (index, tab) in self.tabs.iter().enumerate() {
            // Multiple terminals may target the same profile. Tools have
            // exactly one tab per host and the other pages are singletons.
            if self.tabs[..index].iter().any(|prior| match (prior, tab) {
                (_, LayoutTab::Terminal(_)) => false,
                (LayoutTab::Files(a), LayoutTab::Files(b))
                | (LayoutTab::Scripts(a), LayoutTab::Scripts(b)) => a.id == b.id,
                _ => prior == tab,
            }) {
                return Err(Error::InvalidField("duplicate layout tab"));
            }
            if let LayoutTab::Files(e) | LayoutTab::Scripts(e) | LayoutTab::Terminal(e) = tab
                && (e.id.is_empty()
                    || e.id.len() > super::MAX_ID_BYTES
                    || !e
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                    || !super::valid_address(&e.address)
                    || e.address.len() > super::MAX_ADDRESS_BYTES
                    || e.port == 0
                    || !super::valid_username(&e.username))
            {
                return Err(Error::InvalidField("layout endpoint"));
            }
        }
        Ok(())
    }
}
pub(super) fn validate(layouts: &BTreeMap<String, Layout>) -> Result<(), Error> {
    if layouts.len() > 32 {
        return Err(Error::LimitExceeded);
    }
    for (name, layout) in layouts {
        Layout::validate_name(name)?;
        layout.validate()?;
    }
    Ok(())
}

pub(super) fn read_layouts<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<BTreeMap<String, Layout>>, D::Error> {
    struct Layouts;
    impl<'de> serde::de::Visitor<'de> for Layouts {
        type Value = BTreeMap<String, Layout>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("saved layouts")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut input: A,
        ) -> Result<Self::Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((name, layout)) = input.next_entry()? {
                if map.len() >= 32 || map.insert(name, layout).is_some() {
                    return Err(serde::de::Error::custom("invalid layout map"));
                }
            }
            Ok(map)
        }
    }
    d.deserialize_map(Layouts).map(Some)
}

/// Full competing versions of a saved layout; absence represents deletion.
#[derive(Clone, PartialEq, Eq)]
pub struct LayoutConflict {
    /// Exact layout name (separate from profile identity).
    pub name: String,
    /// Add/add, modify/modify or delete/modify.
    pub kind: ConflictKind,
    /// Common ancestor.
    pub ancestor: Option<Layout>,
    /// Local version.
    pub local: Option<Layout>,
    /// Remote version.
    pub remote: Option<Layout>,
}
impl fmt::Debug for LayoutConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LayoutConflict")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}
pub(super) fn merge(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
) -> (Option<BTreeMap<String, Layout>>, Vec<LayoutConflict>) {
    if ![base, local, remote].iter().any(|s| s.has_layout_data()) {
        return (None, vec![]);
    }
    let b = base.layouts();
    let l = if local.has_layout_data() {
        local.layouts()
    } else {
        b
    };
    let r = if remote.has_layout_data() {
        remote.layouts()
    } else {
        b
    };
    let names: BTreeSet<_> = b.keys().chain(l.keys()).chain(r.keys()).collect();
    let mut merged = BTreeMap::new();
    let mut conflicts = Vec::new();
    for name in names {
        let (b, l, r) = (b.get(name), l.get(name), r.get(name));
        let selected = if l == r || r == b {
            l
        } else if l == b {
            r
        } else {
            conflicts.push(LayoutConflict {
                name: name.clone(),
                kind: if b.is_none() {
                    ConflictKind::AddAdd
                } else if l.is_none() || r.is_none() {
                    ConflictKind::DeleteModify
                } else {
                    ConflictKind::ModifyModify
                },
                ancestor: b.cloned(),
                local: l.cloned(),
                remote: r.cloned(),
            });
            continue;
        };
        if let Some(layout) = selected {
            merged.insert(name.clone(), layout.clone());
        }
    }
    (Some(merged), conflicts)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> Layout {
        Layout {
            tabs: vec![LayoutTab::Projects, LayoutTab::Dashboard, LayoutTab::Import],
            visible: vec![1, 0],
            stacked: false,
            split: 0.5,
            cross: 0.5,
            assistant: true,
        }
    }
    fn snapshot(names: &[&str]) -> Snapshot {
        Snapshot::new(vec![])
            .unwrap()
            .with_layouts(names.iter().map(|n| (n.to_string(), layout())).collect())
            .unwrap()
    }
    #[test]
    fn repeated_tabs_are_only_valid_for_terminals() {
        let endpoint = Endpoint {
            id: "host".into(),
            address: "host.invalid".into(),
            port: 22,
            username: "tester".into(),
        };
        let mut draft = layout();
        draft.tabs.extend([
            LayoutTab::Terminal(endpoint.clone()),
            LayoutTab::Terminal(endpoint.clone()),
            LayoutTab::Files(endpoint.clone()),
            LayoutTab::Scripts(endpoint.clone()),
        ]);
        assert!(draft.validate().is_ok());
        for duplicate in [
            LayoutTab::Projects,
            LayoutTab::Files(endpoint.clone()),
            LayoutTab::Scripts(endpoint),
        ] {
            draft.tabs.push(duplicate);
            assert!(draft.validate().is_err());
            draft.tabs.pop();
        }
    }
    #[test]
    fn versions_duplicates_unknown_and_bounds() {
        let v4 = snapshot(&["Daily"]);
        assert_eq!(v4.version(), 4);
        assert_eq!(Snapshot::from_json(&v4.to_json().unwrap()).unwrap(), v4);
        assert_eq!(Snapshot::new(vec![]).unwrap().version(), 2);
        let encoded = serde_json::to_value(layout()).unwrap();
        assert_eq!(encoded["tabs"][2], "import");
        let mut bad = layout();
        bad.tabs.push(LayoutTab::Dashboard);
        assert!(bad.validate().is_err());
        bad = layout();
        bad.visible = vec![0, 0];
        assert!(bad.validate().is_err());
        bad = layout();
        bad.split = f32::NAN;
        assert!(bad.validate().is_err());
        bad = layout();
        bad.cross = f32::INFINITY;
        assert!(bad.validate().is_err());
        bad = layout();
        bad.tabs.push(LayoutTab::Files(Endpoint {
            id: "host".into(),
            address: "--bad".into(),
            port: 22,
            username: "u".into(),
        }));
        assert!(bad.validate().is_err());
        for name in ["", " untrimmed", "control\n"] {
            assert!(
                Snapshot::new(vec![])
                    .unwrap()
                    .with_layouts(BTreeMap::from([(name.into(), layout())]))
                    .is_err()
            );
        }
        assert!(
            snapshot(&[])
                .with_layouts((0..33).map(|i| (i.to_string(), layout())).collect())
                .is_err()
        );
        let json = String::from_utf8(v4.to_json().unwrap()).unwrap();
        let record = serde_json::to_string(&layout()).unwrap();
        assert!(
            Snapshot::from_json(
                json.replace(
                    &format!("\"Daily\":{record}"),
                    &format!("\"Daily\":{record},\"Daily\":{record}")
                )
                .as_bytes()
            )
            .is_err()
        );
        assert!(
            Snapshot::from_json(json.replace("\"version\":4", "\"version\":3").as_bytes()).is_err()
        );
    }
    #[test]
    fn independent_names_deletions_conflicts_and_old_clients() {
        let base = snapshot(&["Daily"]);
        let local = snapshot(&["Daily", "Local"]);
        let remote = snapshot(&["Daily", "Remote"]);
        let merged = super::super::merge(&base, &local, &remote)
            .unwrap()
            .into_snapshot()
            .unwrap();
        assert_eq!(merged.layouts().len(), 3);
        let empty = snapshot(&[]);
        for (l, r) in [(&base, &empty), (&empty, &base)] {
            let merged = super::super::merge(&base, l, r)
                .unwrap()
                .into_snapshot()
                .unwrap();
            assert!(merged.layouts().is_empty());
            assert_eq!(merged.version(), 4);
        }
        let mut changed = layout();
        changed.assistant = false;
        let changed = base
            .clone()
            .with_layouts(BTreeMap::from([("Daily".into(), changed)]))
            .unwrap();
        for (l, r) in [(&changed, &empty), (&empty, &changed)] {
            let report = super::super::merge(&base, l, r).unwrap();
            assert_eq!(
                report.layout_conflicts()[0].kind,
                ConflictKind::DeleteModify
            );
            assert_eq!(report.conflicts()[0].kind, ConflictKind::Layout);
            assert_eq!(report.into_snapshot(), Err(Error::UnresolvedConflicts));
        }
        let legacy = Snapshot::new(vec![]).unwrap();
        assert_eq!(
            super::super::merge(&base, &legacy, &base)
                .unwrap()
                .into_snapshot()
                .unwrap()
                .layouts(),
            base.layouts()
        );
        assert_eq!(
            super::super::merge(&base, &legacy, &legacy)
                .unwrap()
                .into_snapshot()
                .unwrap()
                .layouts(),
            base.layouts()
        );
    }
    #[test]
    fn stale_endpoints_are_metadata_and_merge_union_is_bounded() {
        let mut saved = layout();
        saved.tabs.push(LayoutTab::Terminal(Endpoint {
            id: "absent-host".into(),
            address: "synthetic.invalid".into(),
            port: 22,
            username: "tester".into(),
        }));
        assert!(
            Snapshot::new(vec![])
                .unwrap()
                .with_layouts(BTreeMap::from([("Saved".into(), saved)]))
                .is_ok()
        );
        let b = snapshot(&[]);
        let l = b
            .clone()
            .with_layouts((0..32).map(|i| (format!("l{i}"), layout())).collect())
            .unwrap();
        let r = snapshot(&["Remote"]);
        assert_eq!(
            super::super::merge(&b, &l, &r).unwrap().into_snapshot(),
            Err(Error::LimitExceeded)
        );
        let l = snapshot(&["Same"]);
        let mut changed = layout();
        changed.stacked = true;
        let r = b
            .clone()
            .with_layouts(BTreeMap::from([("Same".into(), changed)]))
            .unwrap();
        assert_eq!(
            super::super::merge(&b, &l, &r).unwrap().layout_conflicts()[0].kind,
            ConflictKind::AddAdd
        );
    }
}
