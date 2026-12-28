//! The work the app does as it closes. `run` has it done once its event loop
//! has ended.

use std::cell::RefCell;

thread_local! {
    static WORK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// Have `work` done as the app closes.
pub(crate) fn prepare(work: impl FnOnce() + 'static) {
    WORK.with(|slot| *slot.borrow_mut() = Some(Box::new(work)));
}

/// The app is closing: do the work, unless it is done.
pub(crate) fn finish() {
    if let Some(work) = WORK.with(|slot| slot.borrow_mut().take()) {
        work();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn the_closing_work_is_done_once() {
        super::finish();
        let done = Rc::new(Cell::new(0));
        let counted = Rc::clone(&done);
        super::WORK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || counted.set(counted.get() + 1)));
        });
        super::finish();
        super::finish();
        assert_eq!(done.get(), 1);
    }
}
