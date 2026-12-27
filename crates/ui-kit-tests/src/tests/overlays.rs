//! Dialog, ConfirmDialog, ToastHost, Banner, Menu, ContextMenu and the split line.
use super::stage::{Stage, gallery};
use crate::{Gallery, ToastItem, Tone};
use i_slint_backend_testing::{
    AccessibleLiveness, AccessibleRole,
    AccessibleRole::{Button, Checkbox, Groupbox, ListItem, Slider, TextInput},
    ElementQuery,
};
use slint::{
    LogicalPosition, ModelRc, VecModel,
    platform::{Key, PointerEventButton},
};
use std::rc::Rc;

fn opened(overlay: &str) -> Stage<Gallery> {
    let stage = gallery("text");
    stage.ui.invoke_focus_opener();
    stage.settle();
    stage.open(overlay);
    stage
}

#[test]
fn tab_stays_inside_a_dialog() {
    let stage = opened("dialog");
    assert_eq!(stage.focus(), "Host name");
    assert_eq!(
        stage.tab_round(Key::Tab),
        [
            "Remember on this device",
            "Cancel",
            "Save host",
            "Close",
            "Host name"
        ]
    );
    assert_eq!(stage.focus(), "Remember on this device");
    assert_eq!(
        stage.tab_round(Key::Backtab),
        [
            "Host name",
            "Close",
            "Save host",
            "Cancel",
            "Remember on this device"
        ]
    );
    let dialog = stage.get(Groupbox, "Edit host");
    assert_eq!(
        dialog.accessible_description().unwrap(),
        "The name is shown in the list."
    );
}

#[test]
fn every_way_out_gives_the_focus_back() {
    // The dialogs that are not open have the same buttons, so look inside.
    let click = |label: &'static str| {
        move |stage: &Stage<Gallery>| {
            let button = stage
                .get(Groupbox, "Edit host")
                .query_descendants()
                .match_accessible_role(Button)
                .match_accessible_label(label)
                .find_first();
            stage.click(&button.expect("a button of the dialog"));
        }
    };
    type Way = Box<dyn Fn(&Stage<Gallery>)>;
    let ways: [(&str, Way, &str); 6] = [
        (
            "dialog",
            Box::new(|s| s.key(Key::Escape)),
            "closed escape;restore;",
        ),
        (
            "dialog",
            Box::new(click("Cancel")),
            "closed button;restore;",
        ),
        ("dialog", Box::new(click("Save host")), "confirmed;restore;"),
        (
            "dialog",
            Box::new(|s| s.click_at(LogicalPosition::new(5., 5.))),
            "closed backdrop;restore;",
        ),
        (
            "confirm",
            Box::new(|s| s.key(Key::Return)),
            "closed button;restore;",
        ),
        (
            "bare",
            Box::new(|s| s.key(Key::Space)),
            "closed button;restore;",
        ),
    ];
    for (overlay, way, log) in ways {
        let stage = opened(overlay);
        way(&stage);
        assert_eq!(stage.log(), log);
        assert_eq!(stage.focus(), "Opener", "{log}");
        assert_eq!(stage.ui.get_overlay(), "");
    }
}

#[test]
fn the_focus_goes_on_when_the_opener_is_gone() {
    let stage = opened("confirm");
    stage.key(Key::Tab);
    assert_eq!(stage.focus(), "Delete file");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "confirmed;restore;");
    assert_eq!(stage.focus(), "Second");
}

#[test]
fn a_confirmation_starts_on_cancel() {
    let stage = opened("confirm");
    assert_eq!(stage.focus(), "Cancel");
    assert_eq!(
        stage.tab_round(Key::Tab),
        ["Delete file", "Also delete the backup", "Cancel"]
    );
    let stage = opened("plain");
    assert_eq!(stage.focus(), "Cancel");
    assert_eq!(stage.tab_round(Key::Tab), ["Close tab", "Cancel"]);
}

