//! Messages for the user, shown as toasts over the window. Nothing moves or changes size for
//! them. A success goes by itself; a failure stays until it is dismissed. `root.status`
//! keeps the last one, and a message that a form shows itself raises no toast.
use super::{EditorUi, MainWindow, ToastItem, Tone};
use slint::{ComponentHandle, Model, SharedString, VecModel};
use std::{cell::Cell, rc::Rc};

/// More than this and the oldest success makes room.
const MOST: usize = 20;

pub(super) trait Notice {
    /// Something happened that the user cannot see where they look.
    fn say(&self, text: SharedString);
    /// What the user has to know or do next. Nothing succeeded or failed.
    fn note(&self, text: SharedString);
    /// Something failed. It stays until the user dismisses it.
    fn failed(&self, text: SharedString);
    /// For an open host editor it is a line in the form, else a toast.
    fn say_in_editor(&self, text: SharedString);
    fn failed_in_editor(&self, text: SharedString);
}

impl Notice for MainWindow {
    fn say(&self, text: SharedString) {
        post(self, &text, Tone::Ok);
        self.set_status(text);
    }
    fn note(&self, text: SharedString) {
        post(self, &text, Tone::Info);
        self.set_status(text);
    }
    fn failed(&self, text: SharedString) {
        post(self, &text, Tone::Bad);
        self.set_status(text);
    }
    fn say_in_editor(&self, text: SharedString) {
        if self.get_editor_open() {
            self.global::<EditorUi>().set_error(text.clone());
            self.set_status(text);
        } else {
            self.say(text);
        }
    }
    fn failed_in_editor(&self, text: SharedString) {
        if self.get_editor_open() {
            self.global::<EditorUi>().set_error(text.clone());
            self.set_status(text);
        } else {
            self.failed(text);
        }
    }
}

pub(super) fn install(ui: &MainWindow) {
    ui.set_toasts(Rc::new(VecModel::<ToastItem>::default()).into());
    let window = ui.as_weak();
    ui.on_toast_dismissed(move |id| {
        if let Some(ui) = window.upgrade() {
            dismiss(&ui, &id);
        }
    });
}

fn post(ui: &MainWindow, text: &SharedString, tone: Tone) {
    thread_local! {
        static NEXT: Cell<u64> = const { Cell::new(0) };
    }
    if text.is_empty() {
        return;
    }
    let toasts = ui.get_toasts();
    let Some(toasts) = toasts.as_any().downcast_ref::<VecModel<ToastItem>>() else {
        return;
    };
    let bad = tone == Tone::Bad;
    // The same words are not shown twice; they only move to the front.
    if let Some(index) = toasts.iter().position(|t| t.text == *text) {
        toasts.remove(index);
    }
    if toasts.row_count() >= MOST {
        let oldest = (0..toasts.row_count())
            .rev()
            .find(|&i| toasts.row_data(i).is_some_and(|t| t.tone != Tone::Bad));
        toasts.remove(oldest.unwrap_or(toasts.row_count() - 1));
    }
    NEXT.set(NEXT.get() + 1);
    // The newest is on top: only three show at once.
    toasts.insert(
        0,
        ToastItem {
            id: NEXT.get().to_string().into(),
            text: text.clone(),
            tone,
            ..Default::default()
        },
    );
    if bad {
        ui.set_toast_assertive(text.clone());
    } else {
        ui.set_toast_polite(text.clone());
    }
}

fn dismiss(ui: &MainWindow, id: &str) {
    let toasts = ui.get_toasts();
    if let Some(toasts) = toasts.as_any().downcast_ref::<VecModel<ToastItem>>()
        && let Some(index) = toasts.iter().position(|t| t.id == id)
    {
        toasts.remove(index);
    }
}
