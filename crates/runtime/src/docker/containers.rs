//! Containers: the listing, one in detail, and the one-click changes.
use super::{
    BulkVerb, Reply, Target,
    failure::Failure,
    inspect::{self, Inspection},
    jobs::{Ended, Outcome, Stopped},
    listing::{self, ContainerRow, Listing},
    values::{ContainerId, NewName},
};
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::time::timeout;

/// Every container, complete.
pub(super) async fn all(target: &Target) -> Result<Listing<ContainerRow>> {
    let args = [
        "container",
        "ls",
        "--all",
        "--no-trunc",
        "--format",
        listing::CONTAINERS,
    ];
    let text = target.read_whole(&args, listing::LISTING_LIMIT).await?;
    Ok(listing::containers(&text))
}

pub(super) async fn list(target: &Target) -> Result<Reply> {
    let found = all(target).await?.shown();
    Ok(Reply {
        total: found.total,
        skipped: found.skipped,
        containers: found.rows,
        ..Reply::default()
    })
}

pub(super) async fn inspect(target: &Target, id: &str, reveal: bool) -> Result<Inspection> {
    let id = ContainerId::parse(id)?;
    let args = [
        "container",
        "inspect",
        "--format",
        inspect::INSPECT,
        id.as_str(),
    ];
    let output = target
        .read_whole(&args, inspect::INSPECT_LIMIT as u64)
        .await?;
    // Masking a large answer is too much work for an async thread.
    tokio::task::spawn_blocking(move || inspect::parse(output.trim().as_bytes(), reveal))
        .await
        .context("Cannot read the container details")?
}

pub(super) async fn rename(target: &Target, id: &str, name: &str) -> Result<String> {
    let (id, new) = (ContainerId::parse(id)?, NewName::parse(name)?);
    let fixed = ["container", "rename"];
    target
        .act(&fixed, &[&id, &new], "Docker rename failed")
        .await?;
    Ok(format!("Renamed to {name}."))
}

/// One verb for several containers. A failure does not stop the others, but a
/// cancel or a lost connection does.
pub(super) async fn bulk(target: &Target, verb: BulkVerb, ids: &[String]) -> Ended {
    let word = verb.word();
    let action = format!("Docker {word} failed");
    let names = timeout(Duration::from_secs(30), all(target)).await;
    let names = names.ok().and_then(Result::ok).map(|found| found.rows);
    let name = |id: &ContainerId| {
        let row = names.iter().flatten().find(|row| row.id == *id);
        row.map_or_else(|| short(id.as_str()), |row| row.name.clone())
    };
    let (mut results, mut stopped) = (Vec::new(), None);
    for id in ids.iter().filter_map(|id| ContainerId::parse(id).ok()) {
        let failed = match &stopped {
            Some(reason) => Some((String::clone(reason), None)),
            None => {
                let done = target.act(&["container", word], &[&id], &action).await;
                done.err().map(|error| {
                    if ends_all(&error) {
                        stopped = Some(error.to_string());
                    }
                    reason(&error)
                })
            }
        };
        results.push(outcome(id.as_str(), name(&id), failed));
    }
    let done = results.iter().filter(|r| r.ok).count();
    let mut text = summary(word, done, &results);
    if let Some(reason) = &stopped {
        text = format!("Stopped. {reason}\n{text}");
    }
    let mut ended = Ended::done(text);
    ended.failed = stopped.is_some();
    ended.results = results;
    if let Ok(Ok(found)) = timeout(Duration::from_secs(10), all(target)).await {
        let changed = found.rows.into_iter();
        ended.rows = changed
            .filter(|row| ids.iter().any(|id| id == row.id.as_str()))
            .collect();
    }
    ended
}

pub(super) fn short(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

/// After a cancel or a lost connection the other objects are left alone.
pub(super) fn ends_all(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Stopped>().is_some() || super::ssh_error(error).is_some()
}

/// The message of a failed command and its code.
pub(super) fn reason(error: &anyhow::Error) -> (String, Option<&'static str>) {
    let code = error.downcast_ref::<Failure>().map(|f| f.kind.code());
    (error.to_string(), code)
}

pub(super) fn outcome(
    id: &str,
    name: String,
    failed: Option<(String, Option<&'static str>)>,
) -> Outcome {
    let (error, code) = match failed {
        Some((error, code)) => (Some(error), code),
        None => (None, None),
    };
    Outcome {
        id: id.into(),
        name,
        ok: error.is_none(),
        error,
        code,
    }
}

/// How many worked, and why the first ones did not.
pub(super) fn summary(verb: &str, done: usize, results: &[Outcome]) -> String {
    let mut text = format!("Completed. {verb}: {done} of {}.", results.len());
    for result in results.iter().filter(|r| !r.ok).take(5) {
        let error = result.error.as_deref().unwrap_or_default();
        text.push_str(&format!("\nKept {}. {error}", result.name));
    }
    text
}
