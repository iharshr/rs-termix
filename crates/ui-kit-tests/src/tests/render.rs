//! Every state of the shared matrix has a specimen that looks and reads the
//! part, and no text is cut at any scale.
use super::stage::{Picture, Stage, gallery};
use crate::{
    Gallery, ListKind, Lists, Measure, Panes, SampleRow, Specimen, Theme, ToastItem, Tone,
};
use i_slint_backend_testing::{
    AccessibleRole::{
        self, Button, Checkbox, Combobox, Groupbox, ListItem, ProgressIndicator, RadioButton,
        Slider, Switch, Tab, Text, TextInput,
    },
    ElementHandle, ElementQuery, ElementRoot,
};
use slint::{
    ComponentHandle, Global, LogicalPosition, ModelRc, VecModel,
    platform::{Key, PointerEventButton},
};
use std::collections::BTreeMap;

const PAGES: [&str; 6] = ["buttons", "fields", "areas", "choices", "states", "text"];
const DIALOGS: [&str; 13] = [
    "dialog",
    "bare",
    "long",
    "guard",
    "busy",
    "danger",
    "notice",
    "confirm",
    "confirm-busy",
    "confirm-long",
    "typed",
    "plain",
    "",
];

fn states() -> serde_json::Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/web/tests/kit/states.json"
    );
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("the states of both kits are in {path}: {e}"));
    serde_json::from_str(&text).expect("states.json is JSON")
}
fn names(value: &serde_json::Value) -> Vec<String> {
    let list = value.as_array().expect("a list of states");
    list.iter()
        .map(|state| state.as_str().expect("the name of a state").into())
        .collect()
}