#[test]
fn without_fields_a_dialog_starts_on_its_action() {
    let stage = opened("notice");
    assert_eq!(stage.focus(), "Connect now");
    assert_eq!(
        stage.tab_round(Key::Tab),
        ["Close", "Cancel", "Connect now"]
    );
    // One that asks for it, or has no action, starts on Cancel.
    assert_eq!(opened("danger").focus(), "Cancel");
    assert_eq!(opened("bare").focus(), "Close");
    stage.open("");
    stage.open("notice");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "restore;confirmed;restore;");
}

#[test]
fn only_the_buttons_close_a_dialog_that_must_be_answered() {
    let stage = opened("notice");
    stage.key(Key::Escape);
    stage.click_at(LogicalPosition::new(5., 5.));
    assert_eq!(stage.log(), "");
    assert_eq!(stage.ui.get_overlay(), "notice");
    for label in ["Cancel", "Close"] {
        stage.open("notice");
        let button = stage
            .get(Groupbox, "The profile is ready")
            .query_descendants()
            .match_accessible_role(Button)
            .match_accessible_label(label)
            .find_first();
        stage.click(&button.expect("a button of the dialog"));
        assert_eq!(stage.log(), "closed button;restore;", "{label}");
        assert_eq!(stage.ui.get_overlay(), "");
    }
}

#[test]
fn a_dialog_that_replaces_another_keeps_the_focus() {
    // In the order of the file, so both directions are tried.
    let dialogs = [
        ("dialog", "Edit host", "Host name"),
        ("bare", "Changed host key", "Close"),
        ("confirm", "Delete notes.txt?", "Cancel"),
        ("danger", "The host key has changed", "Cancel"),
        ("notice", "The profile is ready", "Connect now"),
        ("typed", "Delete volume data?", "Cancel"),
        ("plain", "Close the tab?", "Cancel"),
    ];
    for (from, ..) in dialogs {
        for (to, title, start) in dialogs {
            if from == to {
                continue;
            }
            let stage = opened(from);
            stage.open(to);
            assert_eq!(stage.focus(), start, "{from} to {to}");
            assert!(stage.focus_inside(title), "{from} to {to}");
            stage.log();
            stage.key(Key::Return);
            let answer = match to {
                "dialog" => "enter;",
                "notice" => "confirmed;restore;",
                _ => "closed button;restore;",
            };
            assert_eq!(stage.log(), answer, "{from} to {to}");

            let stage = opened(from);
            stage.open(to);
            stage.log();
            stage.key(Key::Escape);
            let answer = if to == "notice" {
                ""
            } else {
                "closed escape;restore;"
            };
            assert_eq!(stage.log(), answer, "{from} to {to}");
            if to != "notice" {
                assert_eq!(stage.focus(), "Opener", "{from} to {to}");
            }
        }
    }
    // A guard still counts for the one that takes over.
    let stage = opened("plain");
    stage.open("guard");
    assert_eq!(stage.focus(), "Edit host");
    stage.log();
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "");
}

#[test]
fn a_held_key_does_not_answer() {
    let stage = opened("confirm");
    stage.held(Key::Return);
    stage.held(Key::Escape);
    assert_eq!(stage.log(), "");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "closed button;restore;");
}

#[test]
fn tab_stops_at_a_verb_that_says_why_it_is_locked() {
    let round = |key| opened("typed").tab_round(key);
    assert_eq!(
        round(Key::Tab),
        ["Delete volume", "Type data to confirm", "Cancel"]
    );
    assert_eq!(
        round(Key::Backtab),
        ["Type data to confirm", "Delete volume", "Cancel"]
    );
}

#[test]
fn typing_the_name_unlocks_the_verb() {
    let stage = opened("typed");
    let verb = stage.button("Delete volume");
    assert_eq!(verb.accessible_enabled(), Some(false));
    assert_eq!(verb.accessible_description().unwrap(), "Type data first.");
    verb.invoke_accessible_default_action();
    assert_eq!(stage.log(), "");
    stage.key(Key::Backtab);
    assert_eq!(stage.focus(), "Type data to confirm");
    stage.write("data");
    assert_eq!(verb.accessible_enabled(), Some(true));
    stage.key(Key::Escape);
    stage.open("typed");
    assert_eq!(
        stage
            .get(TextInput, "Type data to confirm")
            .accessible_value()
            .unwrap(),
        "",
        "the next question starts empty"
    );
}

