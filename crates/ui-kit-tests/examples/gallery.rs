//! Shows the gallery in a window. The overlays open with the buttons at its end.
use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    ui_kit_tests::Gallery::new()?.run()
}