/// Where the gallery shows a component in a state. The name in the matrix is
/// the one of the web kit.
fn specimen(component: &str, state: &str) -> Option<(&'static str, AccessibleRole, &'static str)> {
    Some(match (component, state) {
        ("Button", "default") => ("buttons", Button, "Secondary"),
        ("Button", "disabled") => ("buttons", Button, "Disabled"),
        ("Button", "reason") => ("buttons", Button, "With reason"),
        ("Button", "busy") => ("buttons", Button, "Busy"),
        ("Button", "toggled") => ("buttons", Button, "Pressed"),
        ("Button", "expanded") => ("buttons", Button, "Expanded"),
        ("IconButton", "default") => ("buttons", Button, "Icon button"),
        ("IconButton", "disabled") => ("buttons", Button, "Icon disabled"),
        ("IconButton", "reason") => ("buttons", Button, "Icon reason"),
        ("IconButton", "busy") => ("buttons", Button, "Icon busy"),
        ("IconButton", "toggled") => ("buttons", Button, "Icon pressed"),
        ("IconButton", "expanded") => ("buttons", Button, "Icon expanded"),
        ("TextInput", "default") => ("fields", TextInput, "Text"),
        ("TextInput", "disabled") => ("fields", TextInput, "Text disabled"),
        ("TextInput", "invalid") => ("fields", TextInput, "Text invalid"),
        ("TextInput", "readonly") => ("fields", TextInput, "Text read-only"),
        ("TextInput", "required") => ("fields", TextInput, "Text required"),
        ("TextArea", "default") => ("areas", TextInput, "Area"),
        ("TextArea", "disabled") => ("areas", TextInput, "Area disabled"),
        ("TextArea", "invalid") => ("areas", TextInput, "Area invalid"),
        ("TextArea", "readonly") => ("areas", TextInput, "Area read-only"),
        ("TextArea", "required") => ("areas", TextInput, "Area required"),
        ("Select", "default") => ("areas", Combobox, "Select"),
        ("Select", "disabled") => ("areas", Combobox, "Select disabled"),
        ("Select", "invalid") => ("areas", Combobox, "Select invalid"),
        ("Checkbox", "default") => ("choices", Checkbox, "Check"),
        ("Checkbox", "disabled") => ("choices", Checkbox, "Check disabled"),
        ("Checkbox", "invalid") => ("choices", Checkbox, "Check invalid"),
        ("Checkbox", "checked") => ("choices", Checkbox, "Checked"),
        ("Checkbox", "mixed") => ("choices", Checkbox, "Mixed"),
        ("RadioGroup", "default") => ("choices", RadioButton, "Radio two"),
        ("RadioGroup", "disabled") => ("choices", RadioButton, "Yes"),
        ("RadioGroup", "disabled-option") => ("choices", RadioButton, "Radio off"),
        ("RadioGroup", "invalid") => ("choices", RadioButton, "Left"),
        ("RadioGroup", "checked") => ("choices", RadioButton, "Radio one"),
        ("Switch", "default" | "off") => ("choices", Switch, "Office VPN"),
        ("Switch", "disabled") => ("choices", Switch, "Switch disabled"),
        ("Switch", "reason") => ("choices", Switch, "Switch reason"),
        ("Switch", "busy") => ("choices", Switch, "Switch busy"),
        ("Switch", "error") => ("choices", Switch, "Switch error"),
        ("Switch", "on") => ("choices", Switch, "Switch on"),
        ("Tabs", "default") => ("states", Tab, "Volumes"),
        ("Tabs", "disabled") => ("states", Tab, "Nothing"),
        ("Tabs", "busy") => ("states", Tab, "Images"),
        ("Tabs", "selected") => ("states", Tab, "Containers"),
        ("MenuItem", "default") => ("menu", ListItem, "Copy name"),
        ("MenuItem", "disabled") => ("menu", ListItem, "Paste"),
        ("MenuItem", "reason") => ("menu", ListItem, "Move up"),
        ("MenuItem", "checked") => ("menu", Checkbox, "Pinned"),
        ("ListRow", "default") => ("list", ListItem, "plain"),
        ("ListRow", "busy") => ("list", ListItem, "busy"),
        ("ListRow", "selected") => ("list", ListItem, "selected"),
        ("ListRow", "active") => ("list", ListItem, "active"),
        ("Dialog", "default") => ("dialog", Groupbox, "Edit host"),
        ("Dialog", "busy") => ("busy", Groupbox, "Edit host"),
        ("Dialog", "danger") => ("danger", Groupbox, "The host key has changed"),
        ("Dialog", "long-text") => ("long", Groupbox, "Changed host key"),
        ("Dialog", "guard") => ("guard", Groupbox, "Edit host"),
        ("ConfirmDialog", "default") => ("plain", Groupbox, "Close the tab?"),
        ("ConfirmDialog", "busy") => ("confirm-busy", Groupbox, "Delete notes.txt?"),
        ("ConfirmDialog", "error") => ("confirm-error", Groupbox, "Delete notes.txt?"),
        ("ConfirmDialog", "danger") => ("confirm", Groupbox, "Delete notes.txt?"),
        ("ConfirmDialog", "long-text") => (
            "confirm-long",
            Groupbox,
            "Delete the directory with the very long name that needs more than one line in the title?",
        ),
        ("Banner", "default" | "info") => ("states", Text, "A host was imported."),
        ("Banner", "ok") => ("states", Text, "The backup is complete."),
        ("Banner", "warn") => (
            "states",
            Text,
            "Not encrypted. FTP sends the password in clear text.",
        ),
        ("Banner", "bad") => (
            "states",
            Text,
            "Could not connect to web-1. The server refused the password.",
        ),
        ("StatusDot", "default" | "on") => ("states", Text, "Connected"),
        ("StatusDot", "busy") => ("states", Text, "Connecting"),
        ("StatusDot", "warn") => ("states", Text, "Degraded"),
        ("StatusDot", "bad") => ("states", Text, "Failed"),
        ("StatusDot", "off") => ("states", Text, "Off"),
        ("Badge", "default" | "neutral") => ("states", Text, "12"),
        ("Badge", "accent") => ("states", Text, "accent"),
        ("Badge", "ok") => ("states", Text, "ok"),
        ("Badge", "warn") => ("states", Text, "warn"),
        ("Badge", "bad") => ("states", Text, "bad"),
        ("Badge", "info") => ("states", Text, "info"),
        ("Toast", "default" | "info") => ("toasts", Groupbox, "Toast info"),
        ("Toast", "ok") => ("toasts", Groupbox, "Toast ok"),
        ("Toast", "bad") => ("toasts", Groupbox, "Toast bad"),
        ("EmptyState", "default") => ("states", Text, "No hosts yet"),
        ("EmptyState", "compact") => ("states", Text, "No tunnels yet"),
        ("Skeleton", "default") => ("states", ProgressIndicator, "Loading hosts"),
        ("Spinner", "default" | "labelled") => ("states", ProgressIndicator, "Spinner"),
        ("SplitPane", "default") => ("text", Slider, "Resize parts"),
        _ => return None,
    })
}
/// Only the web kit has it: on the desktop a row of buttons is a plain layout.
const WEB_ONLY: [&str; 1] = ["Toolbar"];

