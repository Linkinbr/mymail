//! The composer's From row picks the account and its address from one menu,
//! and the signature from a menu at the row's end.
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::Cell, ops::ControlFlow, rc::Rc, time::Duration};

slint::slint! {
    #[edition = "1.19"]
    #[library_path(look) = "ui/looks/flectar"]
    export { FromRowHarness } from "composer_from_row.slint";
    export { MotionSettings } from "../ui/design-system.slint";
}

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

struct Harness {
    ui: FromRowHarness,
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Harness {
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless {
            window: window.clone(),
            clock: clock.clone(),
        }))
        .unwrap();
        let ui = FromRowHarness::new().unwrap();
        ui.global::<MotionSettings>().set_enabled(false);
        ui.window().set_size(slint::PhysicalSize::new(720, 360));
        ui.show().unwrap();
        let harness = Self { ui, window, clock };
        harness.settle();
        harness
    }

    fn settle(&self) {
        self.clock.set(self.clock.get() + Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        self.ui.window().request_redraw();
        self.window.draw_if_needed(|_| {});
    }

    /// Activates the shown element labelled `label`, as a click or a screen
    /// reader does.
    fn press(&self, label: &str) {
        find(self.ui.window(), label)
            .unwrap_or_else(|| panic!("no shown {label:?}"))
            .accessible_action(&AccessibilityAction::Default);
        self.settle();
    }
}

/// The shown element labelled `label` in the window, or in its open popup.
fn find(window: &slint::Window, label: &str) -> Option<ItemRc> {
    let inner = WindowInner::from_pub(window);
    let mut roots = vec![ItemRc::new_root(inner.component())];
    roots.extend(
        inner
            .active_popups()
            .iter()
            .map(|popup| ItemRc::new_root(popup.component.clone())),
    );
    roots.into_iter().find_map(|root| {
        root.visit_descendants(|item| {
            if item.is_visible()
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some(label)
            {
                ControlFlow::Break(item.clone())
            } else {
                ControlFlow::Continue(())
            }
        })
    })
}

/// Whether the open popup shows an element labelled `label`.
fn popup_shows(window: &slint::Window, label: &str) -> bool {
    WindowInner::from_pub(window)
        .active_popups()
        .iter()
        .any(|popup| {
            ItemRc::new_root(popup.component.clone())
                .visit_descendants(|item| {
                    if item.is_visible()
                        && item
                            .accessible_string_property(AccessibleStringProperty::Label)
                            .as_deref()
                            == Some(label)
                    {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                })
                .is_some()
        })
}

fn popup_open(window: &slint::Window) -> bool {
    !WindowInner::from_pub(window).active_popups().is_empty()
}

#[test]
fn the_from_menu_picks_an_account_or_one_of_its_addresses() {
    let harness = Harness::new();
    harness.press("From");
    assert!(popup_open(harness.ui.window()));
    harness.press("Alex Rivera <billing@flectar.com>");
    assert_eq!(harness.ui.get_chosen_sender(), 1);
    assert_eq!(harness.ui.get_account_id(), 1, "the account stayed");
    assert!(!popup_open(harness.ui.window()));

    harness.press("From");
    harness.press("Flectar Support, support@flectar.com");
    assert_eq!(harness.ui.get_account_id(), 2);
}

#[test]
fn many_addresses_are_searched_for_instead_of_listed() {
    let harness = Harness::new();
    harness.ui.set_senders(eleven());
    harness.settle();
    harness.press("From");
    assert!(
        !popup_shows(harness.ui.window(), "Alex <alex2@flectar.com>"),
        "eleven addresses were listed"
    );
    harness.press("Choose another address…");
    assert!(harness.ui.get_asked_for_more());
}

#[test]
fn the_signature_menu_picks_a_signature_or_none() {
    let harness = Harness::new();
    harness.press("Signature");
    harness.press("Short");
    assert_eq!(harness.ui.get_chosen_signature(), 2);
    harness.press("Signature");
    harness.press("No signature");
    assert_eq!(harness.ui.get_chosen_signature(), 0);
}

#[test]
fn an_account_with_one_address_lists_only_the_accounts() {
    let harness = Harness::new();
    harness
        .ui
        .set_senders(ModelRc::new(VecModel::from(vec![SharedString::from(
            "Alex Rivera <alex@flectar.com>",
        )])));
    harness.settle();
    harness.press("From");
    assert!(popup_shows(
        harness.ui.window(),
        "Alex Rivera, alex@flectar.com"
    ));
    assert!(!popup_shows(
        harness.ui.window(),
        "Alex Rivera <alex@flectar.com>"
    ));
}

/// Eleven addresses are too many for a list.
fn eleven() -> ModelRc<SharedString> {
    let addresses = (1..=11).map(|n| format!("Alex <alex{n}@flectar.com>").into());
    ModelRc::new(addresses.collect::<VecModel<_>>())
}
