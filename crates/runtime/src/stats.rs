//! Server stats: two fixed, read-only scripts, the parsers for
//! their output, the manager with its schedule and `POST /api/stats`. Samples
//! stay in memory: they are never stored or logged.

use serde::Serialize;
use std::time::Duration;

mod http;
mod manager;
pub(crate) mod parse;
pub(crate) mod processes;
#[cfg(test)]
mod tests;

pub(super) use http::routes;
pub(crate) use manager::Manager;
#[cfg_attr(not(feature = "desktop"), allow(unused_imports))] // the desktop dashboard
pub(crate) use manager::{HostStats, Phase};

/// Both scripts go to this command on stdin, whatever the login shell is.
pub(crate) const COMMAND: &str = "/bin/sh -s";
pub(crate) const COLLECT: &str = include_str!("stats/collect.sh");
pub(crate) const PROCESSES: &str = include_str!("stats/processes.sh");
/// Limit for one run of either script.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);
/// The most output read from `COLLECT`.
pub(crate) const OUTPUT_LIMIT: usize = 64 * 1024;
/// The most output read from `PROCESSES`.
pub(crate) const PROCESS_OUTPUT_LIMIT: usize = 1024 * 1024;
/// Between samples while a dashboard is visible, and between process lists.
pub(crate) const INTERVAL: Duration = Duration::from_secs(5);
/// Between samples of a monitored host while no dashboard is visible.
pub(crate) const MONITOR_INTERVAL: Duration = Duration::from_secs(60);
/// Samples kept per host.
pub(crate) const HISTORY: usize = 120;

/// Bytes. `used` is unknown on systems that only tell the total. For the disk it
/// is the total less what an ordinary user can still write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Usage {
    pub used: Option<u64>,
    pub total: u64,
}

/// Bytes per second over all interfaces but loopback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Rates {
    pub received: u64,
    pub sent: u64,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sample {
    pub at: i64,
    pub cpu: Option<f32>,
    pub cores: Option<u32>,
    pub memory: Option<Usage>,
    pub swap: Option<Usage>,
    pub disk: Option<Usage>,
    pub load: Option<[f32; 3]>,
    pub uptime: Option<u64>,
    pub network: Option<Rates>,
    pub os: Option<String>,
}
