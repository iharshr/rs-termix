//! The review summary of a saved plan, built from `terraform show -json`.
//! The input is untrusted and holds unmasked values: only the fields named here
//! are read, only names leave this module, and errors never quote the input.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::value::RawValue;

/// The same bound as the captured tool output.
pub const MAX_PLAN_JSON: usize = 8 * 1024 * 1024;
const MAX_CHANGES: usize = 10_000;
const MAX_ADDRESS: usize = 256;
const MAX_ATTRIBUTE: usize = 128;
const MAX_ATTRIBUTES: usize = 20;
const UNREADABLE: &str = "Saved plan JSON could not be parsed; values withheld";
const TOO_MANY: &str = "Too many plan changes to review";

/// `Reply.plan`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub create: usize,
    pub update: usize,
    pub replace: usize,
    pub delete: usize,
    pub read: usize,
    /// Number of output values that change.
    pub outputs: usize,
    pub resources: Vec<Resource>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Resource {
    pub address: String,
    /// `create`, `update`, `replace`, `delete`, `read`, `import`, `move` or
    /// `other`.
    pub action: &'static str,
    pub count: usize,
    /// Names of changed top-level attributes of an update or replacement.
    pub attributes: Vec<String>,
}

impl Summary {
    /// False means "No changes": offer no Apply.
    pub fn has_changes(&self) -> bool {
        self.outputs > 0 || !self.resources.is_empty()
    }
}

#[derive(Deserialize)]
struct Document<'a> {
    format_version: String,
    #[serde(borrow)]
    resource_changes: Option<Vec<ResourceChange<'a>>>,
    output_changes: Option<BTreeMap<String, OutputChange>>,
    errored: Option<bool>,
    applyable: Option<bool>,
}

#[derive(Deserialize)]
struct ResourceChange<'a> {
    address: String,
    previous_address: Option<String>,
    #[serde(borrow)]
    change: Change<'a>,
}

/// The values stay as the input's own text: nothing is copied and large
/// numbers compare exactly.
#[derive(Deserialize)]
struct Change<'a> {
    actions: Vec<String>,
    #[serde(borrow)]
    before: Option<Members<'a>>,
    #[serde(borrow)]
    after: Option<Members<'a>>,
    #[serde(borrow)]
    after_unknown: Option<&'a RawValue>,
    #[serde(borrow)]
    before_sensitive: Option<&'a RawValue>,
    #[serde(borrow)]
    after_sensitive: Option<&'a RawValue>,
    importing: Option<IgnoredAny>,
}

/// The top-level attributes of an object.
type Members<'a> = BTreeMap<String, &'a RawValue>;

#[derive(Deserialize)]
struct OutputChange {
    actions: Vec<String>,
}

pub fn summarize(bytes: &[u8]) -> Result<Summary> {
    ensure!(
        bytes.len() <= MAX_PLAN_JSON,
        "Saved plan is too large to review"
    );
    // The parser's own message can quote the input.
    let document: Document<'_> = serde_json::from_slice(bytes).map_err(|_| anyhow!(UNREADABLE))?;
    ensure!(
        document.format_version.starts_with("1."),
        "This Terraform plan format is not supported"
    );
    ensure!(
        document.errored != Some(true),
        "Terraform reported an incomplete plan. Check the local tool output."
    );
    let changes = document.resource_changes.unwrap_or_default();
    let outputs = document.output_changes.unwrap_or_default();
    ensure!(
        changes.len() <= MAX_CHANGES && outputs.len() <= MAX_CHANGES,
        TOO_MANY
    );
    let mut summary = Summary {
        outputs: outputs
            .values()
            .filter(|o| !o.actions.iter().any(|a| a == "no-op"))
            .count(),
        ..Default::default()
    };
    let mut rows = BTreeMap::new();
    let mut attributes: Vec<BTreeSet<String>> = Vec::new();
    for resource in changes {
        let moved = resource
            .previous_address
            .as_ref()
            .is_some_and(|previous| *previous != resource.address);
        let Some(action) = action(&resource.change, moved) else {
            continue;
        };
        match action {
            "create" => summary.create += 1,
            "update" => summary.update += 1,
            "replace" => summary.replace += 1,
            "delete" => summary.delete += 1,
            "read" => summary.read += 1,
            _ => {}
        }
        let address = address(&resource.address);
        let index = *rows.entry((address.clone(), action)).or_insert_with(|| {
            summary.resources.push(Resource {
                address,
                action,
                count: 0,
                attributes: Vec::new(),
            });
            attributes.push(BTreeSet::new());
            summary.resources.len() - 1
        });
        if let Some(row) = summary.resources.get_mut(index) {
            row.count += 1;
        }
        if matches!(action, "update" | "replace")
            && let Some(names) = attributes.get_mut(index)
        {
            add_changed(&resource.change, names);
        }
    }
    for (row, names) in summary.resources.iter_mut().zip(attributes) {
        row.attributes = names.into_iter().collect();
    }
    // Terraform can see something to apply that no row or output shows. The
    // interface has only those to decide from. No real address lacks a dot.
    if document.applyable == Some(true) && !summary.has_changes() {
        summary.resources.push(Resource {
            address: "state".into(),
            action: "other",
            count: 1,
            attributes: Vec::new(),
        });
    }
    Ok(summary)
}

