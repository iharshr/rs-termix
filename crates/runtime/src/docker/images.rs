//! Images: the listing, and which containers use them.
use super::{
    Reply, Target,
    listing::{self, ContainerRow, ImageRow, Listing},
    values::{ContainerId, ImageId},
};
use anyhow::{Result, ensure};
use std::collections::HashMap;

/// Every image with all of its tags, complete.
pub(super) async fn all(target: &Target) -> Result<Listing<ImageRow>> {
    let args = ["image", "ls", "--no-trunc", "--format", listing::IMAGES];
    let text = target.read_whole(&args, listing::LISTING_LIMIT).await?;
    Ok(listing::images(&text))
}

pub(super) async fn list(target: &Target) -> Result<Reply> {
    let found = all(target).await?.shown();
    Ok(Reply {
        total: found.total,
        skipped: found.skipped,
        images: found.rows,
        ..Reply::default()
    })
}

/// The names of the containers that use each image. An error if it is not known
/// for every container, so that no used image is ever taken for an unused one.
pub(super) async fn users(
    target: &Target,
    listing: &Listing<ContainerRow>,
) -> Result<HashMap<ImageId, Vec<String>>> {
    const UNKNOWN: &str = "Cannot tell which images are in use. Refresh and try again.";
    // A container whose row was skipped uses an image too.
    ensure!(listing.skipped == 0, UNKNOWN);
    let containers = &listing.rows;
    let mut users: HashMap<ImageId, Vec<String>> = HashMap::new();
    let names: HashMap<&ContainerId, &str> = containers
        .iter()
        .map(|row| (&row.id, row.name.as_str()))
        .collect();
    for chunk in containers.chunks(64) {
        let format = listing::CONTAINER_IMAGES;
        let mut args = vec!["container", "inspect", "--format", format];
        args.extend(chunk.iter().map(|row| row.id.as_str()));
        let text = target.read_whole(&args, listing::LISTING_LIMIT).await?;
        let found = listing::container_images(&text);
        ensure!(found.rows.len() == chunk.len(), UNKNOWN);
        for (container, image) in found.rows {
            let name = names.get(&container).copied().unwrap_or_default();
            users.entry(image).or_default().push(name.to_owned());
        }
    }
    Ok(users)
}
