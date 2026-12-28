//! The dialog of Sync takes the focus as it opens, and again when a step
//! removes the control that had it, so keys reach the dialog and not the
//! button that opened it behind the scrim.

use slint::platform::{
    Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use std::{cell::RefCell, rc::Rc};

slint::slint! {
    #[edition = "1.19"]
    #[library_path(look) = "ui/looks/flectar"]
    import { Button } from "../ui/components/button.slint";
    import { SyncDialog, SyncUi } from "../ui/device-sync.slint";
    export { SyncUi } from "../ui/device-sync.slint";

    export component SyncFocusHarness inherits Window {
        preferred-width: 600px;
        preferred-height: 700px;
        in-out property <int> opener-presses;
        out property <bool> opener-ring: opener.focus-visible;

        // The button that opens the dialog, as Restore from Google Drive
        // does on the welcome screen. The dialog covers it.
        opener := Button {
            x: 20px;
            y: 20px;
            width: 160px;
            text: "Restore from Google Drive";
            clicked => {
                root.opener-presses += 1;
                SyncUi.dialog = "connect";
            }
        }

        if SyncUi.dialog != "" : SyncDialog {
            width: parent.width;
            height: parent.height;
        }
    }
}

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn harness() -> (SyncFocusHarness, Rc<MinimalSoftwareWindow>) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let ui = SyncFocusHarness::new().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(600, 700));
    ui.show().unwrap();
    (ui, window)
}

/// Runs the change handlers and draws a frame, as the event loop does.
fn settle(window: &MinimalSoftwareWindow) {
    let mut pixels = vec![slint::Rgb8Pixel::default(); 600 * 700];
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, 600);
    });
}

fn key(ui: &SyncFocusHarness, key: Key) {
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn type_text(ui: &SyncFocusHarness, text: &str) {
    for c in text.chars() {
        let text: slint::SharedString = c.to_string().into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn tap_opener(ui: &SyncFocusHarness) {
    let position = slint::LogicalPosition::new(60.0, 36.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

/// Counts how often the dialog closes, and closes it.
fn closes(ui: &SyncFocusHarness) -> Rc<RefCell<usize>> {
    let closes = Rc::new(RefCell::new(0));
    let count = closes.clone();
    let weak = ui.as_weak();
    ui.global::<SyncUi>().on_dismiss(move || {
        *count.borrow_mut() += 1;
        weak.unwrap().global::<SyncUi>().set_dialog("".into());
    });
    closes
}

#[test]
fn keys_reach_the_dialog_as_it_opens() {
    let (ui, window) = harness();
    let closes = closes(&ui);
    tap_opener(&ui);
    settle(&window);
    assert_eq!(ui.get_opener_presses(), 1);

    key(&ui, Key::Return);
    key(&ui, Key::Space);
    assert_eq!(
        ui.get_opener_presses(),
        1,
        "keys pressed the button behind the dialog"
    );
    assert!(
        !ui.get_opener_ring(),
        "the button behind the dialog showed a focus ring"
    );

    key(&ui, Key::Escape);
    assert_eq!(*closes.borrow(), 1, "Escape closes the dialog as it opens");
    assert!(ui.global::<SyncUi>().get_dialog().is_empty());
}

#[test]
fn tab_stays_in_the_dialog() {
    let (ui, window) = harness();
    let closes = closes(&ui);
    tap_opener(&ui);
    settle(&window);

    for (tab, name) in [(Key::Tab, "Tab"), (Key::Backtab, "Shift+Tab")] {
        for _ in 0..8 {
            key(&ui, tab);
            assert!(!ui.get_opener_ring(), "{name} left the dialog");
        }
    }
    key(&ui, Key::Escape);
    assert_eq!(*closes.borrow(), 1, "Escape closes after cycling with Tab");
}

// Signed in, the dialog asks for a password: typing goes to its field.
#[test]
fn the_password_field_has_the_focus_and_a_short_password_goes_nowhere() {
    let (ui, window) = harness();
    let closes = closes(&ui);
    let sync = ui.global::<SyncUi>();
    let passwords = Rc::new(RefCell::new(Vec::new()));
    let sent = passwords.clone();
    sync.on_turn_on(move |password| sent.borrow_mut().push(password.to_string()));
    tap_opener(&ui);
    settle(&window);
    sync.set_dialog("enter".into());
    settle(&window);

    // Nothing typed, nothing sent.
    key(&ui, Key::Return);
    assert!(passwords.borrow().is_empty());
    type_text(&ui, "a long password");
    key(&ui, Key::Return);
    assert_eq!(*passwords.borrow(), ["a long password"]);

    // A new one is typed twice, and starts out empty.
    sync.set_dialog("create".into());
    settle(&window);
    settle(&window);
    key(&ui, Key::Escape);
    assert_eq!(*closes.borrow(), 1, "Escape closes the next step too");
    sync.set_dialog("create".into());
    settle(&window);
    type_text(&ui, "another password");
    key(&ui, Key::Return);
    assert_eq!(passwords.borrow().len(), 1, "typed only once");
}

// The last step has no field: Escape still closes the dialog.
#[test]
fn a_step_without_a_field_returns_the_focus_to_the_dialog() {
    let (ui, window) = harness();
    let closes = closes(&ui);
    let sync = ui.global::<SyncUi>();
    sync.set_dialog("enter".into());
    settle(&window);
    type_text(&ui, "a long password");
    sync.set_dialog("done".into());
    settle(&window);
    key(&ui, Key::Escape);
    assert_eq!(
        *closes.borrow(),
        1,
        "Escape closes the dialog once the field is gone"
    );
}
