//! Button, IconButton, tips, TextField, TextArea and Select.
use super::stage::{Stage, gallery};
use crate::{Gallery, Theme, TipLayer};
use i_slint_backend_testing::AccessibleRole::{Button, Combobox, ListItem, TextInput};
use slint::{Global, platform::Key};

#[test]
fn a_button_answers_to_pointer_keys_and_assistive_tools() {
    let stage = gallery("buttons");
    let button = stage.button("Secondary");
    stage.click(&button);
    assert_eq!(stage.log(), "secondary;");
    // A click gives it the focus, so the keys now belong to it.
    assert_eq!(stage.focus(), "Secondary");
    stage.key(Key::Return);
    stage.key(Key::Space);
    assert_eq!(stage.log(), "secondary;secondary;");
    stage.held(Key::Return);
    stage.held(Key::Space);
    assert_eq!(stage.log(), "", "a held key is one press");
    button.invoke_accessible_default_action();
    assert_eq!(stage.log(), "secondary;");
    stage.key("x");
    assert_eq!(stage.log(), "");
}

#[test]
fn disabled_and_busy_buttons_do_nothing() {
    let stage = gallery("buttons");
    for label in [
        "Primary disabled",
        "Disabled",
        "With reason",
        "Busy",
        "Busy with icon",
        "Icon disabled",
    ] {
        let button = stage.button(label);
        stage.click(&button);
        button.invoke_accessible_default_action();
        assert_eq!(stage.log(), "", "{label}");
    }
    // Focus and keys on the two that keep the focus.
    for label in ["With reason", "Busy"] {
        stage.click(&stage.button(label));
        assert_eq!(stage.focus(), label);
        stage.key(Key::Return);
        assert_eq!(stage.log(), "", "{label}");
    }
    let order = stage.tab_round(Key::Tab);
    assert!(order.contains(&"With reason".into()), "{order:?}");
    assert!(order.contains(&"Busy".into()), "{order:?}");
    assert!(!order.contains(&"Disabled".into()), "{order:?}");
    assert!(!order.contains(&"Primary disabled".into()), "{order:?}");
}

#[test]
fn buttons_say_what_state_they_are_in() {
    let stage = gallery("buttons");
    let button = |label| stage.button(label);
    assert_eq!(button("Primary").accessible_enabled(), Some(true));
    assert_eq!(button("Disabled").accessible_enabled(), Some(false));
    let reason = button("With reason");
    assert_eq!(reason.accessible_enabled(), Some(false));
    assert_eq!(
        reason.accessible_description().unwrap(),
        "Choose an inventory file first."
    );
    assert_eq!(
        button("Busy").accessible_description().unwrap(),
        "Connecting"
    );
    assert_eq!(button("Pressed").accessible_checkable(), Some(true));
    assert_eq!(button("Pressed").accessible_checked(), Some(true));
    assert_eq!(button("Primary").accessible_checkable(), Some(false));
    assert_eq!(button("Expanded").accessible_expanded(), Some(true));
    // The name is not read a second time as a description.
    assert_eq!(button("Icon button").accessible_description().unwrap(), "");
}

#[test]
fn busy_keeps_the_width() {
    // High enough for every page: what is out of view is not found.
    let stage = Stage::new(Gallery::new, 1000, 5000);
    // Four letters each, in a font with one width.
    assert_eq!(stage.button("Busy").size(), stage.button("Left").size());
}

#[test]
fn tab_follows_the_page_and_shift_tab_goes_back() {
    let stage = gallery("buttons");
    let there = stage.tab_round(Key::Tab);
    assert_eq!(
        there[..6],
        [
            "Primary",
            "Secondary",
            "Ghost",
            "Danger",
            "With reason",
            "Busy"
        ]
    );
    stage.ui.invoke_focus_opener();
    let mut back = stage.tab_round(Key::Backtab);
    back.reverse();
    let at = back.iter().position(|name| *name == there[0]).unwrap();
    back.rotate_left(at);
    assert_eq!(there, back);
}

#[test]
fn the_ring_is_for_the_keyboard() {
    let stage = gallery("buttons");
    let button = stage.button("Secondary");
    let ring = Theme::get(&stage.ui).get_ring();
    let ringed = |stage: &Stage<Gallery>| stage.shows(&button, 6., ring);
    assert!(!ringed(&stage));
    stage.click(&button);
    assert!(!ringed(&stage), "a click shows no ring");
    stage.key(Key::Tab);
    stage.key(Key::Backtab);
    assert_eq!(stage.focus(), "Secondary");
    assert!(ringed(&stage));
    stage.key(Key::Tab);
    assert!(!ringed(&stage));
}

