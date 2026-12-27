//! What still runs, for the question before the app closes.

/// More items than this are only counted.
const NAMED: usize = 3;
/// Characters of one label. File and host names come from elsewhere.
const LABEL: usize = 80;

pub(crate) struct Busy {
    /// transfer | delete | docker | project | editor
    pub kind: &'static str,
    /// A noun phrase that fits "… is still running", such as "an upload to
    /// web-1". For an `editor`, the name of the file with unsaved changes.
    pub label: String,
}

/// "An upload to web-1 and a volume restore are still running."
pub(crate) fn sentence(items: &[Busy]) -> Option<String> {
    let (editors, running): (Vec<_>, Vec<_>) = items.iter().partition(|b| b.kind == "editor");
    let running = list(&running).map(|(names, one)| {
        let verb = if one { "is" } else { "are" };
        format!("{} {verb} still running.", capital(&names))
    });
    // A file name keeps its spelling, unlike the phrase for a missing one.
    let unnamed = editors.first().is_some_and(|b| clean(&b.label).is_empty());
    let editors = list(&editors).map(|(names, one)| {
        let verb = if one { "has" } else { "have" };
        let names = if unnamed { capital(&names) } else { names };
        format!("{names} {verb} unsaved changes.")
    });
    match (running, editors) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b),
    }
}

/// The names as one list, and whether it is a single one.
fn list(items: &[&Busy]) -> Option<(String, bool)> {
    let mut names: Vec<_> = items.iter().take(NAMED).map(|b| name(b)).collect();
    match items.len().saturating_sub(NAMED) {
        0 => {}
        1 => names.push("1 other".into()),
        more => names.push(format!("{more} others")),
    }
    let last = names.pop()?;
    if names.is_empty() {
        return Some((last, true));
    }
    Some((format!("{} and {last}", names.join(", ")), false))
}

fn name(item: &Busy) -> String {
    match clean(&item.label) {
        label if !label.is_empty() => label,
        _ if item.kind == "editor" => "a file".into(),
        _ => "a task".into(),
    }
}

fn clean(label: &str) -> String {
    let mut chars = label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !super::streams::reorders(*c));
    let mut text = chars.by_ref().take(LABEL).collect::<String>();
    text = text.trim().into();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy(items: &[(&'static str, &str)]) -> Option<String> {
        let items: Vec<_> = items
            .iter()
            .map(|(kind, label)| Busy {
                kind,
                label: (*label).into(),
            })
            .collect();
        sentence(&items)
    }

    #[test]
    fn the_sentence_names_what_runs() {
        let upload = ("transfer", "an upload to web-1");
        let restore = ("docker", "a volume restore");
        let delete = ("delete", "a delete on web-2");
        let plan = ("project", "a Terraform apply");
        assert_eq!(busy(&[]), None);
        assert_eq!(
            busy(&[upload]).unwrap(),
            "An upload to web-1 is still running."
        );
        assert_eq!(
            busy(&[upload, restore]).unwrap(),
            "An upload to web-1 and a volume restore are still running."
        );
        assert_eq!(
            busy(&[upload, restore, delete, plan]).unwrap(),
            "An upload to web-1, a volume restore, a delete on web-2 and 1 other are still running."
        );
        assert!(
            busy(&[upload, restore, delete, plan, plan])
                .unwrap()
                .contains(" and 2 others are")
        );
    }

    #[test]
    fn editors_have_unsaved_changes() {
        let one = ("editor", "nginx.conf");
        assert_eq!(busy(&[one]).unwrap(), "nginx.conf has unsaved changes.");
        assert_eq!(
            busy(&[one, ("editor", "a.txt"), ("docker", "a pull")]).unwrap(),
            "A pull is still running. nginx.conf and a.txt have unsaved changes."
        );
    }

    #[test]
    fn labels_are_bounded_and_on_one_line() {
        let text = busy(&[("editor", &format!("a\nb\u{202e}{}", "x".repeat(500)))]).unwrap();
        assert!(text.starts_with("a bxxx") && text.contains("x… has"));
        assert!(text.chars().count() < 120);
    }

    #[test]
    fn a_missing_label_gets_a_general_phrase() {
        for empty in ["", " \n", "\u{202e}"] {
            assert_eq!(
                busy(&[("docker", empty)]).unwrap(),
                "A task is still running."
            );
            assert_eq!(
                busy(&[("editor", empty)]).unwrap(),
                "A file has unsaved changes."
            );
        }
        assert_eq!(
            busy(&[("editor", "a.txt"), ("editor", "")]).unwrap(),
            "a.txt and a file have unsaved changes."
        );
    }
}
