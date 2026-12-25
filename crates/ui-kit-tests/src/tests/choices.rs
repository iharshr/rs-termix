//! Checkbox, Switch, RadioGroup, Segment and TabRow.
use super::stage::gallery;
use crate::Theme;
use i_slint_backend_testing::AccessibleRole::{Checkbox, RadioButton, RadioGroup, Switch, Tab};
use slint::{Global, platform::Key};

#[test]
fn a_checkbox_toggles() {
    let stage = gallery("choices");
    let check = stage.get(Checkbox, "Check");
    assert_eq!(check.accessible_checked(), Some(false));
    stage.click(&check);
    assert_eq!(check.accessible_checked(), Some(true));
    stage.key(Key::Space);
    assert_eq!(check.accessible_checked(), Some(false));
    stage.held(Key::Space);
    assert_eq!(check.accessible_checked(), Some(false));
    check.invoke_accessible_default_action();
    assert_eq!(stage.log(), "check on;check off;check on;");
    // Enter belongs to the form, not to the box.
    stage.key(Key::Return);
    assert_eq!(stage.log(), "");

    let mixed = stage.get(Checkbox, "Mixed");
    assert_eq!(mixed.accessible_description().unwrap(), "Some selected");
    let disabled = stage.get(Checkbox, "Check disabled");
    stage.click(&disabled);
    disabled.invoke_accessible_default_action();
    assert_eq!(stage.log(), "");
    assert_eq!(disabled.accessible_checked(), Some(false));
    // Without a visible label it still has a name and room to be hit.
    let bare = stage.get(Checkbox, "Check bare").size();
    assert!(bare.width >= 28. && bare.height >= 28., "{bare:?}");
}

#[test]
fn a_switch_moves_only_when_its_owner_says_so() {
    let stage = gallery("choices");
    let vpn = stage.get(Switch, "Office VPN");
    stage.click(&vpn);
    assert_eq!(stage.log(), "switch on;");
    assert_eq!(vpn.accessible_checked(), Some(false));
    stage.ui.set_vpn(true);
    stage.settle();
    assert_eq!(vpn.accessible_checked(), Some(true));
    for key in [Key::Space, Key::Return] {
        stage.key(key);
        assert_eq!(stage.log(), "switch off;");
    }
    vpn.invoke_accessible_default_action();
    assert_eq!(stage.log(), "switch off;");
    // The name never changes with the state.
    assert_eq!(vpn.accessible_label().unwrap(), "Office VPN");
}

#[test]
fn a_busy_switch_cancels() {
    let stage = gallery("choices");
    let busy = stage.get(Switch, "Switch busy");
    // Still the last confirmed value, and enabled.
    assert_eq!(busy.accessible_checked(), Some(false));
    assert_eq!(busy.accessible_enabled(), Some(true));
    assert_eq!(
        busy.accessible_description().unwrap(),
        "Connecting. Activate to cancel."
    );
    stage.click(&busy);
    assert_eq!(stage.focus(), "Switch busy");
    stage.key(Key::Space);
    stage.key(Key::Return);
    busy.invoke_accessible_default_action();
    assert_eq!(stage.log(), "cancel;cancel;cancel;cancel;");
    stage.held(Key::Space);
    assert_eq!(stage.log(), "", "a held key does not cancel twice");
}

#[test]
fn a_switch_explains_errors_and_reasons() {
    let stage = gallery("choices");
    let error = stage.get(Switch, "Switch error");
    assert_eq!(error.accessible_checked(), Some(false));
    assert_eq!(
        error.accessible_description().unwrap(),
        "The server refused."
    );
    stage.click(&error);
    assert_eq!(stage.log(), "retry;");
    let reason = stage.get(Switch, "Switch reason");
    assert_eq!(reason.accessible_enabled(), Some(false));
    assert_eq!(
        reason.accessible_description().unwrap(),
        "Import a profile first."
    );
    for label in ["Switch disabled", "Switch reason"] {
        let switch = stage.get(Switch, label);
        stage.click(&switch);
        switch.invoke_accessible_default_action();
        assert_eq!(stage.log(), "", "{label}");
    }
    stage.click(&reason);
    assert_eq!(stage.focus(), "Switch reason");
}