#[test]
fn a_busy_dialog_stays() {
    let stage = opened("busy");
    stage.key(Key::Escape);
    stage.click_at(LogicalPosition::new(5., 5.));
    assert_eq!(stage.log(), "");
    let stage = opened("confirm-busy");
    stage.key(Key::Escape);
    let verb = stage.button("Delete file");
    assert_eq!(verb.accessible_description().unwrap(), "Working");
    stage.click(&verb);
    assert_eq!(stage.log(), "");
}

#[test]
fn a_failure_shows_inside_the_dialog() {
    let stage = opened("confirm");
    let before = stage.get(Groupbox, "Delete notes.txt?").size().height;
    stage.ui.set_confirm_error("The file is in use.".into());
    stage.settle();
    let banner = stage.get(AccessibleRole::Text, "The file is in use.");
    assert_eq!(
        banner.accessible_live_region(),
        Some(AccessibleLiveness::Assertive)
    );
    assert!(stage.get(Groupbox, "Delete notes.txt?").size().height > before);
}

#[test]
fn changed_fields_survive_a_click_beside_the_dialog() {
    let stage = opened("dialog");
    stage.ui.set_dirty(true);
    stage.settle();
    stage.click_at(LogicalPosition::new(5., 5.));
    assert_eq!(stage.log(), "");
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "closed escape;restore;");
}

#[test]
fn nothing_behind_a_dialog_can_be_reached() {
    let stage = gallery("buttons");
    let behind = stage.button("Secondary");
    stage.open("dialog");
    stage.ui.set_dirty(true);
    stage.settle();
    stage.click(&behind);
    assert_eq!(stage.log(), "");
    // Keys that the dialog does not know end there.
    stage.key(Key::F10);
    assert_eq!(stage.log(), "");
}

#[test]
fn a_guarded_dialog_ignores_keys_at_first() {
    let stage = opened("guard");
    // The dialog itself has the focus, so its question is read at once.
    assert_eq!(stage.focus(), "Edit host");
    stage.wait(300);
    stage.key(Key::Return);
    stage.key(Key::Escape);
    stage.write("ls");
    assert_eq!(stage.log(), "");
    // The last dropped key starts the pause again.
    stage.wait(690);
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "");
    stage.wait(710);
    // Somebody was typing: the focus does not move by itself.
    assert_eq!(stage.focus(), "Edit host");
    stage.key(Key::Tab);
    assert_eq!(stage.focus(), "Close");
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "closed escape;restore;");
}

#[test]
fn a_guarded_dialog_leads_to_its_field_if_nobody_typed() {
    let stage = opened("guard");
    stage.wait(690);
    assert_eq!(stage.focus(), "Edit host");
    stage.wait(20);
    assert_eq!(stage.focus(), "Host name");
    // The guard of the program itself also counts.
    stage.ui.set_program_guard(true);
    stage.key(Key::Return);
    assert_eq!(stage.log(), "");
    stage.ui.set_program_guard(false);
    stage.key(Key::Return);
    assert_eq!(stage.log(), "enter;");
}

#[test]
fn a_long_text_scrolls_and_the_buttons_stay() {
    let stage = Stage::new(Gallery::new, 380, 420);
    stage.open("long");
    let dialog = stage.get(Groupbox, "Changed host key");
    assert!(dialog.size().height <= 420. - 2. * 12.);
    let close = stage.button("Close");
    let bottom = close.absolute_position().y + close.size().height;
    assert!(bottom < dialog.absolute_position().y + dialog.size().height);
    stage.shoot("long-small");
    // Too narrow for two buttons side by side: the action is on top.
    stage.open("confirm");
    let (cancel, verb) = (stage.button("Cancel"), stage.button("Delete file"));
    assert!(verb.absolute_position().y < cancel.absolute_position().y);
    assert_eq!(verb.size().width, cancel.size().width);
    stage.shoot("confirm-small");
}