#[test]
fn a_tip_comes_with_the_focus_and_after_a_moment_of_hovering() {
    let stage = gallery("buttons");
    let layer = TipLayer::get(&stage.ui);
    stage.click(&stage.button("Busy"));
    stage.key(Key::Backtab);
    assert_eq!(stage.focus(), "With reason");
    assert_eq!(layer.get_text(), "Choose an inventory file first.");
    stage.shoot("tip-focus");
    stage.key(Key::Escape);
    assert_eq!(layer.get_text(), "");
    assert_eq!(stage.focus(), "With reason", "Escape only hides the tip");
    stage.key(Key::Backtab);
    stage.key(Key::Tab);
    assert_ne!(layer.get_text(), "");
    stage.key(Key::Tab);
    assert_eq!(layer.get_text(), "", "the tip goes with the focus");
    stage.click(&stage.button("With reason"));
    assert_eq!(layer.get_text(), "", "a click shows no tip");

    stage.point_at(stage.center(&stage.button("Small")));
    let before = stage.picture();
    stage.wait(300);
    assert!(stage.picture() == before, "too early");
    stage.wait(300);
    assert!(stage.shoot("tip-hover") != before);
    stage.point_at(slint::LogicalPosition::new(900., 1400.));
    assert!(stage.picture() != before, "the button is no longer hovered");
}

/// Tab until the control with this name has the focus.
fn tab_to(stage: &Stage<Gallery>, label: &str) {
    for _ in 0..50 {
        stage.key(Key::Tab);
        if stage.focus() == label {
            return;
        }
    }
    panic!("Tab does not reach {label}");
}

#[test]
fn a_tip_goes_with_its_control() {
    let stage = gallery("states");
    let layer = TipLayer::get(&stage.ui);
    tab_to(&stage, "Dismiss");
    stage.wait(5000);
    assert_eq!(layer.get_text(), "Dismiss", "it stays with the focus");
    // The program removes the control: nothing tells it that the focus is gone.
    stage.ui.set_page("text".into());
    stage.settle();
    assert_eq!(stage.focus(), "");
    stage.wait(1100);
    assert_eq!(layer.get_text(), "");

    // Its own action may remove it, so the tip goes first.
    stage.ui.set_page("states".into());
    stage.settle();
    tab_to(&stage, "Dismiss");
    assert_eq!(layer.get_text(), "Dismiss");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "banner dismissed;");
    assert_eq!(layer.get_text(), "");
    stage.ui.set_page("choices".into());
    stage.settle();
    tab_to(&stage, "Office VPN");
    assert_eq!(layer.get_text(), "Connect");
    stage.key(Key::Space);
    assert_eq!(stage.log(), "switch on;");
    assert_eq!(layer.get_text(), "");
    // An action that does nothing leaves the reason to read.
    tab_to(&stage, "Switch reason");
    stage.key(Key::Return);
    assert_eq!(layer.get_text(), "Import a profile first.");
}

#[test]
fn a_text_field_edits_accepts_and_reports() {
    let stage = gallery("fields");
    let field = stage.get(TextInput, "Text");
    assert_eq!(field.accessible_value().unwrap(), "web-1");
    assert_eq!(
        field.accessible_description().unwrap(),
        "A name you will recognise."
    );
    stage.click(&field);
    assert_eq!(stage.focus(), "Text");
    stage.key(Key::End);
    stage.write("2");
    assert_eq!(stage.log(), "edited web-12;");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "accepted web-12;");
    field.set_accessible_value("db");
    assert_eq!(stage.log(), "edited db;");

    let invalid = stage.get(TextInput, "Text invalid");
    assert_eq!(
        invalid.accessible_description().unwrap(),
        "Remove the space."
    );
    for label in ["Text disabled", "Text read-only"] {
        let field = stage.get(TextInput, label);
        let before = field.accessible_value();
        stage.click(&field);
        stage.write("x");
        field.set_accessible_value("x");
        assert_eq!(field.accessible_value(), before, "{label}");
    }
    assert_eq!(
        stage.get(TextInput, "Text disabled").accessible_enabled(),
        Some(false)
    );
    assert_eq!(
        stage
            .get(TextInput, "Text read-only")
            .accessible_read_only(),
        Some(true)
    );
    // Without a visible label the name is still there.
    stage.get(TextInput, "Hidden label");
}

#[test]
fn escape_clears_a_clearable_field() {
    let stage = gallery("fields");
    let field = stage.get(TextInput, "Clearable");
    stage.click(&field);
    stage.key(Key::Escape);
    assert_eq!(field.accessible_value().unwrap(), "");
    assert_eq!(stage.focus(), "Clearable");
    assert!(stage.all(Button, "Clear").is_empty());
    stage.write("web");
    stage.click(&stage.button("Clear"));
    assert_eq!(field.accessible_value().unwrap(), "");
    assert_eq!(stage.focus(), "Clearable");
}

