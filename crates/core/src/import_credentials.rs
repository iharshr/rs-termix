//! Resolve explicit links only; never interpret exported values as file paths.
use anyhow::{Result, bail};
use serde_json::Value;

use std::collections::HashMap;

// Index once per export. Duplicate aliases and IDs stay ambiguous even if the
// two records happen to contain the same username.
#[derive(Default)]
pub(super) struct Credentials<'a> {
    aliases: HashMap<String, Option<&'a Value>>,
    ids: HashMap<String, Option<&'a Value>>,
}
impl<'a> Credentials<'a> {
    pub(super) fn index(data: &'a Value) -> Self {
        let mut index = Self::default();
        for record in [
            data.get("credentials"),
            data.pointer("/userData/sshCredentials"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
        {
            if let Some(alias) = record.get("alias").and_then(Value::as_str) {
                index
                    .aliases
                    .entry(alias.to_owned())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(record));
            }
            if let Some(id) = record.get("id").and_then(scalar) {
                index
                    .ids
                    .entry(id)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(record));
            }
        }
        index
    }
    fn linked(&self, row: &Value) -> Result<Option<&'a Value>> {
        let mut linked: Option<&Value> = None;
        for (field, map) in [
            ("credentialAlias", &self.aliases),
            ("credentialId", &self.ids),
        ] {
            if let Some(reference) = row
                .get(field)
                .filter(|v| !v.is_null() && *v != "" && *v != 0)
            {
                let Some(candidate) = scalar(reference)
                    .and_then(|key| map.get(&key))
                    .copied()
                    .flatten()
                else {
                    bail!("Missing or ambiguous credential link");
                };
                if linked.is_some_and(|v| !std::ptr::eq(v, candidate)) {
                    bail!("Contradictory credential links");
                }
                linked = Some(candidate);
            }
        }
        Ok(linked)
    }
    pub(super) fn resolve(&self, row: &'a Value) -> Result<(super::NewHost, Option<&'a str>)> {
        let key = |record: &'a Value| {
            ["key", "privateKey"]
                .into_iter()
                .filter_map(|field| record.get(field).and_then(Value::as_str))
                .find(|s| !s.is_empty())
        };
        let inline = key(row);
        // A complete inline export is authoritative. Unresolved links never
        // supply a key, but an explicit username still allows profile import.
        if super::aliases(row, &["username", "user"])?
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
        {
            return Ok((
                super::parse_row(row)?,
                inline.or_else(|| self.linked(row).ok().flatten().and_then(key)),
            ));
        }
        let Some(credential) = self.linked(row)? else {
            bail!("Missing username")
        };
        let mut resolved = row.clone();
        resolved["username"] = credential.get("username").cloned().unwrap_or_default();
        Ok((
            super::parse_row(&resolved)?,
            inline.or_else(|| key(credential)),
        ))
    }
}
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    #[tokio::test]
    async fn opt_in_repairs_matching_profiles_and_never_replaces_keys() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("profiles.db")).await.unwrap();
        let data = serde_json::to_vec(&serde_json::json!({"userData": {
            "sshHosts": [{"ip":"synthetic.invalid", "credentialId":7}],
            "sshCredentials": [{"id":7,"username":"tester","privateKey":"SYNTHETIC_SECRET"}]
        }}))
        .unwrap();
        let first = store.import_termix(&data, true).await.unwrap();
        assert_eq!(first.hosts.len(), 1);
        let preview = store
            .import_termix_keys(&data, false, true, |_, text, write| {
                assert_eq!(text, "SYNTHETIC_SECRET");
                assert!(!write);
                Ok(None)
            })
            .await
            .unwrap();
        assert_eq!(preview.keys_matching, 1);
        let host = store.list_hosts().await.unwrap().remove(0);
        assert!(!store.has_private_key(&host.id).await.unwrap());
        let applied = store
            .import_termix_keys(&data, true, true, |_, _, _| Ok(Some(vec![7; 90])))
            .await
            .unwrap();
        assert_eq!(applied.keys_matching, 1);
        let repeated = store
            .import_termix_keys(&data, true, true, |_, _, _| {
                panic!("must keep existing key")
            })
            .await
            .unwrap();
        assert_eq!(repeated.keys_existing, 1);
        assert!(
            !serde_json::to_string(&applied)
                .unwrap()
                .contains("SYNTHETIC_SECRET")
        );
    }
    #[tokio::test]
    async fn contradictory_links_never_guess_a_username_or_attach_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("profiles.db")).await.unwrap();
        let data = serde_json::to_vec(&serde_json::json!({
            "hosts": [{"ip":"synthetic.invalid", "credentialAlias":"first", "credentialId":2}],
            "credentials": [{"alias":"first", "id":1,"username":"first","key":"secret"},
                            {"alias":"second","id":2,"username":"second","key":"secret"}]
        }))
        .unwrap();
        let report = store
            .import_termix_keys(&data, true, true, |_, _, _| {
                panic!("ambiguous credential must not be used")
            })
            .await
            .unwrap();
        assert_eq!(report.skipped, 1);
        assert!(report.hosts.is_empty());
        assert!(store.list_hosts().await.unwrap().is_empty());
    }
    #[test]
    fn ambiguous_links_do_not_pick_unrelated_material() {
        let row = serde_json::json!({"credentialId":1});
        let data = serde_json::json!({"userData":{"sshCredentials":[{"id":1,"key":"a"},{"id":1,"key":"b"}]}});
        let index = Credentials::index(&data);
        assert!(index.linked(&row).is_err());
        assert!(
            index
                .linked(&serde_json::json!({"credentialId":2}))
                .is_err()
        );
    }
}