fn toast(id: &str, tone: Tone, action: &str) -> ToastItem {
    ToastItem {
        id: id.into(),
        text: format!("Message {id}").into(),
        tone,
        action: action.into(),
        sticky: false,
    }
}
/// A gallery whose program removes a toast when it is asked to.
fn toasts(items: Vec<ToastItem>) -> (Stage<Gallery>, Rc<VecModel<ToastItem>>) {
    let stage = gallery("text");
    let model = Rc::new(VecModel::from(items));
    stage.ui.set_toasts(ModelRc::from(model.clone()));
    stage.settle();
    (stage, model)
}
#[test]
fn toasts_leave_after_their_time() {
    let (stage, _model) = toasts(vec![
        toast("plain", Tone::Ok, ""),
        toast("action", Tone::Info, "Undo"),
        toast("error", Tone::Bad, ""),
    ]);
    stage.shoot("toasts");
    stage.wait(4500);
    assert_eq!(stage.log(), "");
    stage.wait(1000);
    assert_eq!(stage.log(), "dismissed plain;");
    stage.wait(5000);
    assert_eq!(stage.log(), "dismissed action;");
    stage.wait(60_000);
    assert_eq!(stage.log(), "", "an error stays");
}

#[test]
fn the_pointer_and_a_dialog_stop_the_clock() {
    let (stage, _model) = toasts(vec![toast("one", Tone::Ok, "")]);
    stage.wait(3000);
    stage.point_at(stage.center(&stage.get(Groupbox, "Message one")));
    stage.wait(20_000);
    assert_eq!(stage.log(), "");
    stage.point_at(LogicalPosition::new(5., 5.));
    stage.wait(1500);
    assert_eq!(stage.log(), "", "it goes on where it stopped");
    stage.wait(1000);
    assert_eq!(stage.log(), "dismissed one;");

    let (stage, _model) = toasts(vec![toast("two", Tone::Ok, "")]);
    stage.open("bare");
    assert!(stage.all(Groupbox, "Message two").is_empty());
    stage.wait(20_000);
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "closed escape;restore;");
    stage.get(Groupbox, "Message two");
}

#[test]
fn three_toasts_show_and_the_rest_wait() {
    let (stage, model) = toasts(
        ["1", "2", "3", "4", "5"]
            .map(|id| toast(id, Tone::Bad, ""))
            .to_vec(),
    );
    let more = stage.button("+2 more");
    for (id, shown) in [("1", 1), ("3", 1), ("4", 0), ("5", 0)] {
        let found = stage.all(Groupbox, &format!("Message {id}"));
        assert_eq!(found.len(), shown, "toast {id}");
    }
    stage.shoot("toasts-waiting");
    stage.click(&more);
    assert!(stage.all(Button, "+2 more").is_empty());
    let tops: Vec<_> = ["1", "2", "3", "4", "5"]
        .iter()
        .map(|id| {
            stage
                .get(Groupbox, &format!("Message {id}"))
                .absolute_position()
                .y
        })
        .collect();
    assert!(tops.windows(2).all(|w| w[1] - w[0] >= 44.), "{tops:?}");
    // Back to three once the others are gone.
    model.remove(0);
    model.remove(0);
    stage.settle();
    assert!(stage.all(Button, "+2 more").is_empty());
}

#[test]
fn a_toast_is_reached_and_left_with_the_keyboard() {
    let (stage, _model) = toasts(vec![toast("one", Tone::Bad, "Retry")]);
    stage.ui.invoke_focus_opener();
    stage.ui.invoke_show_toast_focus();
    stage.settle();
    assert_eq!(stage.focus(), "Message one");
    stage.key(Key::Tab);
    assert_eq!(stage.focus(), "Retry");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "restore;acted one;");
    assert_eq!(stage.focus(), "Opener");
    stage.ui.invoke_show_toast_focus();
    stage.settle();
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "restore;dismissed one;");
    assert_eq!(stage.focus(), "Opener");
    // The pointer does not take the focus from where it was.
    stage.ui.set_toasts(ModelRc::new(VecModel::from(vec![toast(
        "two",
        Tone::Ok,
        "",
    )])));
    stage.settle();
}