/// None for a resource that stays as it is.
fn action(change: &Change, moved: bool) -> Option<&'static str> {
    let has = |name: &str| change.actions.iter().any(|a| a == name);
    Some(if has("no-op") {
        // Applying still changes the state.
        if change.importing.is_some() {
            "import"
        } else if moved {
            "move"
        } else {
            return None;
        }
    } else if has("forget") {
        // Also with "create": the old object stays behind, unmanaged.
        "other"
    } else if has("create") && has("delete") {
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
    })
}

/// `for_each` keys can be sensitive. Keep only the address before its first
/// index.
fn address(full: &str) -> String {
    let name: String = full
        .split('[')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_.-".contains(*c))
        .take(MAX_ADDRESS)
        .collect();
    if name.is_empty() {
        "resource".into()
    } else {
        name
    }
}

/// The attributes of a sensitivity or unknown map. It can also be one boolean.
fn members(value: Option<&RawValue>) -> Members<'_> {
    value
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default()
}

/// Keeps the first names in order, so merged rows stay bounded.
fn add_changed(change: &Change<'_>, names: &mut BTreeSet<String>) {
    let empty = Members::new();
    let before = change.before.as_ref().unwrap_or(&empty);
    let after = change.after.as_ref().unwrap_or(&empty);
    let unknown = members(change.after_unknown);
    let was_sensitive = members(change.before_sensitive);
    let is_sensitive = members(change.after_sensitive);
    let differs = |a: &Members<'_>, b: &Members<'_>, key: &str| {
        a.get(key).map_or("null", |v| v.get()) != b.get(key).map_or("null", |v| v.get())
    };
    let keys: BTreeSet<&String> = before
        .keys()
        .chain(after.keys())
        .chain(unknown.keys())
        .collect();
    for key in keys {
        // A name that is not a plain identifier is not from a schema: drop it
        // whole instead of showing part of it.
        let plain = !key.is_empty()
            && key.len() <= MAX_ATTRIBUTE
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
        if plain
            && (differs(before, after, key)
                || unknown.get(key).is_some_and(|v| any_true(v.get()))
                || differs(&was_sensitive, &is_sensitive, key))
        {
            names.insert(key.clone());
            if names.len() > MAX_ATTRIBUTES {
                names.pop_last();
            }
        }
    }
}

