//! The component gallery of the desktop interface (`crates/runtime/ui/gallery.slint`)
//! and its tests. Nothing of the product depends on this crate.
//!
//! `cargo run -p ui-kit-tests --example gallery` shows it in a window.

mod gallery {
    slint::include_modules!();
}
pub use gallery::*;

#[cfg(test)]
mod tests;