fn toast(name: &str, tone: Tone) -> ToastItem {
    ToastItem {
        id: name.into(),
        text: format!("Toast {name}").into(),
        tone,
        ..Default::default()
    }
}
/// The gallery as it has to be to see the specimens of `page`.
fn show(page: &str) -> Stage<Gallery> {
    if PAGES.contains(&page) {
        let stage = gallery(page);
        stage.wait(200);
        return stage;
    }
    let stage = gallery("text");
    match page {
        "menu" => stage.click(&stage.button("Actions")),
        "toasts" => stage.ui.set_toasts(ModelRc::new(VecModel::from(vec![
            toast("info", Tone::Info),
            toast("ok", Tone::Ok),
            toast("bad", Tone::Bad),
        ]))),
        "confirm-error" => {
            stage.ui.set_confirm_error("The file is in use.".into());
            stage.open("confirm");
        }
        dialog => stage.open(dialog),
    }
    stage.settle();
    stage
}
fn rows() -> Stage<Lists> {
    let stage = Stage::new(Lists::new, 480, 400);
    Theme::get(&stage.ui).set_reduced_motion(true);
    stage.ui.set_kind(ListKind::Grid);
    let row = |name: &str| SampleRow {
        name: name.into(),
        detail: "idle".into(),
        selected: name == "selected",
        busy: name == "busy",
        ..Default::default()
    };
    stage.ui.set_rows(ModelRc::new(VecModel::from(
        ["active", "plain", "busy", "selected"].map(row).to_vec(),
    )));
    stage.settle();
    stage.ui.invoke_focus_list();
    stage.settle();
    stage
}

/// What assistive tools are told, for the states that have a property.
fn reads(state: &str, element: &ElementHandle) -> bool {
    match state {
        "disabled" | "reason" | "disabled-option" => {
            element.accessible_enabled() == Some(false)
                && (state != "reason"
                    || element
                        .accessible_description()
                        .is_some_and(|d| !d.is_empty()))
        }
        "toggled" | "checked" | "on" => element.accessible_checked() == Some(true),
        "off" => element.accessible_checked() != Some(true),
        "expanded" => element.accessible_expanded() == Some(true),
        "readonly" => element.accessible_read_only() == Some(true),
        "busy" => element
            .accessible_description()
            .is_some_and(|d| !d.is_empty()),
        "selected" => element.accessible_item_selected() == Some(true),
        _ => true,
    }
}

fn pointer_states<T: ComponentHandle + ElementRoot + 'static>(
    stage: &Stage<T>,
    what: &str,
    element: &ElementHandle,
    states: &[String],
) {
    let has = |name: &str| states.iter().any(|state| state == name);
    let at = {
        let (at, size) = (stage.position(element), element.size());
        // Rows have a button in the middle of their right half.
        LogicalPosition::new(at.x + size.width / 4., at.y + size.height / 2.)
    };
    stage.point_at(LogicalPosition::new(1., 1.));
    let rest = stage.picture_of(element);
    stage.point_at(at);
    let hover = stage.picture_of(element);
    if has("hover") {
        assert!(hover != rest, "{what}: hover looks like nothing");
    }
    if has("pressed") {
        stage.press(at, PointerEventButton::Left);
        assert!(
            stage.picture_of(element) != hover,
            "{what}: pressed looks like hover"
        );
        // Released elsewhere, so nothing is activated.
        let away = LogicalPosition::new(1., 1.);
        stage.point_at(away);
        stage.release(away, PointerEventButton::Left);
    }
}