/// `after_unknown` mirrors the value and holds `true` where it is not known.
/// Looks for that word outside strings, without recursion. The parser has
/// already checked the syntax.
fn any_true(json: &str) -> bool {
    let (mut quoted, mut escaped) = (false, false);
    for byte in json.bytes() {
        if escaped {
            escaped = false;
        } else if quoted {
            escaped = byte == b'\\';
            quoted = byte != b'"';
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b't' {
            // Outside a string only `true` holds this letter.
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn resource(address: &str, actions: &[&str], before: Value, after: Value) -> Value {
        json!({"address": address, "mode": "managed", "type": "x", "name": "y",
            "change": {"actions": actions, "before": before, "after": after,
                "after_unknown": {}, "before_sensitive": {}, "after_sensitive": {}}})
    }

    fn document(resources: Vec<Value>, outputs: Value) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"format_version": "1.2", "terraform_version": "1.14.5",
            "resource_changes": resources, "output_changes": outputs}),
        )
        .unwrap()
    }

    fn rows(summary: &Summary) -> Vec<(&str, &str, usize)> {
        summary
            .resources
            .iter()
            .map(|r| (r.address.as_str(), r.action, r.count))
            .collect()
    }

    #[test]
    fn counts_every_action() {
        let bytes = document(
            vec![
                resource("a.new", &["create"], Value::Null, json!({"id": "v"})),
                resource("a.edit", &["update"], json!({"n": 1}), json!({"n": 2})),
                resource("a.swap", &["delete", "create"], json!({}), json!({})),
                resource("a.safe", &["create", "delete"], json!({}), json!({})),
                resource("a.gone", &["delete"], json!({"id": "v"}), Value::Null),
                resource("data.a.look", &["read"], Value::Null, json!({})),
                resource("a.same", &["no-op"], json!({}), json!({})),
                resource("a.left", &["forget"], json!({}), Value::Null),
                resource("a.odd", &["SECRET-action"], json!({}), json!({})),
                resource("a.kept", &["create", "forget"], json!({}), json!({})),
            ],
            json!({"a": {"actions": ["create"], "after": "SECRET"},
                "b": {"actions": ["no-op"]}, "c": {"actions": ["delete"]}}),
        );
        let s = summarize(&bytes).unwrap();
        assert_eq!(
            [s.create, s.update, s.replace, s.delete, s.read, s.outputs],
            [1, 1, 2, 1, 1, 2]
        );
        assert_eq!(
            rows(&s),
            [
                ("a.new", "create", 1),
                ("a.edit", "update", 1),
                ("a.swap", "replace", 1),
                ("a.safe", "replace", 1),
                ("a.gone", "delete", 1),
                ("data.a.look", "read", 1),
                ("a.left", "other", 1),
                ("a.odd", "other", 1),
                ("a.kept", "other", 1),
            ]
        );
        assert!(s.has_changes());
        assert!(!serde_json::to_string(&s).unwrap().contains("SECRET"));
    }

    #[test]
    fn serialises_the_contract_shape() {
        let bytes = document(
            vec![resource(
                "a.b",
                &["update"],
                json!({"n": 1}),
                json!({"n": 2}),
            )],
            json!({}),
        );
        assert_eq!(
            serde_json::to_value(summarize(&bytes).unwrap()).unwrap(),
            json!({"create": 0, "update": 1, "replace": 0, "delete": 0, "read": 0, "outputs": 0,
                "resources": [{"address": "a.b", "action": "update", "count": 1,
                    "attributes": ["n"]}]})
        );
    }

    #[test]
    fn a_plan_without_changes_is_recognised() {
        for bytes in [
            br#"{"format_version":"1.2"}"#.to_vec(),
            br#"{"format_version":"1.2","applyable":false,"resource_changes":null}"#.to_vec(),
            document(
                vec![resource("a.b", &["no-op"], json!({}), json!({}))],
                json!({"o": {"actions": ["no-op"]}}),
            ),
        ] {
            let s = summarize(&bytes).unwrap();
            assert!(!s.has_changes() && s.resources.is_empty());
        }
        // What the interface receives agrees with `has_changes`.
        let s = summarize(br#"{"format_version":"1.2","applyable":true}"#).unwrap();
        assert!(s.has_changes());
        assert_eq!(rows(&s), [("state", "other", 1)]);
        assert_eq!([s.create, s.update, s.replace, s.delete], [0; 4]);
        assert!(
            summarize(&document(vec![], json!({"o": {"actions": ["update"]}})))
                .unwrap()
                .has_changes()
        );
    }

    #[test]
    fn imports_and_moves_are_changes() {
        let mut imported = resource("a.in", &["no-op"], json!({}), json!({}));
        imported["change"]["importing"] = json!({"id": "SECRET"});
        let mut moved = resource("a.to", &["no-op"], json!({}), json!({}));
        moved["previous_address"] = json!("a.from");
        let s = summarize(&document(vec![imported, moved], json!({}))).unwrap();
        assert_eq!(rows(&s), [("a.in", "import", 1), ("a.to", "move", 1)]);
        assert!(s.has_changes());
        assert!(!serde_json::to_string(&s).unwrap().contains("SECRET"));
    }

    #[test]
    fn cuts_instance_keys_and_counts_equal_rows() {
        let change = |address: &str, key: &str| {
            resource(address, &["update"], json!({key: 1}), json!({key: 2}))
        };
        let s = summarize(&document(
            vec![
                change("a.web[0]", "one"),
                change(r#"a.web["SECRET]key"]"#, "two"),
                change("a.web[2]", "one"),
                change(r#"module.m["SECRET"].a.db"#, "x"),
                resource("a.web[3]", &["delete"], json!({}), Value::Null),
                change("\u{1b}[31m", "x"),
                change("a.<b>\n", "x"),
                change(&"z".repeat(1000), "x"),
            ],
            json!({}),
        ))
        .unwrap();
        assert_eq!(
            &rows(&s)[..5],
            [
                ("a.web", "update", 3),
                ("module.m", "update", 1),
                ("a.web", "delete", 1),
                ("resource", "update", 1),
                ("a.b", "update", 1),
            ]
        );
        assert_eq!(s.resources[0].attributes, ["one", "two"]);
        assert_eq!(s.resources[5].address.len(), MAX_ADDRESS);
        assert!(!serde_json::to_string(&s).unwrap().contains("SECRET"));
    }

    #[test]
    fn names_at_most_twenty_attributes() {
        let object = |value: u8| {
            Value::Object(
                (0..50)
                    .map(|i| (format!("a{i:02}"), json!(value)))
                    .collect(),
            )
        };
        // Two instances with different names share one bounded row.
        let s = summarize(&document(
            vec![
                resource("a.b[0]", &["update"], object(1), object(2)),
                resource("a.b[1]", &["update"], json!({"_first": 1}), json!({})),
            ],
            json!({}),
        ))
        .unwrap();
        let names = &s.resources[0].attributes;
        assert_eq!(names.len(), 20);
        assert_eq!((names[0].as_str(), names[19].as_str()), ("_first", "a18"));
    }

    #[test]
    fn compares_attributes_exactly() {
        // Text, because `json!` would round these numbers.
        let s = summarize(
            br#"{"format_version":"1.2","resource_changes":[{"address":"a.b","change":{"actions":["update"],
            "before":{"n":100000000000000000001,"same":100000000000000000001,"gone":null,"s":"true"},
            "after":{"n":100000000000000000002,"same":100000000000000000001,"s":"true"},
            "after_unknown":{"s":["\"true",{"true":false}]},
            "before_sensitive":false,"after_sensitive":{}}}]}"#,
        )
        .unwrap();
        assert_eq!(s.resources[0].attributes, ["n"]);
    }

    #[test]
    fn never_returns_a_value() {
        let mut item = resource(
            "a.b",
            &["delete", "create"],
            json!({"password": "v-old-secret", "kept": "v-kept", "gone": "v-gone",
                "tags": {"v-tag-key": "v-tag"}, "list": ["v-item"], "flag": "v-flag",
                "nil": null, "bad name v-bad": "v-x"}),
            json!({"password": "v-new-secret", "kept": "v-kept",
                "tags": {"v-tag-key": "v-tag2"}, "list": ["v-item"], "flag": "v-flag",
                "bad name v-bad": "v-y"}),
        );
        item["change"]["after_unknown"] =
            json!({"id": true, "nested": [{"arn": true}], "kept": false, "list": [false]});
        item["change"]["before_sensitive"] = json!({"password": true});
        item["change"]["after_sensitive"] = json!({"password": true, "flag": true});
        item["change"]["replace_paths"] = json!([["v-path"]]);
        let bytes = document(
            vec![
                item,
                resource("a.c", &["create"], Value::Null, json!({"token": "v-token"})),
            ],
            json!({"v-output-name": {"actions": ["update"], "before": "v-before",
                "after": "v-after", "after_sensitive": true}}),
        );
        let s = summarize(&bytes).unwrap();
        assert_eq!(
            s.resources[0].attributes,
            ["flag", "gone", "id", "nested", "password", "tags"]
        );
        assert!(s.resources[1].attributes.is_empty());
        let shown = format!("{}{s:?}", serde_json::to_string(&s).unwrap());
        assert!(!shown.contains("v-"), "{shown}");
    }

    #[test]
    fn ignores_unknown_fields_however_deep() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let text = format!(
            r#"{{"format_version":"1.9","SECRET":{deep},"configuration":{deep},"resource_changes":[{{"address":"a.b","SECRET":"SECRET","change":{{"actions":["create"],"extra":{deep}}}}}]}}"#
        );
        let s = summarize(text.as_bytes()).unwrap();
        assert_eq!(rows(&s), [("a.b", "create", 1)]);
        assert!(!format!("{s:?}").contains("SECRET"));
    }

    #[test]
    fn rejects_bad_input_without_quoting_it() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let nested = format!(
            r#"{{"format_version":"1.2","resource_changes":[{{"address":"a.b","change":{{"actions":["update"],"before":{deep}}}}}]}}"#
        );
        let good = document(
            vec![resource("a.b", &["create"], json!({}), json!({}))],
            json!({}),
        );
        let mut inputs: Vec<Vec<u8>> = vec![
            vec![],
            good[..good.len() / 2].to_vec(),
            b"SECRET not json".to_vec(),
            nested.into_bytes(),
            deep.into_bytes(),
        ];
        for text in [
            r#""SECRET""#,
            r#"{}"#,
            r#"{"format_version":"SECRET"}"#,
            r#"{"format_version":"2.0"}"#,
            r#"{"format_version":12}"#,
            r#"{"format_version":"1.2","errored":true}"#,
            r#"{"format_version":"1.2","errored":"SECRET"}"#,
            r#"{"format_version":"1.2","resource_changes":"SECRET"}"#,
            r#"{"format_version":"1.2","resource_changes":["SECRET"]}"#,
            r#"{"format_version":"1.2","resource_changes":[{"address":"a.b"}]}"#,
            r#"{"format_version":"1.2","resource_changes":[{"address":7,"change":{"actions":[]}}]}"#,
            r#"{"format_version":"1.2","resource_changes":[{"address":"a","change":{"actions":"SECRET"}}]}"#,
            r#"{"format_version":"1.2","output_changes":["SECRET"]}"#,
            r#"{"format_version":"1.2"} SECRET"#,
        ] {
            inputs.push(text.into());
        }
        for input in inputs {
            let error = format!("{:?}", summarize(&input).unwrap_err());
            assert!(!error.contains("SECRET"), "{error}");
        }
    }

    #[test]
    fn bounds_size_and_counts() {
        let mut huge = br#"{"format_version":"1.2"}"#.to_vec();
        huge.resize(MAX_PLAN_JSON, b' ');
        assert!(summarize(&huge).is_ok());
        huge.push(b' ');
        assert!(
            summarize(&huge)
                .unwrap_err()
                .to_string()
                .contains("too large")
        );
        let item = resource("a.b", &["create"], Value::Null, Value::Null);
        let many = |n| summarize(&document(vec![item.clone(); n], json!({})));
        assert_eq!(many(MAX_CHANGES).unwrap().create, MAX_CHANGES);
        assert_eq!(many(MAX_CHANGES + 1).unwrap_err().to_string(), TOO_MANY);
    }
}
