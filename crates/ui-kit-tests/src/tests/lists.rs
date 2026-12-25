//! The virtual list.
use super::stage::Stage;
use crate::{ListKind, Lists, SampleRow, Theme};
use i_slint_backend_testing::AccessibleRole::{List, ListItem};
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use slint::{
    Global, LogicalPosition, ModelRc, SharedString, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};

const MOST_ROWS: usize = 20;

fn list(count: usize, kind: ListKind) -> Stage<Lists> {
    let stage = Stage::new(Lists::new, 480, 400);
    Theme::get(&stage.ui).set_reduced_motion(true);
    let rows: Vec<_> = (0..count)
        .map(|i| SampleRow {
            name: format!("host-{i:05}").into(),
            detail: "idle".into(),
            folder: kind == ListKind::Tree && i % 3 == 0,
            level: if kind == ListKind::Tree {
                (i % 3 != 0) as i32
            } else {
                0
            },
            open: i == 3,
            ..Default::default()
        })
        .collect();
    let names: Vec<_> = rows.iter().map(|row| row.name.to_string()).collect();
    stage.ui.set_kind(kind);
    stage.ui.set_rows(ModelRc::new(VecModel::from(rows)));
    stage.ui.on_find(move |text| {
        names
            .iter()
            .position(|name| name.starts_with(text.as_str()))
            .map_or(-1, |i| i as i32)
    });
    stage.settle();
    stage.ui.invoke_focus_list();
    stage.settle();
    stage
}
fn rows(stage: &Stage<Lists>) -> Vec<ElementHandle> {
    ElementQuery::from_root(&stage.ui)
        .match_accessible_role(ListItem)
        .find_all()
}
fn log(stage: &Stage<Lists>) -> String {
    let log = stage.ui.get_log().to_string();
    stage.ui.set_log(SharedString::new());
    log
}
/// The active row exists and lies inside the list.
fn active_in_view(stage: &Stage<Lists>) {
    let active = stage.ui.get_active() as usize;
    let list = stage.get(List, "Files");
    let row = rows(stage)
        .into_iter()
        .find(|row| row.accessible_item_index() == Some(active))
        .unwrap_or_else(|| panic!("row {active} was not created"));
    let (top, y) = (list.absolute_position().y, row.absolute_position().y);
    assert!(
        y >= top - 0.5 && y + row.size().height <= top + list.size().height + 0.5,
        "row {active} at {y}"
    );
}

#[test]
fn ten_thousand_rows_create_only_those_in_view() {
    let stage = list(10_000, ListKind::Grid);
    let list_element = stage.get(List, "Files");
    assert_eq!(list_element.accessible_item_count(), Some(10_000));
    let check = |stage: &Stage<Lists>| {
        let n = rows(stage).len();
        assert!((5..=MOST_ROWS).contains(&n), "{n} rows");
    };
    check(&stage);
    stage.shoot("list");
    stage.key(Key::End);
    assert_eq!(stage.ui.get_active(), 9999);
    active_in_view(&stage);
    check(&stage);
    stage.key(Key::PageUp);
    active_in_view(&stage);
    stage.key(Key::Home);
    assert_eq!(stage.ui.get_active(), 0);
    for _ in 0..30 {
        stage.key(Key::DownArrow);
        active_in_view(&stage);
        check(&stage);
    }
    assert_eq!(stage.ui.get_active(), 30);
    // The wheel moves the rows and not the active one.
    let position = stage.center(&list_element);
    for _ in 0..50 {
        stage.send(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -500.,
        });
        stage.settle();
        check(&stage);
    }
    assert_eq!(stage.ui.get_active(), 30);
    assert!(
        rows(&stage)
            .iter()
            .all(|row| row.accessible_item_index().unwrap() > 100)
    );
}