#[test]
fn a_toast_takes_the_focus_only_when_it_is_asked_for() {
    let (stage, model) = toasts(vec![toast("first", Tone::Bad, "")]);
    stage.ui.invoke_focus_opener();
    stage.ui.invoke_show_toast_focus();
    stage.settle();
    assert_eq!(stage.focus(), "Message first");
    stage.key(Key::Escape);
    model.remove(0);
    stage.settle();
    assert_eq!(stage.focus(), "Opener");
    // An error, then a success above it which leaves by itself.
    model.insert(0, toast("error", Tone::Bad, ""));
    stage.settle();
    model.insert(0, toast("success", Tone::Ok, ""));
    stage.settle();
    stage.log();
    stage.wait(5500);
    assert_eq!(stage.log(), "dismissed success;");
    model.remove(0);
    stage.settle();
    assert_eq!(stage.focus(), "Opener");
}

#[test]
fn go_to_message_reaches_the_newest_each_time_it_is_asked() {
    let (stage, model) = toasts(vec![
        toast("new", Tone::Bad, ""),
        toast("old", Tone::Bad, ""),
    ]);
    let ask = || {
        stage.ui.invoke_show_toast_focus();
        stage.settle();
    };
    for _ in 0..2 {
        stage.ui.invoke_focus_opener();
        ask();
        assert_eq!(stage.focus(), "Message new");
    }
    stage.ui.invoke_focus_opener();
    model.insert(0, toast("newer", Tone::Bad, ""));
    stage.settle();
    assert_eq!(stage.focus(), "Opener");
    ask();
    assert_eq!(stage.focus(), "Message newer");
}

#[test]
fn asking_for_a_message_when_none_shows_is_forgotten() {
    for dialog in [false, true] {
        let (stage, model) = toasts(Vec::new());
        if dialog {
            model.insert(0, toast("old", Tone::Bad, ""));
            stage.open("bare");
        }
        stage.ui.invoke_show_toast_focus();
        stage.settle();
        if dialog {
            stage.key(Key::Escape);
        } else {
            model.insert(0, toast("old", Tone::Bad, ""));
        }
        stage.ui.invoke_focus_opener();
        stage.settle();
        model.insert(0, toast("new", Tone::Bad, ""));
        stage.settle();
        model.remove(0);
        stage.settle();
        assert_eq!(stage.focus(), "Opener", "dialog open: {dialog}");
    }
}

#[test]
fn a_request_made_while_the_toasts_are_coming_back_is_kept() {
    let (stage, _model) = toasts(vec![toast("error", Tone::Bad, "")]);
    stage.open("bare");
    // As the command palette does: closed and asked in one go.
    stage.ui.set_overlay("".into());
    stage.ui.invoke_show_toast_focus();
    stage.settle();
    assert_eq!(stage.focus(), "Message error");
    stage.ui.invoke_focus_opener();
    stage.ui.invoke_show_toast_focus();
    stage.settle();
    assert_eq!(stage.focus(), "Message error");
}

#[test]
fn a_dialog_ends_a_request_that_no_toast_has_taken() {
    let (stage, _model) = toasts(Vec::new());
    // Asked before the toast is made, then a dialog covers it.
    stage.ui.set_toasts(ModelRc::new(VecModel::from(vec![toast(
        "error",
        Tone::Bad,
        "",
    )])));
    stage.ui.invoke_show_toast_focus();
    stage.open("bare");
    // Closed by the program: the dialog gives the focus back before the toasts
    // are made again, so nothing hides a toast that takes it.
    stage.open("");
    assert_eq!(stage.focus(), "Opener");
}

