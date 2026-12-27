//! A conservative line projection. Never parse and serialize a user's document
//! through the form. Unsupported structures stay editable in the source view.
use super::{Field, Reply, Request};

fn value_end(raw: &str, yaml: bool) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    let mut space = false;
    for (i, c) in raw.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if (c == '#' && (space || !yaml))
            || (!yaml && space && (raw[i..].starts_with("//") || raw[i..].starts_with("/*")))
        {
            return Some(i);
        } else if "{}[]".contains(c) || (yaml && c == ':' && raw[i + 1..].starts_with(' ')) {
            return None;
        }
        space = c.is_whitespace();
    }
    quote.is_none().then_some(raw.len())
}

pub(super) fn fields(file: &str, text: &str) -> Vec<Field> {
    let yaml = file.ends_with(".yaml") || file.ends_with(".yml");
    let terraform = file.ends_with(".tf") || file.ends_with(".tfvars");
    let mut result = Vec::new();
    let mut literal = None;
    let mut comment = false;
    let mut heredoc = None;
    for (i, line) in text.lines().enumerate() {
        if result.len() == 250 {
            break;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if let Some(delimiter) = heredoc {
            if trimmed.trim_end() == delimiter {
                heredoc = None;
            }
            continue;
        }
        if let Some(base) = literal {
            if indent > base {
                continue;
            }
            literal = None;
        }
        if comment || (terraform && trimmed.starts_with("/*")) {
            comment = !trimmed.contains("*/");
            continue;
        }
        if trimmed.starts_with(['#', ';']) || trimmed.starts_with("//") || line.len() > 2048 {
            continue;
        }
        let block = |label: &str| Field {
            line: i + 1,
            kind: "block".into(),
            label: label.trim().into(),
            ..Default::default()
        };
        if !yaml && !terraform && trimmed.starts_with('[') {
            result.push(block(trimmed));
            continue;
        }
        if terraform
            && let Some((decl, _)) = trimmed.split_once('{')
            && !decl.contains('=')
            && !decl.trim().is_empty()
        {
            result.push(block(decl));
            continue;
        }
        let content = if yaml {
            trimmed.strip_prefix("- ").unwrap_or(trimmed).trim_start()
        } else {
            trimmed
        };
        let Some((key, raw)) = content.split_once(if yaml { ':' } else { '=' }) else {
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            continue;
        }
        let value = raw.trim_start();
        if yaml
            && (value.is_empty()
                || value.starts_with('#')
                || key == "name" && trimmed.starts_with("- "))
        {
            result.push(block(trimmed));
            continue;
        }
        if terraform && let Some(tag) = value.strip_prefix("<<") {
            heredoc = tag.trim_start_matches('-').split_whitespace().next();
            continue;
        }
        if yaml && value.starts_with(['|', '>']) {
            literal = Some(indent);
            continue;
        }
        if value.starts_with(['#', '&', '*', '!']) {
            continue;
        }
        let Some(end) = value_end(value, yaml) else {
            continue;
        };
        let prefix_len = line.len() - value.len();
        let bare = value[..end].trim_end();
        if bare.is_empty() || bare.len() > 512 {
            continue;
        }
        result.push(Field {
            line: i + 1,
            kind: "field".into(),
            label: key.into(),
            value: bare.into(),
            prefix: line[..prefix_len].into(),
            suffix: line[prefix_len + bare.len()..].into(),
        });
    }
    result
}

// Match an allowlist of structural cues, never their arguments. Line numbers
// help users find relevant source while keeping it out of the chat request.
pub(super) fn hints(fields: &[Field]) -> String {
    let mut hints = Vec::new();
    for f in fields {
        let label = f
            .label
            .trim_start_matches("- ")
            .split([' ', ':'])
            .next()
            .unwrap_or("");
        let what = match label {
            "check_mode"
                if matches!(
                    f.value.to_ascii_lowercase().as_str(),
                    "false" | "no" | "off" | "0"
                ) =>
            {
                "check mode disabled, task may execute during check"
            }
            "check_mode" => "check mode override",
            "delegate_to" | "local_action" => "delegated action outside host limit",
            "include_tasks"
            | "include_role"
            | "ansible.builtin.include_tasks"
            | "ansible.builtin.include_role" => "dynamic includes",
            "become" => "privilege setting",
            "provisioner" => "provisioner",
            "lifecycle" => "resource lifecycle options",
            "for_each" | "count" => "resource or module iteration",
            "backend" => "backend selection",
            "module" => "module",
            _ => continue,
        };
        hints.push(format!("Line {} · {what}", f.line));
        if hints.len() == 12 {
            break;
        }
    }
    if hints.is_empty() {
        String::new()
    } else {
        format!(
            "\nReview these possible effects in the selected file (partial scan)\n{}",
            hints.join("\n")
        )
    }
}

// Only fixed categories and integers are eligible. Project labels, variable names,
// paths, inventory, raw output, task descriptions and AI instructions are untrusted.
pub(super) fn prompt(file: &str, fields: &[Field], job: Option<&(Request, Reply)>) -> String {
    let tf = file.ends_with(".tf") || file.ends_with(".tfvars");
    let tool = if tf { "Terraform" } else { "Ansible" };
    let mut msg = format!(
        "Help me review my saved {tool} configuration. The visual editor found {} sections and {} simple inputs.",
        fields.iter().filter(|x| x.kind == "block").count(),
        fields.iter().filter(|x| x.kind == "field").count()
    );
    msg.push_str(&hints(fields));
    if let Some((r, out)) = job {
        let status = if out.running {
            "running"
        } else if out.detail.starts_with("Completed.") {
            "completed"
        } else if out.detail.starts_with("Cancelled.") {
            "cancelled"
        } else {
            "failed"
        };
        // A one-click plan is a plan to the person who asks.
        let planned = matches!(r.action.as_str(), "plan" | "preview");
        let operation = if planned { "plan" } else { &r.action };
        msg.push_str(&format!("\nLast {operation} operation {status}."));
        if tf && planned {
            for action in ["create", "update", "replace", "delete", "read", "other"] {
                let count = out.changes.iter().filter(|c| c.action == action).count();
                if count > 0 {
                    msg.push_str(&format!(" {action} {count}."));
                }
            }
        } else if !tf {
            for name in [
                "ok",
                "changed",
                "failed",
                "unreachable",
                "skipped",
                "rescued",
                "ignored",
            ] {
                if let Some(n) = out
                    .changes
                    .iter()
                    .find(|c| c.name == name)
                    .and_then(|c| c.action.parse::<u64>().ok())
                {
                    msg.push_str(&format!(" {name} {n}."));
                }
            }
        }
    }
    msg.push_str(if tf {
        "\nExplain the risks, especially replacements or deletions. Suggest a small HCL change if appropriate and how to validate it with a fresh plan. Ask for missing details before assuming resource names."
    } else {
        "\nExplain what to check next, including host limits, delegation and check mode overrides. Suggest an idempotent YAML change if appropriate and a safe way to verify it."
    });
    msg.push_str(" No source, resource names, host names, credentials or logs are attached. Suggest edits for me to review only.");
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_values_comments_and_newlines_round_trip() {
        let tf = "resource \"terraform_data\" \"web\" {\r\n  input = \"url#anchor\"  # keep\r\n  body = <<-EOF\r\n     hidden = true\r\n  EOF\r\n}\r\n";
        let rows = fields("main.tf", tf);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].line, 2);
        assert_eq!(rows[1].value, "\"url#anchor\"");
        assert_eq!(rows[1].suffix, "  # keep");
        let yaml = "- name: test\n  hosts: web # keep\n  tasks:\n    - name: configure\n      ansible.builtin.copy:\n        content: |\n          hidden: text\n        mode: '0600'\n";
        let rows = fields("site.yml", yaml);
        assert_eq!(rows.iter().filter(|r| r.kind == "field").count(), 2);
        for row in rows.iter().filter(|r| r.kind == "field") {
            assert_eq!(
                format!("{}{}{}", row.prefix, row.value, row.suffix),
                yaml.lines().nth(row.line - 1).unwrap()
            );
        }
    }

    #[test]
    fn flag_check_mode_and_delegation_without_disclosing_values() {
        let summary = hints(&fields(
            "site.yml",
            "  check_mode: false\n  delegate_to: PRIVATE_HOST\n  become: true",
        ));
        assert!(summary.contains("Line 1") && summary.contains("delegated action"));
        assert!(!summary.contains("PRIVATE_HOST"));
    }
    #[test]
    fn prompt_only_counts_fixed_categories() {
        let r = Request {
            action: "plan".into(),
            ..Default::default()
        };
        let out = Reply {
            detail: "Completed. SECRET".into(),
            output: "SECRET tool output".into(),
            changes: vec![super::super::Change {
                name: "SECRET".into(),
                action: "replace".into(),
            }],
            ..Default::default()
        };
        let text = prompt(
            "SECRET.tf",
            &fields("test.tf", "password = \"SECRET\""),
            Some(&(r, out)),
        );
        assert!(text.contains("replace 1"));
        assert!(!text.contains("SECRET"));

        let (mut r, out) = (
            Request {
                action: "preview".into(),
                ..Default::default()
            },
            Reply {
                changes: vec![super::super::Change {
                    name: "SECRET".into(),
                    action: "delete".into(),
                }],
                ..Default::default()
            },
        );
        r.file = "main.tf".into();
        let text = prompt("main.tf", &[], Some(&(r, out)));
        assert!(text.contains("Last plan operation") && text.contains("delete 1."));
        assert!(!text.contains("SECRET"));
    }
}