#[test]
fn keys_choose_open_and_extend() {
    let stage = list(200, ListKind::Listbox);
    for (key, active) in [
        (Key::UpArrow, 0),
        (Key::DownArrow, 1),
        (Key::End, 199),
        (Key::DownArrow, 199),
        (Key::Home, 0),
    ] {
        stage.key(key);
        assert_eq!(stage.ui.get_active(), active, "{key:?}");
    }
    stage.key(Key::Return);
    stage.key(Key::Space);
    stage.held(Key::Return);
    assert_eq!(log(&stage), "open 0;toggle 0;");
    stage.chord(Key::Shift, Key::DownArrow);
    stage.chord(Key::Shift, Key::DownArrow);
    assert_eq!(log(&stage), "extend 0-1;extend 0-2;");
    stage.chord(Key::Control, "a");
    assert_eq!(log(&stage), "all;");
    stage.key(Key::Menu);
    stage.chord(Key::Shift, Key::F10);
    assert_eq!(log(&stage), "context 2;context 2;");
    // Typing goes to a name; a pause starts a new one.
    stage.write("host-0015");
    assert_eq!(stage.ui.get_active(), 150);
    active_in_view(&stage);
    stage.wait(800);
    stage.write("zz");
    assert_eq!(stage.ui.get_active(), 150);
    assert_eq!(log(&stage), "");
    // It is one stop for Tab.
    stage.key(Key::Tab);
    assert_eq!(stage.focus(), "After");
    stage.key(Key::Backtab);
    assert!(stage.ui.get_list_focused());
    stage.key(Key::Backtab);
    assert_eq!(stage.focus(), "Before");
}