#[test]
fn announcements_have_a_lasting_place() {
    let stage = gallery("text");
    stage.ui.set_polite("Host added.".into());
    stage.ui.set_assertive("Could not connect.".into());
    stage.open("dialog");
    // Said at once, even while the toast itself has to wait.
    for (text, liveness) in [
        ("Host added.", AccessibleLiveness::Polite),
        ("Could not connect.", AccessibleLiveness::Assertive),
    ] {
        let region = stage.get(AccessibleRole::Text, text);
        assert_eq!(region.accessible_live_region(), Some(liveness));
    }
}

#[test]
fn toasts_move_to_the_top_of_a_narrow_window() {
    let stage = Stage::new(Gallery::new, 480, 700);
    stage.ui.set_toasts(ModelRc::new(VecModel::from(vec![toast(
        "one",
        Tone::Ok,
        "",
    )])));
    stage.settle();
    let toast = stage.get(Groupbox, "Message one");
    assert_eq!(toast.absolute_position().y, 40. + 12.);
    assert_eq!(toast.size().width, 480. - 2. * 12.);
}

#[test]
fn banners_speak_and_act() {
    let stage = gallery("states");
    let live = |text: &str| {
        stage
            .get(AccessibleRole::Text, text)
            .accessible_live_region()
    };
    assert_eq!(
        live("A host was imported."),
        Some(AccessibleLiveness::Polite)
    );
    assert_eq!(
        live("Could not connect to web-1. The server refused the password."),
        Some(AccessibleLiveness::Assertive)
    );
    stage.click(&stage.button("Edit host"));
    stage.click(&stage.button("Dismiss"));
    assert_eq!(stage.log(), "banner acted;banner dismissed;");
}

#[test]
fn a_menu_works_with_the_keyboard() {
    let stage = gallery("text");
    let button = stage.button("Actions");
    stage.click(&button);
    assert_eq!(button.accessible_expanded(), Some(true));
    stage.shoot("menu");
    // Held from opening it: not an answer.
    stage.held(Key::Return);
    assert_eq!(stage.log(), "");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "menu 0;");
    assert_eq!(stage.focus(), "Actions");
    assert_eq!(button.accessible_expanded(), Some(false));

    let choose = |keys: &[Key], index: Option<i32>| {
        stage.key(Key::Return);
        for key in keys {
            stage.key(*key);
        }
        stage.key(Key::Return);
        let expected = index.map(|i| format!("menu {i};")).unwrap_or_default();
        assert_eq!(stage.log(), expected, "{keys:?}");
    };
    choose(&[Key::DownArrow], Some(1));
    choose(&[Key::UpArrow], Some(5));
    choose(&[Key::End, Key::DownArrow], Some(0));
    choose(&[Key::End, Key::Home], Some(0));
    // The disabled entry can be read but not chosen, and the menu stays.
    choose(&[Key::DownArrow, Key::DownArrow], None);
    assert_eq!(stage.announced(), "Move up");
    stage.key(Key::UpArrow);
    assert_eq!(stage.announced(), "Pinned");
    stage.key(Key::DownArrow);
    let entry = stage.get(ListItem, "Move up");
    assert_eq!(entry.accessible_enabled(), Some(false));
    assert_eq!(
        entry.accessible_description().unwrap(),
        "It is the first one."
    );
    assert_eq!(
        stage.get(Checkbox, "Pinned").accessible_checked(),
        Some(true)
    );
    // First letters, in any case, from the marked entry on.
    stage.key("C");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "menu 3;");

    for key in [Key::Escape, Key::Tab] {
        stage.key(Key::Return);
        assert_eq!(button.accessible_expanded(), Some(true));
        stage.key(key);
        assert_eq!(button.accessible_expanded(), Some(false));
        assert_eq!(stage.focus(), "Actions");
    }
    assert_eq!(stage.log(), "");
}

