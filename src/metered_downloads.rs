//! Settings → Storage: whether the connection is metered, as the system
//! tells, and whether downloads wait on one (#253).

use super::*;
use flectar_mail_core::Core;

struct Env {
    app: slint::Weak<AppWindow>,
    state: Rc<RefCell<InboxState>>,
    runtime: tokio::runtime::Handle,
}

thread_local! {
    static ENV: RefCell<Option<Env>> = const { RefCell::new(None) };
}

/// Run `work` with the core, the window and the runtime, once both are up.
fn with_core(work: impl FnOnce(Arc<Core>, slint::Weak<AppWindow>, &tokio::runtime::Handle)) {
    ENV.with_borrow(|env| {
        let Some(env) = env else { return };
        let Some(core) = env
            .state
            .borrow()
            .core
            .as_ref()
            .map(|core| core.file_core())
        else {
            return;
        };
        work(core, env.app.clone(), &env.runtime);
    });
}

/// Bring the card up to date with what the core keeps.
fn refresh() {
    with_core(|core, weak, runtime| {
        runtime.spawn(async move {
            let pause = core
                .get_settings()
                .await
                .is_ok_and(|settings| settings.pause_downloads_when_metered);
            let metered = core.connection_metered();
            let _ = weak.upgrade_in_event_loop(move |app| {
                let ui = app.global::<MeteredDownloads>();
                ui.set_pause(pause);
                ui.set_metered(metered);
            });
        });
    });
}

pub(super) fn install(
    app: &AppWindow,
    state: &Rc<RefCell<InboxState>>,
    runtime: &tokio::runtime::Handle,
) {
    ENV.set(Some(Env {
        app: app.as_weak(),
        state: Rc::clone(state),
        runtime: runtime.clone(),
    }));
    let ui = app.global::<MeteredDownloads>();
    ui.on_refresh(refresh);
    ui.on_save_pause(save_pause);
}

/// Save whether downloads wait on a metered connection.
fn save_pause(pause: bool) {
    with_core(|core, weak, runtime| {
        runtime.spawn(async move {
            let saved = core
                .update_settings(move |settings| settings.pause_downloads_when_metered = pause)
                .await;
            if let Err(error) = saved {
                tracing::warn!(%error, "the metered connection choice couldn't be saved");
                // Show what's kept.
                let _ = weak.upgrade_in_event_loop(|_| refresh());
            }
        });
    });
}

/// Watch whether the connection is metered, as the system tells, once the
/// core is up. The core asks before it downloads ahead of time, and is woken
/// when the answer changes, as is the card in Settings.
pub(super) fn watch(
    core: Arc<Core>,
    app: slint::Weak<AppWindow>,
    runtime: &tokio::runtime::Handle,
) {
    let metered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let current = Arc::clone(&metered);
    let app_for_card = app.clone();
    let wake = Arc::clone(&core);
    let wake_runtime = runtime.clone();
    let changed = move |now: bool| {
        if current.swap(now, std::sync::atomic::Ordering::Relaxed) == now {
            return;
        }
        let core = Arc::clone(&wake);
        wake_runtime.spawn(async move { core.metered_changed().await });
        let _ =
            app.upgrade_in_event_loop(move |app| app.global::<MeteredDownloads>().set_metered(now));
    };
    if crate::platform::metered::watch(changed, runtime) {
        let _ = app_for_card
            .upgrade_in_event_loop(|app| app.global::<MeteredDownloads>().set_known(true));
        let probe = Arc::clone(&metered);
        runtime.spawn(async move {
            core.set_metered_probe(Arc::new(move || {
                probe.load(std::sync::atomic::Ordering::Relaxed)
            }))
            .await;
        });
    }
}