#[test]
fn the_pointer_chooses_and_opens() {
    let stage = list(200, ListKind::Grid);
    let row = |i: usize| stage.get(ListItem, &format!("host-{i:05}"));
    // Beside the button of the row.
    let at = |i: usize| {
        let at = row(i).absolute_position();
        LogicalPosition::new(at.x + 40., at.y + 18.)
    };
    stage.click_at(at(2));
    assert_eq!(log(&stage), "choose 2;");
    assert_eq!(stage.ui.get_active(), 2);
    assert!(stage.ui.get_list_focused());
    stage.send(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    stage.click_at(at(5));
    stage.send(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    assert_eq!(log(&stage), "extend 2-5;");
    stage.send(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    stage.click_at(at(1));
    stage.send(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    assert_eq!(log(&stage), "toggle 1;");
    stage.press(at(3), PointerEventButton::Right);
    stage.release(at(3), PointerEventButton::Right);
    assert_eq!(log(&stage), "context 3;");
    stage.wait(600);
    for _ in 0..2 {
        stage.press(at(4), PointerEventButton::Left);
        stage.release(at(4), PointerEventButton::Left);
    }
    assert!(log(&stage).ends_with("open 4;"));
    // The button in the row is not the row.
    stage.wait(600);
    stage.click(&stage.button("Stop host-00004"));
    assert_eq!(log(&stage), "stop 4;");
}

#[test]
fn right_enters_the_controls_of_a_row_and_left_returns() {
    let stage = list(200, ListKind::Grid);
    stage.key(Key::DownArrow);
    for back in [Key::LeftArrow, Key::Escape] {
        stage.key(Key::RightArrow);
        assert_eq!(stage.focus(), "Stop host-00001");
        stage.key(Key::Return);
        assert_eq!(log(&stage), "stop 1;");
        stage.key(back);
        assert!(stage.ui.get_list_focused());
        assert_eq!(stage.ui.get_active(), 1);
    }
    let plain = list(20, ListKind::Listbox);
    plain.key(Key::RightArrow);
    assert!(plain.ui.get_list_focused());
}

/// Turn the wheel until the active row is far out of view.
fn scroll_away(stage: &Stage<Lists>) {
    let position = stage.center(&stage.get(List, "Files"));
    for _ in 0..10 {
        stage.send(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -500.,
        });
        stage.settle();
    }
    let active = stage.ui.get_active() as usize;
    let gone = |row: &ElementHandle| row.accessible_item_index() != Some(active);
    assert!(rows(stage).iter().all(gone));
}

#[test]
fn keys_reach_an_active_row_that_is_out_of_view() {
    let stage = list(500, ListKind::Grid);
    stage.key(Key::DownArrow);
    assert_eq!(stage.announced(), "host-00001");
    scroll_away(&stage);
    stage.key(Key::RightArrow);
    assert_eq!(stage.focus(), "Stop host-00001");
    let tree = list(500, ListKind::Tree);
    for _ in 0..3 {
        tree.key(Key::DownArrow);
    }
    scroll_away(&tree);
    tree.key(Key::LeftArrow);
    assert_eq!(log(&tree), "collapse 3;");
}

#[test]
fn the_arrow_of_a_tree_row_is_large_enough_to_hit() {
    let stage = list(30, ListKind::Tree);
    let at = stage.get(ListItem, "host-00000").absolute_position();
    // The middle of the icon: 12 before it, 14 wide, in a row of 36.
    let (x, y) = (at.x + 12. + 7., at.y + 18.);
    for (dx, dy) in [(-13.5, 0.), (13.5, 0.), (0., -13.5), (0., 13.5)] {
        stage.click_at(LogicalPosition::new(x + dx, y + dy));
        assert_eq!(log(&stage), "expand 0;", "{dx} {dy}");
    }
    stage.click_at(LogicalPosition::new(x + 15., y));
    assert_eq!(log(&stage), "choose 0;");
}

#[test]
fn a_tree_opens_and_closes() {
    let stage = list(30, ListKind::Tree);
    let row = |i: usize| stage.get(ListItem, &format!("host-{i:05}"));
    assert_eq!(row(0).accessible_expandable(), Some(true));
    assert_eq!(row(0).accessible_expanded(), Some(false));
    assert_eq!(row(3).accessible_expanded(), Some(true));
    assert_eq!(row(1).accessible_expandable(), Some(false));
    stage.key(Key::RightArrow);
    assert_eq!(log(&stage), "expand 0;");
    stage.key(Key::LeftArrow);
    assert_eq!(log(&stage), "", "it is closed already");
    for _ in 0..3 {
        stage.key(Key::DownArrow);
    }
    stage.key(Key::LeftArrow);
    assert_eq!(log(&stage), "collapse 3;");
    stage.key(Key::RightArrow);
    assert_eq!(stage.focus(), "Stop host-00003", "an open row leads on");
}

#[test]
fn a_plain_list_only_scrolls() {
    let stage = list(200, ListKind::List);
    let first = |stage: &Stage<Lists>| rows(stage)[0].accessible_item_index().unwrap();
    stage.key(Key::DownArrow);
    stage.key(Key::PageDown);
    stage.key(Key::PageDown);
    assert!(first(&stage) > 5);
    stage.key(Key::Return);
    stage.key(Key::Space);
    assert_eq!((stage.ui.get_active(), log(&stage).as_str()), (0, ""));
    stage.key(Key::End);
    assert!(rows(&stage).last().unwrap().accessible_item_index() >= Some(199));
    stage.key(Key::Home);
    assert_eq!(first(&stage), 0);
    assert_eq!(rows(&stage)[0].accessible_item_selectable(), Some(false));
}

#[test]
fn a_shorter_list_keeps_a_valid_active_row() {
    let stage = list(200, ListKind::Listbox);
    stage.key(Key::End);
    stage
        .ui
        .set_rows(ModelRc::new(VecModel::from(vec![SampleRow::default(); 3])));
    stage.settle();
    assert_eq!(stage.ui.get_active(), 2);
    stage.ui.set_rows(ModelRc::default());
    stage.settle();
    assert_eq!(stage.ui.get_active(), 0);
    stage.key(Key::Return);
    stage.key(Key::Space);
    stage.key(Key::DownArrow);
    assert_eq!(log(&stage), "", "nothing to act on");
}