#[test]
fn every_state_of_the_matrix_has_a_specimen() {
    let file = states();
    let mut stages: BTreeMap<&str, Stage<Gallery>> = BTreeMap::new();
    let list = rows();
    let pointer = names(&file["pointer"]);
    let mut seen = 0;
    for group in ["matrix", "display"] {
        for (component, value) in file[group].as_object().expect("components") {
            if WEB_ONLY.contains(&component.as_str()) {
                continue;
            }
            let states = names(value);
            let fixed = states
                .iter()
                .map(String::as_str)
                .filter(|state| !pointer.iter().any(|p| p == state) && *state != "selected-hover");
            for state in ["default"].into_iter().chain(fixed) {
                let what = format!("{component} {state}");
                let (page, role, label) =
                    specimen(component, state).unwrap_or_else(|| panic!("no specimen for {what}"));
                let element = if page == "list" {
                    list.get(role, label)
                } else {
                    let stage = stages.entry(page).or_insert_with(|| show(page));
                    // Dialogs that are not open are there too, but under another title.
                    let element = stage.get(role, label);
                    // The outline of a field lies around its text.
                    let theme = Theme::get(&stage.ui);
                    let mark = match (component.as_str(), state) {
                        (
                            "RadioGroup" | "Checkbox" | "TextInput" | "TextArea" | "Select",
                            "invalid",
                        )
                        | ("Switch", "error") => Some(theme.get_bad()),
                        ("Tabs", "selected")
                        | ("Checkbox", "checked" | "mixed")
                        | ("RadioGroup", "checked")
                        | ("Switch", "on")
                        | ("Button" | "IconButton", "toggled") => Some(theme.get_accent()),
                        _ => None,
                    };
                    if let Some(color) = mark {
                        assert!(stage.shows(&element, 10., color), "{what} is not marked");
                    }
                    element
                };
                if group == "matrix" {
                    assert!(reads(state, &element), "{what} is not said");
                }
                let size = element.size();
                assert!(size.width > 0. && size.height > 0., "{what} has no size");
                seen += 1;
            }
            let (page, role, label) = specimen(component, "default").expect("a default");
            if page == "list" {
                pointer_states(&list, component, &list.get(role, label), &states);
                let selected = [String::from("hover")];
                pointer_states(
                    &list,
                    "selected row",
                    &list.get(role, "selected"),
                    &selected,
                );
            } else if group == "matrix" {
                let stage = &stages[page];
                let run = || pointer_states(stage, component, &stage.get(role, label), &states);
                if page == "menu" {
                    stage.in_popup(run)
                } else {
                    run()
                }
            }
        }
    }
    assert!(seen > 80, "only {seen} states");
}

/// One component alone. Words and size are the same in every state.
fn alone(kind: &str, state: &str) -> Stage<Specimen> {
    let stage = Stage::new(Specimen::new, 480, 400);
    Theme::get(&stage.ui).set_reduced_motion(true);
    stage.ui.set_kind(kind.into());
    stage.ui.set_state(state.into());
    stage.settle();
    if kind == "MenuItem" {
        stage.ui.invoke_open_menu();
        stage.settle();
    }
    stage
}
/// Only another name for the default.
const SAME_AS_DEFAULT: [(&str, &str); 6] = [
    ("Switch", "off"),
    ("Banner", "info"),
    ("StatusDot", "on"),
    ("Badge", "neutral"),
    ("Toast", "info"),
    ("Spinner", "labelled"),
];

#[test]
fn states_differ_from_each_other() {
    let file = states();
    let pointer = names(&file["pointer"]);
    let mut compared = 0;
    for group in ["matrix", "display"] {
        for (component, value) in file[group].as_object().expect("components") {
            if WEB_ONLY.contains(&component.as_str()) {
                continue;
            }
            let default = alone(component, "default").picture();
            let mut seen: Vec<(String, Picture)> = vec![("default".into(), default)];
            for state in names(value) {
                // A long text is other words, not another look.
                if pointer.contains(&state) || state == "selected-hover" || state == "long-text" {
                    continue;
                }
                let picture = alone(component, &state).picture();
                if SAME_AS_DEFAULT.contains(&(component.as_str(), state.as_str())) {
                    assert!(picture == seen[0].1, "{component} {state} is the default");
                    continue;
                }
                for (other, before) in &seen {
                    assert!(
                        picture != *before,
                        "{component}: {state} looks like {other}"
                    );
                    compared += 1;
                }
                seen.push((state, picture));
            }
        }
    }
    assert!(compared > 90, "only {compared} pairs");
}

#[test]
fn what_is_busy_turns() {
    for kind in [
        "Button",
        "IconButton",
        "Switch",
        "Tabs",
        "ListRow",
        "Dialog",
        "ConfirmDialog",
    ] {
        for (state, turns) in [("default", false), ("busy", true)] {
            let stage = alone(kind, state);
            Theme::get(&stage.ui).set_reduced_motion(false);
            stage.wait(300);
            let before = stage.picture();
            stage.wait(300);
            assert_eq!(stage.picture() != before, turns, "{kind} {state}");
        }
    }
}