#[test]
fn the_spinner_turns_unless_motion_is_reduced() {
    let stage = gallery("choices");
    let busy = stage.get(Switch, "Switch busy");
    let still = stage.picture_of(&busy);
    stage.wait(300);
    assert!(stage.picture_of(&busy) == still);
    Theme::get(&stage.ui).set_reduced_motion(false);
    stage.wait(300);
    assert!(stage.picture_of(&busy) != still);
}

#[test]
fn radio_buttons_are_one_stop_and_pass_what_is_disabled() {
    let stage = gallery("choices");
    let checked = |label| {
        stage
            .get(RadioButton, label)
            .accessible_checked()
            .unwrap_or_default()
    };
    assert!(checked("Radio one"));
    stage.click(&stage.get(RadioButton, "Radio one"));
    assert_eq!(stage.focus(), "Radio");
    stage.key(Key::DownArrow);
    assert!(checked("Radio two"));
    assert_eq!(stage.log(), "radio 2;");
    assert_eq!(stage.announced(), "Radio two");
    stage.key(Key::DownArrow);
    assert!(checked("Radio one"), "it wraps");
    stage.key(Key::UpArrow);
    assert!(checked("Radio two"));
    stage.key(Key::Home);
    assert!(checked("Radio one"));
    stage.key(Key::End);
    assert!(checked("Radio two"));
    stage.log();
    let off = stage.get(RadioButton, "Radio off");
    stage.click(&off);
    off.invoke_accessible_default_action();
    assert_eq!(stage.log(), "");
    stage
        .get(RadioButton, "Radio one")
        .invoke_accessible_default_action();
    assert_eq!(stage.log(), "radio 0;");

    // Nothing chosen: Space takes the first one.
    let group = stage.get(RadioGroup, "Radio invalid");
    assert_eq!(group.accessible_description().unwrap(), "Choose one.");
    stage.click(&stage.get(RadioButton, "Right"));
    assert!(checked("Right") && !checked("Left"));
    stage.key(Key::Tab);
    assert_eq!(stage.focus(), "Segment", "one Tab leaves the group");
    stage.key(Key::RightArrow);
    assert!(checked("Push"));
    assert_eq!(stage.announced(), "Push");
    stage.key(Key::RightArrow);
    assert!(checked("Pull"), "Never is disabled");
    stage.click(&stage.get(RadioButton, "Never"));
    assert!(checked("Pull"));
    stage.click(&stage.get(RadioButton, "No"));
    assert!(checked("Yes") && !checked("No"));
}

#[test]
fn tabs_are_one_stop() {
    let stage = gallery("states");
    let tab = |label| stage.get(Tab, label);
    assert_eq!(tab("Containers").accessible_item_selected(), Some(true));
    assert_eq!(tab("Containers").accessible_description().unwrap(), "4");
    assert_eq!(tab("Images").accessible_description().unwrap(), "Working");
    stage.click(&tab("Containers"));
    assert_eq!(stage.focus(), "Tabs");
    stage.key(Key::RightArrow);
    stage.key(Key::RightArrow);
    assert_eq!(stage.log(), "tab 1;tab 3;");
    assert_eq!(stage.announced(), "Volumes");
    assert_eq!(tab("Volumes").accessible_item_selected(), Some(true));
    stage.key(Key::RightArrow);
    stage.key(Key::LeftArrow);
    stage.key(Key::Home);
    stage.key(Key::End);
    assert_eq!(stage.log(), "tab 0;tab 3;tab 0;tab 3;");
    stage.click(&tab("Nothing"));
    tab("Nothing").invoke_accessible_default_action();
    assert_eq!(stage.log(), "");
    stage.click(&tab("Images"));
    assert_eq!(stage.log(), "tab 1;");
    stage.key(Key::Backtab);
    assert_ne!(stage.focus(), "Tabs");
}