#[test]
fn a_secret_shows_only_on_request() {
    let stage = gallery("fields");
    let field = stage.get(TextInput, "Secret");
    let hidden = stage.picture_of(&field);
    // Nor do assistive tools get it.
    let prompt = stage.get(TextInput, "Prompt secret");
    for field in [&field, &prompt] {
        assert_eq!(field.accessible_value().unwrap(), "");
    }
    // Only one of the two secrets offers to show itself.
    let show = stage.button("Show password");
    stage.click(&show);
    assert!(stage.picture_of(&field) != hidden);
    assert_eq!(field.accessible_value().unwrap(), "synthetic");
    stage.click(&stage.button("Hide password"));
    assert_eq!(field.accessible_value().unwrap(), "");
    stage.button("Show password");
    // Emptied and typed again, it starts hidden.
    stage.click(&stage.button("Show password"));
    field.set_accessible_value("");
    stage.settle();
    field.set_accessible_value("next");
    stage.settle();
    stage.button("Show password");
}

#[test]
fn a_long_value_keeps_the_cursor_in_view() {
    let stage = gallery("fields");
    let field = stage.get(TextInput, "Hidden label");
    stage.click(&field);
    let start = field.absolute_position().x;
    stage.write(&"wide ".repeat(40));
    assert!(field.absolute_position().x < start - 400.);
    stage.key(Key::Home);
    assert_eq!(field.absolute_position().x, start);
}

#[test]
fn a_text_area_edits_and_keeps_its_line_breaks() {
    let stage = gallery("areas");
    let area = stage.get(TextInput, "Area");
    assert_eq!(area.accessible_value().unwrap(), "one\ntwo");
    stage.click(&area);
    assert_eq!(stage.focus(), "Area");
    stage.write("x");
    assert_eq!(stage.log(), "area;");
    // Far more lines than it shows: it scrolls with the cursor.
    let top = area.absolute_position().y;
    for _ in 0..10 {
        stage.key(Key::Return);
    }
    assert!(area.absolute_position().y < top - 100.);
    stage.shoot("area-scrolled");
    stage.chord(Key::Control, Key::Home);
    assert_eq!(area.absolute_position().y, top);
    let fixed = stage.get(TextInput, "Area read-only");
    stage.click(&fixed);
    stage.write("x");
    assert_eq!(fixed.accessible_value().unwrap(), "read");
    assert_eq!(
        stage
            .get(TextInput, "Area invalid")
            .accessible_description()
            .unwrap(),
        "Enter at least one line."
    );
}

#[test]
fn a_select_works_closed_and_open() {
    let stage = gallery("areas");
    let select = stage.get(Combobox, "Select");
    let value = || select.accessible_value().unwrap().to_string();
    assert_eq!(value(), "Beta");
    stage.click(&select);
    assert_eq!(select.accessible_expanded(), Some(true));
    stage.shoot("select-open");
    stage.key(Key::Escape);
    assert_eq!(select.accessible_expanded(), Some(false));
    assert_eq!(stage.focus(), "Select");
    assert_eq!((value().as_str(), stage.log().as_str()), ("Beta", ""));

    stage.key(Key::DownArrow);
    assert_eq!(
        (value().as_str(), stage.log().as_str()),
        ("Gamma", "select 2;")
    );
    stage.key(Key::Return);
    stage.key(Key::End);
    // Far down, so the list had to scroll.
    stage.get(ListItem, "Kappa");
    assert_eq!(stage.announced(), "Kappa");
    stage.key(Key::UpArrow);
    assert_eq!(value(), "Gamma", "moving is not choosing");
    assert_eq!(stage.announced(), "Iota");
    stage.key(Key::Return);
    assert_eq!(
        (value().as_str(), stage.log().as_str()),
        ("Iota", "select 8;")
    );
    assert_eq!(stage.focus(), "Select");

    stage.key(Key::Space);
    stage.key(Key::Home);
    stage.in_popup(|| stage.click(&stage.get(ListItem, "Alpha")));
    assert_eq!(
        (value().as_str(), stage.log().as_str()),
        ("Alpha", "select 0;")
    );
    // A click elsewhere closes it and chooses nothing.
    stage.key(Key::Space);
    stage.click_at(slint::LogicalPosition::new(990., 1490.));
    assert_eq!(select.accessible_expanded(), Some(false));
    assert_eq!(value(), "Alpha");

    let disabled = stage.get(Combobox, "Select disabled");
    stage.click(&disabled);
    assert_eq!(disabled.accessible_expanded(), Some(false));
}