#[test]
fn a_status_dot_differs_by_its_shape() {
    // Which pixels are drawn, whatever their colour.
    let shape = |state: &str| -> Vec<bool> {
        let stage = alone("StatusDot", state);
        stage.scale(4.);
        let picture = stage.picture();
        let ground = picture.pixels[0];
        let far = |p: &slint::Rgb8Pixel| -> u32 {
            let one = |a: u8, b: u8| u32::from(a.abs_diff(b));
            one(p.r, ground.r) + one(p.g, ground.g) + one(p.b, ground.b)
        };
        let most = picture.pixels.iter().map(far).max().unwrap();
        assert!(most > 100, "{state} draws nothing");
        picture.pixels.iter().map(|p| 2 * far(p) > most).collect()
    };
    let shapes = ["on", "busy", "warn", "bad", "off"].map(|state| (state, shape(state)));
    for (at, (state, one)) in shapes.iter().enumerate() {
        for (other, two) in &shapes[..at] {
            let differ = one.iter().zip(two).filter(|(a, b)| a != b).count();
            // Of 48 x 48. The same shape in another colour differs by a few at its edge.
            assert!(differ > 60, "{state} and {other} differ by {differ}");
        }
    }
}

#[test]
fn a_menu_has_a_shadow() {
    let stage = gallery("text");
    let button = stage.button("Actions");
    let before = stage.picture();
    stage.click(&button);
    let entry = stage.get(ListItem, "Delete…");
    let (at, size) = stage.in_popup(|| (stage.position(&entry), entry.size()));
    // The panel ends 4 below its last entry; the button and the page are left of it.
    let pixel = |picture: &Picture, below: f32| {
        let (x, y) = (at.x + size.width / 2., at.y + size.height + below);
        picture.pixels[y as usize * picture.width as usize + x as usize]
    };
    let after = stage.picture();
    let sum = |p: slint::Rgb8Pixel| u32::from(p.r) + u32::from(p.g) + u32::from(p.b);
    assert!(sum(pixel(&after, 8.)) < sum(pixel(&before, 8.)));
    assert_eq!(pixel(&after, 60.), pixel(&before, 60.));

    // It lines up with its button, and a click on the shadow is one beside it.
    let first = stage.get(ListItem, "Open");
    let left = stage.in_popup(|| stage.position(&first)).x;
    assert_eq!(left, button.absolute_position().x + 4.);
    stage.click_at(LogicalPosition::new(at.x + 20., at.y + size.height + 12.));
    assert_eq!(button.accessible_expanded(), Some(false));
    assert_eq!(stage.focus(), "Actions");
    assert_eq!(stage.log(), "");

    // A window paints only what changed. Nothing of the shadow may stay behind.
    let mut kept = stage.picture();
    let closed = kept.clone();
    // The first one after a change of method paints everything.
    stage.repaint(&mut kept);
    stage.key(Key::Return);
    stage.repaint(&mut kept);
    assert!(kept != closed);
    stage.key(Key::Escape);
    stage.repaint(&mut kept);
    assert!(
        kept == stage.picture(),
        "part of the closed menu is still there"
    );
}

#[test]
fn disabled_controls_do_not_react_to_the_pointer() {
    for (page, role, label) in [
        ("buttons", Button, "Disabled"),
        ("buttons", Button, "With reason"),
        ("fields", TextInput, "Text disabled"),
        ("areas", Combobox, "Select disabled"),
        ("choices", Checkbox, "Check disabled"),
        ("choices", Switch, "Switch disabled"),
        ("choices", RadioButton, "Radio off"),
        ("states", Tab, "Nothing"),
    ] {
        let stage = gallery(page);
        let element = stage.get(role, label);
        let rest = stage.picture_of(&element);
        stage.point_at(stage.center(&element));
        assert!(stage.picture_of(&element) == rest, "{label}");
    }
}

