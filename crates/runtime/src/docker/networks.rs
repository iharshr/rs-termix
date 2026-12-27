//! Networks: the listing with addresses and users, and creation.
use super::{
    Reply, Target,
    listing::{self, Listing, NetworkRow},
    select::Flavor,
    values::{Driver, NewName, Subnet},
};
use anyhow::Result;

/// Every network, without details. `filter` is one of `network ls`.
pub(super) async fn all(target: &Target, filter: Option<&str>) -> Result<Listing<NetworkRow>> {
    let mut args = vec!["network", "ls", "--no-trunc"];
    if let Some(filter) = filter {
        args.extend(["--filter", filter]);
    }
    args.extend(["--format", listing::NETWORKS]);
    let text = target.read_whole(&args, listing::LISTING_LIMIT).await?;
    Ok(listing::networks(&text))
}

async fn drivers(target: &Target) -> Result<Vec<Driver>> {
    let args = ["info", "--format", "{{json .Plugins.Network}}"];
    let text = target.read(&args, false).await?;
    Ok(listing::network_drivers(&text))
}

pub(super) async fn list(target: &Target) -> Result<Reply> {
    let mut found = all(target, None).await?.shown();
    let format = match target.selected()?.info.flavor {
        Flavor::Docker => listing::NETWORK_DETAILS_DOCKER,
        Flavor::Podman => listing::NETWORK_DETAILS_PODMAN,
    };
    for chunk in found.rows.chunks_mut(64) {
        let ids: Vec<_> = chunk.iter().map(|n| n.id.clone()).collect();
        let mut args = vec!["network", "inspect", "--format", format];
        args.extend(ids.iter().map(|id| id.as_str()));
        // A network that just went away must not hide the others.
        if let Ok(text) = target.read_whole(&args, listing::LISTING_LIMIT).await {
            listing::network_details(chunk, &text);
        }
    }
    Ok(Reply {
        total: found.total,
        skipped: found.skipped,
        networks: found.rows,
        drivers: drivers(target).await.unwrap_or_default(),
        ..Reply::default()
    })
}

/// Before the job: only a driver that this engine lists.
pub(super) async fn check_driver(target: &Target, driver: &str) -> Result<Driver> {
    let listed: Vec<String> = drivers(target)
        .await?
        .iter()
        .map(|d| d.as_str().to_owned())
        .collect();
    Driver::parse(driver, &listed)
}

pub(super) async fn create(
    target: &Target,
    name: &str,
    driver: &str,
    subnet: Option<&str>,
    internal: bool,
) -> Result<String> {
    let new = NewName::parse(name)?;
    let driver = check_driver(target, driver).await?;
    let subnet = subnet.map(Subnet::parse).transpose()?;
    let mut command = target.command()?.args(&["network", "create", "--driver"]);
    command = command.arg(&driver);
    let mut local = vec!["network", "create", "--driver", driver.as_str()];
    if let Some(subnet) = &subnet {
        command = command.arg("--subnet").arg(subnet);
        local.extend(["--subnet", subnet.as_str()]);
    }
    if internal {
        command = command.arg("--internal");
        local.push("--internal");
    }
    command = command.arg(&new);
    local.push(new.as_str());
    target
        .step_command(&command, &local, "Docker network create failed")
        .await?;
    Ok(format!("Created network {name}."))
}
