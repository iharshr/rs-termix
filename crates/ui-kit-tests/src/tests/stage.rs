//! One window, the pointer, the keyboard and the clock.
use crate::{Gallery, Theme};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, ElementRoot};
use i_slint_core::{
    accessibility::{
        AccessibleStringProperty, accessible_descendents, accessible_focus_delegate_position,
        nearest_accessible_item,
    },
    item_tree::ParentItemTraversalMode,
    window::{PopupWindowLocation, WindowInner},
};
use slint::{
    ComponentHandle, Global, LogicalPosition, PhysicalSize, Rgb8Pixel, SharedString,
    platform::{
        Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{cell::Cell, cell::RefCell, rc::Rc, time::Duration};

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(0) };
    static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct Headless;
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        LAST.set(Some(window.clone()));
        Ok(window)
    }
    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(NOW.get())
    }
}

pub struct Stage<T: ComponentHandle> {
    pub ui: T,
    window: Rc<MinimalSoftwareWindow>,
    pub width: u32,
    pub height: u32,
    /// Where the popup lies whose elements are used now.
    popup: Cell<LogicalPosition>,
}

/// A picture in physical pixels.
#[derive(PartialEq, Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Rgb8Pixel>,
}

impl<T: ComponentHandle + 'static> Stage<T> {
    pub fn new(create: fn() -> Result<T, slint::PlatformError>, width: u32, height: u32) -> Self {
        // Each test thread has its own platform; a second test may reuse the thread.
        let _ = slint::platform::set_platform(Box::new(Headless));
        let ui = create().expect("create the window");
        ui.show().expect("show the window");
        let window = LAST.take().expect("the window has an adapter");
        window.set_size(PhysicalSize::new(width, height));
        window
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        let stage = Self {
            ui,
            window,
            width,
            height,
            popup: Cell::default(),
        };
        stage.settle();
        stage
    }
    pub fn scale(&self, factor: f32) {
        self.send(WindowEvent::ScaleFactorChanged {
            scale_factor: factor,
        });
        self.window.set_size(PhysicalSize::new(
            (self.width as f32 * factor) as u32,
            (self.height as f32 * factor) as u32,
        ));
        self.settle();
    }
    /// Let time pass in small steps, as an event loop would.
    pub fn wait(&self, ms: u64) {
        for step in (0..ms).step_by(10) {
            NOW.set(NOW.get() + 10.min(ms - step));
            slint::platform::update_timers_and_animations();
        }
        self.settle();
    }
    /// Run the change handlers and create the rows and overlays that are due.
    pub fn settle(&self) {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            // Painting does the same, but slowly in a debug build.
            WindowInner::from_pub(self.window.window()).ensure_tree_instantiated();
        }
    }
    pub fn send(&self, event: WindowEvent) {
        self.window.window().dispatch_event(event);
    }
    pub fn picture(&self) -> Picture {
        let PhysicalSize { width, height, .. } = self.window.window().size();
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            renderer.render(&mut pixels, width as usize);
        });
        Picture {
            width,
            height,
            pixels,
        }
    }
    /// Paint only what has changed since the last picture, as a real window does.
    pub fn repaint(&self, picture: &mut Picture) {
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            renderer.render(&mut picture.pixels, picture.width as usize);
        });
    }
    pub fn shoot(&self, name: &str) -> Picture {
        let picture = self.picture();
        if let Ok(dir) = std::env::var("RS_TERMIX_TEST_SHOTS") {
            let mut out = format!("P6 {} {} 255\n", picture.width, picture.height).into_bytes();
            out.extend(picture.pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
            std::fs::write(format!("{dir}/kit-{name}.ppm"), out).expect("write the image");
        }
        picture
    }
    /// The part of the picture around one element, with room for its focus ring.
    pub fn picture_of(&self, element: &ElementHandle) -> Vec<Rgb8Pixel> {
        self.around(element, 6.)
    }
    pub fn shows(&self, element: &ElementHandle, margin: f32, color: slint::Color) -> bool {
        let wanted = (color.red(), color.green(), color.blue());
        let pixels = self.around(element, margin);
        pixels.iter().any(|p| (p.r, p.g, p.b) == wanted)
    }
    fn around(&self, element: &ElementHandle, margin: f32) -> Vec<Rgb8Pixel> {
        let picture = self.picture();
        let factor = self.window.window().scale_factor();
        let (at, size) = (self.position(element), element.size());
        let edge = |v: f32, max: u32| ((v * factor).max(0.) as u32).min(max);
        let (x0, x1) = (
            edge(at.x - margin, picture.width),
            edge(at.x + size.width + margin, picture.width),
        );
        let (y0, y1) = (
            edge(at.y - margin, picture.height),
            edge(at.y + size.height + margin, picture.height),
        );
        assert!(
            x1 > x0 && y1 > y0,
            "{:?} is outside of the window",
            element.accessible_label()
        );
        (y0..y1)
            .flat_map(|y| {
                let row = (y * picture.width) as usize;
                picture.pixels[row + x0 as usize..row + x1 as usize].to_vec()
            })
            .collect()
    }

    pub fn key(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
        self.settle();
    }
    pub fn held(&self, key: impl Into<SharedString>) {
        self.send(WindowEvent::KeyPressRepeated { text: key.into() });
        self.settle();
    }
    pub fn chord(&self, modifier: Key, key: impl Into<SharedString>) {
        self.send(WindowEvent::KeyPressed {
            text: modifier.into(),
        });
        self.key(key);
        self.send(WindowEvent::KeyReleased {
            text: modifier.into(),
        });
        self.settle();
    }
    pub fn write(&self, text: &str) {
        for c in text.chars() {
            self.key(c);
        }
    }
    /// Positions inside an open popup are relative to it. Within `f` they are
    /// taken from the one that opened last.
    pub fn in_popup<R>(&self, f: impl FnOnce() -> R) -> R {
        {
            let window = WindowInner::from_pub(self.window.window());
            let popups = window.active_popups();
            let popup = popups.last().expect("an open popup");
            let PopupWindowLocation::ChildWindow(at) = &popup.location else {
                panic!("the popup has a window of its own");
            };
            self.popup.set(LogicalPosition::new(at.x, at.y));
        }
        let result = f();
        self.popup.take();
        result
    }
    pub fn position(&self, element: &ElementHandle) -> LogicalPosition {
        let (at, popup) = (element.absolute_position(), self.popup.get());
        LogicalPosition::new(at.x + popup.x, at.y + popup.y)
    }
    pub fn center(&self, element: &ElementHandle) -> LogicalPosition {
        let (at, size) = (self.position(element), element.size());
        LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
    }
    pub fn point_at(&self, position: LogicalPosition) {
        self.send(WindowEvent::PointerMoved { position });
        self.settle();
    }
    pub fn press(&self, position: LogicalPosition, button: PointerEventButton) {
        self.point_at(position);
        self.send(WindowEvent::PointerPressed { position, button });
        self.settle();
    }
    pub fn release(&self, position: LogicalPosition, button: PointerEventButton) {
        self.send(WindowEvent::PointerReleased { position, button });
        self.settle();
    }
    pub fn click_at(&self, position: LogicalPosition) {
        self.press(position, PointerEventButton::Left);
        self.release(position, PointerEventButton::Left);
        // Not the first half of a double click.
        self.wait(600);
    }
    pub fn click(&self, element: &ElementHandle) {
        self.click_at(self.center(element));
    }

    /// Name of the element that has the focus, or of the nearest one around it.
    pub fn focus(&self) -> String {
        let window = WindowInner::from_pub(self.window.window());
        let mut item = window.focus_item.borrow().upgrade();
        while let Some(at) = item {
            let label = at.accessible_string_property(AccessibleStringProperty::Label);
            if let Some(label) = label.filter(|label| !label.is_empty()) {
                return label.into();
            }
            item = at.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        String::new()
    }
    /// Whether the focus is on the element with this name or on something in it.
    pub fn focus_inside(&self, name: &str) -> bool {
        let window = WindowInner::from_pub(self.window.window());
        let mut item = window.focus_item.borrow().upgrade();
        while let Some(at) = item {
            let label = at.accessible_string_property(AccessibleStringProperty::Label);
            if label.is_some_and(|label| label == name) {
                return true;
            }
            item = at.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        false
    }
    /// What a screen reader is told has the focus: the current child of a list
    /// or group, found as the accessibility adapter of the window does it.
    pub fn announced(&self) -> String {
        let window = WindowInner::from_pub(self.window.window());
        let item = window.focus_item.borrow().upgrade();
        let parent = nearest_accessible_item(item.expect("something has the focus"));
        let child = accessible_focus_delegate_position(&parent)
            .and_then(|at| accessible_descendents(&parent).nth(at));
        child
            .unwrap_or(parent)
            .accessible_string_property(AccessibleStringProperty::Label)
            .unwrap_or_default()
            .into()
    }
    /// The names that Tab passes, until it comes to one a second time.
    pub fn tab_round(&self, key: Key) -> Vec<String> {
        let mut seen: Vec<String> = vec![];
        for _ in 0..200 {
            self.key(key);
            let name = self.focus();
            if seen.contains(&name) {
                return seen;
            }
            seen.push(name);
        }
        panic!("Tab never comes back: {seen:?}");
    }
}

impl<T: ComponentHandle + ElementRoot + 'static> Stage<T> {
    pub fn all(&self, role: AccessibleRole, label: &str) -> Vec<ElementHandle> {
        // In front of everything: `ElementQuery` also visits open popups.
        ElementQuery::from_root(&self.ui)
            .match_accessible_role(role)
            .match_accessible_label(label)
            .find_all()
    }
    pub fn get(&self, role: AccessibleRole, label: &str) -> ElementHandle {
        let mut found = self.all(role, label);
        assert_eq!(found.len(), 1, "elements {role:?} named {label:?}");
        found.remove(0)
    }
    pub fn button(&self, label: &str) -> ElementHandle {
        self.get(AccessibleRole::Button, label)
    }
}

/// The gallery with one of its pages, large enough that nothing scrolls.
pub fn gallery(page: &str) -> Stage<Gallery> {
    let stage = Stage::new(Gallery::new, 1000, 1500);
    stage.ui.set_page(page.into());
    // Transitions off, so a picture is final at once. Motion has its own tests.
    Theme::get(&stage.ui).set_reduced_motion(true);
    stage.settle();
    stage
}
impl Stage<Gallery> {
    /// What happened since the last call.
    pub fn log(&self) -> String {
        let log = self.ui.get_log().to_string();
        self.ui.set_log(SharedString::new());
        log
    }
    pub fn open(&self, overlay: &str) {
        self.ui.set_overlay(overlay.into());
        self.settle();
    }
}