/// Every text of the kit gets the room it wants. The lines are counted at the
/// width it has, so a line that is too long counts as cut too.
fn nothing_is_cut<T: ComponentHandle + ElementRoot + 'static>(
    stage: &Stage<T>,
    measure: &Stage<Measure>,
    what: &str,
) -> usize {
    let mut checked = 0;
    for kind in ["Label", "Strong", "Muted", "Micro", "Title", "Prose"] {
        let texts = ElementQuery::from_root(&stage.ui)
            .match_type_name(kind)
            .find_all();
        for text in texts {
            let words = text.accessible_label().unwrap_or_default();
            let size = text.size();
            if words.is_empty() || text.computed_opacity() == 0. {
                continue;
            }
            measure.ui.set_kind(kind.into());
            measure.ui.set_text(words.clone());
            // Sizes are whole pixels; the last one may be shared.
            measure.ui.set_room(size.width + 1.);
            let high = measure.ui.get_high();
            assert!(
                high <= size.height + 1.,
                "{what}: {kind} {words:?} needs {high} and has {size:?}"
            );
            checked += 1;
        }
    }
    // And no control is smaller than its words.
    for role in [Button, Tab, Checkbox, Switch, RadioButton] {
        for control in ElementQuery::from_root(&stage.ui)
            .match_accessible_role(role)
            .find_all()
        {
            let (at, size) = (control.absolute_position(), control.size());
            for text in control
                .query_descendants()
                .match_inherits("Label")
                .find_all()
            {
                let (x, width) = (text.absolute_position().x, text.size().width);
                assert!(
                    size.width == 0. || (x >= at.x - 0.5 && x + width <= at.x + size.width + 1.),
                    "{what}: {:?} reaches out of its control",
                    text.accessible_label()
                );
            }
        }
    }
    checked
}

/// `screen` is the scale of the display, `text` the setting that comes later.
fn no_text_is_cut(screen: f32, text: f32) {
    let measure = Stage::new(Measure::new, 100, 100);
    measure.scale(screen);
    Theme::get(&measure.ui).set_scale(text);
    let mut checked = 0;
    for page in PAGES.into_iter().chain(DIALOGS) {
        let stage = show(page);
        stage.scale(screen);
        Theme::get(&stage.ui).set_scale(text);
        stage.settle();
        let name = if page.is_empty() { "all" } else { page };
        checked += nothing_is_cut(&stage, &measure, &format!("{name} at {screen} and {text}"));
        let picture = stage.shoot(&format!("{name}-{screen}-{text}"));
        assert_eq!(picture.width, (1000. * screen) as u32);
        assert!(picture.pixels.iter().any(|p| *p != picture.pixels[0]));
    }
    assert!(checked > 100, "only {checked} texts");
    let list = rows();
    list.scale(screen);
    Theme::get(&list.ui).set_scale(text);
    list.settle();
    nothing_is_cut(&list, &measure, "list");
    list.shoot(&format!("rows-{screen}-{text}"));
}
#[test]
fn no_text_is_cut_at_scale_1() {
    no_text_is_cut(1., 1.);
}
#[test]
fn no_text_is_cut_at_scale_1_25() {
    no_text_is_cut(1.25, 1.);
}
#[test]
fn no_text_is_cut_at_scale_1_5() {
    no_text_is_cut(1.5, 1.);
}
#[test]
fn no_text_is_cut_at_scale_2() {
    no_text_is_cut(2., 1.);
}
#[test]
fn no_text_is_cut_with_larger_text() {
    no_text_is_cut(1., 1.5);
}

#[test]
fn a_narrow_window_cuts_nothing_either() {
    let measure = Stage::new(Measure::new, 100, 100);
    for overlay in ["confirm", "confirm-long", "danger", "typed"] {
        let stage = Stage::new(Gallery::new, 380, 700);
        stage.ui.set_page("text".into());
        stage.open(overlay);
        let title = match overlay {
            "confirm" => "Delete notes.txt?",
            "danger" => "The host key has changed",
            "typed" => "Delete volume data?",
            _ => specimen("ConfirmDialog", "long-text").unwrap().2,
        };
        let dialog = stage.get(Groupbox, title);
        assert!(dialog.size().width <= 380. - 2. * 16. + 0.5);
        nothing_is_cut(&stage, &measure, overlay);
        stage.shoot(&format!("narrow-{overlay}"));
    }
}

#[test]
fn pictures_are_the_same_every_time() {
    for page in PAGES {
        assert!(
            show(page).picture() == show(page).picture(),
            "{page} differs"
        );
    }
}

#[test]
fn a_tool_pane_keeps_its_usable_size() {
    let stage = Stage::new(Panes::new, 200, 200);
    assert_eq!(stage.ui.get_content(), 460.);
    let stage = Stage::new(Panes::new, 900, 600);
    assert_eq!(stage.ui.get_content(), 900.);
    // The controls of the toolkit that are not converted yet work here too.
    stage.click(&stage.get(TextInput, "Line"));
    stage.write("text");
    let line = stage.get(TextInput, "Line");
    assert_eq!(line.accessible_value().unwrap(), "text");
    let choice = stage.get(Combobox, "Box");
    stage.click(&choice);
    stage.key(Key::DownArrow);
    stage.key(Key::Return);
    assert_eq!(choice.accessible_value().unwrap(), "Two");
}