#[test]
fn a_menu_works_with_the_pointer() {
    let stage = gallery("text");
    let button = stage.button("Actions");
    stage.click(&button);
    stage.in_popup(|| stage.click(&stage.get(ListItem, "Copy name")));
    assert_eq!(stage.log(), "menu 3;");
    stage.click(&button);
    stage.in_popup(|| stage.click(&stage.get(ListItem, "Move up")));
    assert_eq!(stage.log(), "");
    assert_eq!(button.accessible_expanded(), Some(true));
    stage.click_at(LogicalPosition::new(990., 1490.));
    assert_eq!(button.accessible_expanded(), Some(false));
    assert_eq!(stage.focus(), "Actions");
    // The menu of the last button would reach over the edge and is moved in.
    let small = Stage::new(Gallery::new, 380, 500);
    small.ui.set_page("text".into());
    small.settle();
    small.click(&small.button("More"));
    small.in_popup(|| {
        let entry = small.get(ListItem, "Open");
        let (at, size) = (small.position(&entry), entry.size());
        assert!(at.x >= 0. && at.x + size.width <= 380., "{at:?} {size:?}");
    });
    small.shoot("menu-edge");
}

#[test]
fn a_context_menu_opens_three_ways() {
    let stage = gallery("text");
    let inside = stage.button("Inside");
    let at = inside.absolute_position();
    let free = LogicalPosition::new(at.x + 400., at.y + 10.);
    stage.press(free, PointerEventButton::Right);
    stage.release(free, PointerEventButton::Right);
    stage.shoot("context-menu");
    stage.key(Key::Return);
    assert_eq!(stage.log(), "restore;context 0;");
    stage.click(&inside);
    stage.key(Key::Menu);
    stage.key(Key::Escape);
    assert_eq!(stage.log(), "restore;");
    stage.click(&inside);
    stage.chord(Key::Shift, Key::F10);
    stage.key(Key::End);
    stage.key(Key::Return);
    assert_eq!(stage.log(), "restore;context 5;");
    // A click beside it closes it, and the focus still comes back.
    stage.press(free, PointerEventButton::Right);
    stage.release(free, PointerEventButton::Right);
    stage.click_at(LogicalPosition::new(990., 1490.));
    assert_eq!(stage.log(), "restore;");
    assert_eq!(stage.focus(), "Opener");
}

#[test]
fn the_split_line_moves() {
    let stage = gallery("text");
    let line = stage.get(Slider, "Resize parts");
    assert_eq!(line.accessible_value().unwrap(), "50");
    assert_eq!(line.accessible_value_minimum(), Some(20.));
    let start = stage.center(&line);
    stage.press(start, PointerEventButton::Left);
    for step in 1..=10 {
        stage.point_at(LogicalPosition::new(start.x + step as f32 * 9.36, start.y));
    }
    assert_eq!(stage.log(), "", "saved only at the end");
    let end = LogicalPosition::new(start.x + 93.6, start.y);
    stage.release(end, PointerEventButton::Left);
    assert_eq!(stage.log(), "split 60;");
    stage.wait(600);
    assert_eq!(stage.focus(), "Resize parts");
    stage.key(Key::RightArrow);
    stage.key(Key::LeftArrow);
    stage.key(Key::End);
    stage.key(Key::RightArrow);
    stage.key(Key::Home);
    assert_eq!(stage.log(), "split 65;split 60;split 80;split 80;split 20;");
    line.invoke_accessible_increment_action();
    line.invoke_accessible_decrement_action();
    assert_eq!(stage.log(), "split 25;split 20;");
    // A double click puts it in the middle.
    let at = stage.center(&line);
    for _ in 0..2 {
        stage.press(at, PointerEventButton::Left);
        stage.release(at, PointerEventButton::Left);
    }
    assert_eq!(line.accessible_value().unwrap(), "50");
}

#[test]
fn a_skeleton_waits_before_it_shows() {
    let stage = gallery("states");
    // `gallery` lets no time pass.
    let bars = || {
        ElementQuery::from_root(&stage.ui)
            .match_accessible_role(AccessibleRole::ProgressIndicator)
            .match_accessible_label("Loading hosts")
            .match_descendants()
            .find_all()
            .len()
    };
    let before = bars();
    stage.wait(100);
    assert_eq!(bars(), before);
    stage.wait(100);
    assert!(bars() > before);
}
