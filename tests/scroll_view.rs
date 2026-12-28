//! A list with its scroll bar over it (`ListScrollbar`), as where the bar
//! reaches under a page's own bars, driven by mouse and finger without a
//! display server.
use i_slint_core::input::TouchPhase;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use slint::platform::{
    Platform, PointerEventButton, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, LogicalPosition};
use std::{cell::Cell, rc::Rc, time::Duration};

// A row counts the swipes across it, and what is around both holds presses
// back, as what pulls such a list down does.
slint::slint! {
    #[edition = "1.19"]
    #[library_path(look) = "ui/looks/flectar"]
    import { ListScrollbar } from "../ui/components/hide-on-scroll.slint";
    import { MotionSettings } from "../ui/design-system.slint";
    import { ListView } from "../ui/scroll-view.slint";

    export component Overlaid inherits Window {
        in-out property <length> place;
        out property <int> swipes;
        width: 300px;
        height: 400px;
        init => { MotionSettings.enabled = false; }

        SwipeGestureHandler {
            handle-swipe-right: true;

            ListView {
                vertical-scrollbar-policy: always-off;
                content-y <=> root.place;

                for index in 50 : Rectangle {
                    height: 40px;

                    SwipeGestureHandler {
                        handle-swipe-left: true;
                        swiped => { root.swipes += 1; }
                    }
                }
            }
            ListScrollbar {
                x: root.width - self.width;
                height: root.height;
                list-content-height: 2000px;
                list-visible-height: root.height;
                content-y <=> root.place;
            }
        }
    }
}

/// Where the bar is, 6 px inside the window's right edge.
const BAR: f32 = 294.0;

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

/// A headless window with a clock the test moves, a mouse and a finger.
struct Screen {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Screen {
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless {
            window: window.clone(),
            clock: clock.clone(),
        }))
        .unwrap();
        Self { window, clock }
    }

    fn show(&self, ui: &impl ComponentHandle) {
        ui.window().set_size(slint::PhysicalSize::new(300, 400));
        ui.show().unwrap();
        self.advance(0);
        self.advance(0);
    }

    fn advance(&self, ms: u64) {
        self.clock.set(self.clock.get() + Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
        let size = self.window.size();
        let mut pixels = vec![slint::Rgb8Pixel::default(); (size.width * size.height) as usize];
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
    }

    fn send(&self, event: WindowEvent) {
        self.window.dispatch_event(event);
        self.advance(0);
    }

    fn mouse(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    }

    fn press(&self, x: f32, y: f32) {
        self.mouse(x, y);
        self.send(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn release(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn wheel(&self, x: f32, y: f32, down: f32) {
        self.mouse(x, y);
        self.send(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(x, y),
            delta_x: 0.0,
            delta_y: -down,
        });
        // A wheel's turn is over, and what it scrolled takes presses again.
        self.advance(300);
    }

    fn finger(&self, x: f32, y: f32, phase: TouchPhase) {
        self.send(WindowEvent::internal(InternalEvent::Touch {
            id: 0,
            position: LogicalPoint::new(x, y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
        self.advance(16);
    }
}

#[track_caller]
fn near(is: f32, wanted: f32, what: &str) {
    assert!(
        (is - wanted).abs() < 0.05,
        "{what}: {is} instead of {wanted}"
    );
}

/// The bar over a list is there for a mouse. A finger that comes down on it
/// swipes the row under it or scrolls the list.
#[test]
fn a_finger_on_the_bar_over_a_list() {
    let screen = Screen::new();
    let ui = Overlaid::new().unwrap();
    screen.show(&ui);
    // The bar is in view after that.
    screen.wheel(100.0, 100.0, 60.0);
    let place = ui.get_place();
    assert!(place < 0.0, "the wheel scrolled the list");

    screen.finger(BAR, 300.0, TouchPhase::Started);
    for x in [280.0, 260.0, 220.0, 180.0] {
        screen.finger(x, 300.0, TouchPhase::Moved);
    }
    screen.finger(180.0, 300.0, TouchPhase::Ended);
    assert_eq!(ui.get_swipes(), 1, "the row under the bar");
    near(ui.get_place(), place, "and the list stays");

    screen.finger(BAR, 300.0, TouchPhase::Started);
    for y in [280.0, 260.0, 240.0, 220.0, 200.0] {
        screen.finger(BAR, y, TouchPhase::Moved);
    }
    let moved = place - ui.get_place();
    assert!(
        (60.0..=100.0).contains(&moved),
        "the list goes with the finger, by {moved} of its 100 px"
    );
    screen.finger(BAR, 200.0, TouchPhase::Cancelled);
    assert_eq!(ui.get_swipes(), 1);

    // A mouse can have the bar half a second later. The thumb is a
    // fifth of it and still near its start, and the press is held
    // back for a moment too.
    screen.advance(500);
    screen.wheel(100.0, 100.0, 60.0);
    let place = ui.get_place();
    screen.press(BAR, 100.0);
    screen.advance(100);
    screen.mouse(BAR, 200.0);
    screen.release(BAR, 200.0);
    assert!(
        ui.get_place() < place - 300.0,
        "a mouse took the list from {place} to {}",
        ui.get_place()
    );
}
