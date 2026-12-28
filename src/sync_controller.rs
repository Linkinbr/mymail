//! The Sync settings page and its dialog.
//!
//! The core runs sync, through the app's hidden folder in the user's Google
//! Drive. This controller starts what the user asks for and shows where sync
//! stands from the core's events. What another device changed reaches the
//! window the way a change made here does: preferences through the settings
//! they belong to, and accounts through the window's own account updates.

use super::*;
use crate::retained_model::RetainedModel;
use chrono::{Datelike, Timelike};
use flectar_mail_core::Core;
use flectar_mail_core::device_sync::{
    DeviceSyncState, DeviceSyncStatus, MIN_PASSWORD_CHARS, SyncSetup,
};
use flectar_mail_core::error::CoreError;
use startup::DeviceSyncUpdates;

/// State the page's callbacks and the core's events share.
#[derive(Default)]
pub(super) struct SyncController {
    /// The devices the page lists. Updated in place, so a press on a row's
    /// button survives the status updates every sync brings.
    devices: Rc<RetainedModel<SyncDeviceRow>>,
    /// Bumped whenever the dialog starts to connect or closes, so the answer
    /// to an earlier request is dropped.
    attempt: Cell<u64>,
    /// The dialog waits for a sign-in in the browser.
    signing_in: Cell<bool>,
}

impl SyncController {
    /// Connect the page's callbacks. The page shows sync as off until the
    /// core reports otherwise.
    pub(super) fn register(
        self: &Rc<Self>,
        app: &AppWindow,
        state: &Rc<RefCell<InboxState>>,
        runtime: &tokio::runtime::Handle,
        opener: ExternalUrlOpener,
    ) {
        let ui = app.global::<SyncUi>();
        ui.set_devices(Rc::clone(&self.devices).into());
        ui.set_min_password_length(i32::try_from(MIN_PASSWORD_CHARS).unwrap_or(i32::MAX));

        let actions = Actions {
            app: app.as_weak(),
            state: Rc::clone(state),
            runtime: runtime.clone(),
            controller: Rc::clone(self),
            opener,
        };

        let connect = actions.clone();
        ui.on_connect(move || connect.connect());
        let turn_on = actions.clone();
        ui.on_turn_on(move |password| turn_on.turn_on(password.into()));
        let start_over = actions.clone();
        ui.on_start_over(move || start_over.start_over());
        let change = actions.clone();
        ui.on_change_password(move |password| change.change_password(password.into()));
        let dismiss = actions.clone();
        ui.on_dismiss(move || dismiss.dismiss());
        let remove = actions.clone();
        ui.on_remove_device(move |id| remove.remove_device(id.into()));
        let turn_off = actions.clone();
        ui.on_turn_off(move || turn_off.turn_off());
        let delete = actions.clone();
        ui.on_delete_everywhere(move || delete.delete_everywhere());
        let sign_ins = actions.clone();
        ui.on_set_sync_sign_ins(move |on| sign_ins.set_sync_sign_ins(on));
        ui.on_sync_now(move || {
            if let Some(core) = actions.core() {
                core.ask_for_credentials_again();
                core.device_sync_now();
            }
        });
    }

    /// Name this device to the others and show where sync stands, once the
    /// window has the core.
    pub(super) fn attach(&self, app: &AppWindow, core: &CoreMailSource) {
        let core = core.device_sync_core();
        core.describe_device(platform::device_description());
        self.show_status(app, &core.device_sync_status());
    }

    /// Take on what the core reported since the window last looked.
    pub(super) fn apply(
        &self,
        app: &AppWindow,
        state: &Rc<RefCell<InboxState>>,
        runtime: &tokio::runtime::Handle,
        ui_tasks: &UiSender<UiTaskUpdate>,
        updates: DeviceSyncUpdates,
    ) {
        if let Some(status) = updates.status {
            self.show_status(app, &status);
        }
        if updates.settings_changed {
            reload_preferences(app, state, runtime);
        }
        if updates.blocked_changed {
            crate::block_sender::reload();
        }
        if updates.accounts_changed || updates.accounts_reread {
            reload_accounts(state, runtime, ui_tasks, updates.accounts_changed);
        }
    }

    fn show_status(&self, app: &AppWindow, status: &DeviceSyncStatus) {
        let ui = app.global::<SyncUi>();
        let (state, error) = match &status.state {
            DeviceSyncState::Off => ("off", ""),
            DeviceSyncState::Idle => ("idle", ""),
            DeviceSyncState::Syncing => ("syncing", ""),
            DeviceSyncState::Error(error) => ("error", error.as_str()),
            DeviceSyncState::SignInNeeded => ("sign-in", ""),
            DeviceSyncState::Removed => ("removed", ""),
            DeviceSyncState::Deleted => ("deleted", ""),
        };
        ui.set_state(state.into());
        ui.set_error(sentence(error).into());
        let (last_synced, today) = last_synced(status.last_synced_at, &Local::now());
        ui.set_last_synced(last_synced.into());
        ui.set_last_synced_today(today);
        // Off, the dialog may show the account just signed in to.
        if let Some(account) = &status.account {
            ui.set_account(account.as_str().into());
        }
        self.devices.reconcile_by(
            status
                .devices
                .iter()
                .map(|device| SyncDeviceRow {
                    id: device.id.as_str().into(),
                    name: device.name.as_str().into(),
                    platform: device.platform.as_str().into(),
                    this_device: device.this_device,
                })
                .collect(),
            |row| row.id.clone(),
            |a, b| a == b,
        );
        // Sync that stopped has no password to change.
        let off = matches!(
            status.state,
            DeviceSyncState::Off | DeviceSyncState::Removed | DeviceSyncState::Deleted
        );
        if off && ui.get_dialog() == "change" {
            self.show_step(&ui, "");
        }
    }

    /// Show a step of the dialog, or close it with "". Answers to what the
    /// step before asked for are dropped. Returns the attempt's number.
    fn show_step(&self, ui: &SyncUi, step: &str) -> u64 {
        self.attempt.set(self.attempt.get().wrapping_add(1));
        ui.set_dialog_error("".into());
        ui.set_wrong_password(false);
        ui.set_dialog(step.into());
        self.attempt.get()
    }
}

/// What the page's callbacks need.
#[derive(Clone)]
struct Actions {
    app: slint::Weak<AppWindow>,
    state: Rc<RefCell<InboxState>>,
    runtime: tokio::runtime::Handle,
    controller: Rc<SyncController>,
    opener: ExternalUrlOpener,
}

impl Actions {
    fn core(&self) -> Option<Arc<Core>> {
        self.state
            .borrow()
            .core
            .as_ref()
            .map(CoreMailSource::device_sync_core)
    }

    /// Run `request` on the runtime with the page's buttons waiting, then
    /// `done` with its result on the UI thread.
    fn run<T: Send + 'static>(
        &self,
        request: impl Future<Output = flectar_mail_core::error::Result<T>> + Send + 'static,
        done: impl FnOnce(&SyncUi, &SyncController, Result<T, CoreError>) + 'static,
    ) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        app.global::<SyncUi>().set_busy(true);
        let app = self.app.clone();
        let controller = Rc::clone(&self.controller);
        documents::run_request(
            &self.runtime,
            Box::pin(async move { Ok::<_, String>(request.await) }),
            move |result| {
                let Some(app) = app.upgrade() else {
                    return;
                };
                let ui = app.global::<SyncUi>();
                ui.set_busy(false);
                let result = result.unwrap_or_else(|error| Err(CoreError::Other(error)));
                done(&ui, &controller, result);
            },
        );
    }

    /// [`Self::run`] for a step of the dialog: a failure shows there, and
    /// the answer is dropped once the dialog moved on or closed.
    fn run_step<T: Send + 'static>(
        &self,
        request: impl Future<Output = flectar_mail_core::error::Result<T>> + Send + 'static,
        done: impl FnOnce(&SyncUi, &SyncController, T) + 'static,
    ) {
        if let Some(app) = self.app.upgrade() {
            app.global::<SyncUi>().set_dialog_error("".into());
        }
        let attempt = self.controller.attempt.get();
        self.run(request, move |ui, controller, result| {
            if controller.attempt.get() != attempt {
                return;
            }
            match result {
                Ok(value) => done(ui, controller, value),
                Err(error) => ui.set_dialog_error(sentence(&error_text(&error)).into()),
            }
        });
    }

    /// Sign in to Google in the browser, one sign-in at a time like the
    /// app's others, then ask for the sync password.
    fn connect(&self) {
        let (Some(app), Some(core)) = (self.app.upgrade(), self.core()) else {
            return;
        };
        if app.get_oauth_in_progress() || app.get_oauth_settings_saving() {
            return;
        }
        let ui = app.global::<SyncUi>();
        show_failure(&ui, "", "");
        let attempt = self.controller.show_step(&ui, "connect");
        app.set_oauth_authorization_url("".into());
        app.set_oauth_browser_error(false);
        app.set_oauth_in_progress(true);
        self.controller.signing_in.set(true);
        let (browser_app, opener) = (app.as_weak(), self.opener.clone());
        let window = app.as_weak();
        self.run(
            async move {
                let setup = core
                    .device_sync_connect(move |url| {
                        crate::oauth_browser::begin(browser_app, url, opener)
                    })
                    .await?;
                Ok((setup, core.device_sync_connected_account().await))
            },
            move |ui, controller, result| {
                controller.signing_in.set(false);
                if let Some(app) = window.upgrade() {
                    app.set_oauth_in_progress(false);
                    app.set_oauth_authorization_url("".into());
                    app.set_oauth_browser_error(false);
                }
                if controller.attempt.get() != attempt {
                    return;
                }
                match result {
                    Ok((setup, account)) => {
                        if let Some(account) = account {
                            ui.set_account(account.into());
                        }
                        controller.show_step(
                            ui,
                            match setup {
                                SyncSetup::ChoosePassword => "create",
                                SyncSetup::EnterPassword => "enter",
                                SyncSetup::Resumed => "",
                            },
                        );
                    }
                    // Stopped, as the app's other Cancel sign-in does.
                    Err(error) if error.to_string().ends_with("sign-in cancelled") => {
                        controller.show_step(ui, "");
                    }
                    Err(error) => ui.set_dialog_error(error_text(&error).into()),
                }
            },
        );
    }

    fn turn_on(&self, password: String) {
        let (Some(app), Some(core)) = (self.app.upgrade(), self.core()) else {
            return;
        };
        let ui = app.global::<SyncUi>();
        ui.set_wrong_password(false);
        let joining = ui.get_dialog() == "enter";
        self.run_step(
            async move { core.device_sync_turn_on(password).await },
            move |ui, controller, right| {
                if right {
                    controller.show_step(ui, if joining { "done" } else { "" });
                } else {
                    ui.set_wrong_password(true);
                }
            },
        );
    }

    fn start_over(&self) {
        let Some(core) = self.core() else {
            return;
        };
        self.run_step(
            async move { core.device_sync_start_over().await },
            |ui, controller, ()| {
                controller.show_step(ui, "create");
            },
        );
    }

    fn change_password(&self, password: String) {
        let Some(core) = self.core() else {
            return;
        };
        self.run_step(
            async move { core.device_sync_set_password(password).await },
            |ui, controller, ()| {
                controller.show_step(ui, "");
            },
        );
    }

    /// Close the dialog, and stop waiting for the browser or the password.
    fn dismiss(&self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        self.controller.show_step(&app.global::<SyncUi>(), "");
        let Some(core) = self.core() else {
            return;
        };
        if self.controller.signing_in.get() {
            core.cancel_oauth();
        }
        self.runtime
            .spawn(async move { core.device_sync_forget_connection().await });
    }

    fn remove_device(&self, device: String) {
        let Some(core) = self.core() else {
            return;
        };
        self.run(
            async move { core.device_sync_remove_device(device).await },
            |ui, _, result| match result {
                Ok(()) => show_failure(ui, "", ""),
                Err(error) => show_failure(ui, "remove", &error_text(&error)),
            },
        );
    }

    fn turn_off(&self) {
        let Some(core) = self.core() else {
            return;
        };
        self.run(
            async move { core.device_sync_turn_off().await },
            |ui, _, result| match result {
                Ok(()) => show_failure(ui, "", ""),
                Err(error) => show_failure(ui, "turn-off", &error_text(&error)),
            },
        );
    }

    fn set_sync_sign_ins(&self, on: bool) {
        let Some(core) = self.core() else {
            return;
        };
        self.run(
            async move { core.device_sync_set_sign_ins(on).await },
            move |ui, _, result| match result {
                Ok(()) => show_failure(ui, "", ""),
                Err(error) => {
                    ui.set_sync_sign_ins(!on);
                    show_failure(ui, "sign-ins", &error_text(&error));
                }
            },
        );
    }

    fn delete_everywhere(&self) {
        let Some(core) = self.core() else {
            return;
        };
        self.run(
            async move { core.device_sync_delete_everywhere().await },
            |ui, _, result| match result {
                Ok(()) => show_failure(ui, "", ""),
                Err(error) => show_failure(ui, "delete", &error_text(&error)),
            },
        );
    }
}

/// What went wrong, without the core's category prefix.
fn error_text(error: &CoreError) -> String {
    match error {
        CoreError::Network(text) | CoreError::NotFound(text) | CoreError::Other(text) => {
            text.clone()
        }
        error => error.to_string(),
    }
}

/// An error shown on a line of its own, which starts like a sentence.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The action that failed last and why, or none.
fn show_failure(ui: &SyncUi, action: &str, failure: &str) {
    ui.set_failed_action(action.into());
    ui.set_failure(failure.into());
}

/// When sync last finished, as the page words it: a time when it was today,
/// else a date. Empty before the first sync.
fn last_synced(at: Option<i64>, now: &chrono::DateTime<Local>) -> (String, bool) {
    let Some(at) = at
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.with_timezone(&Local))
    else {
        return (String::new(), false);
    };
    let formats = date_format::current();
    if at.date_naive() == now.date_naive() {
        (formats.time(at.hour(), at.minute()), true)
    } else if at.year() == now.year() {
        (
            formats.date(DateStyle::ShortDayMonth, at.date_naive()),
            false,
        )
    } else {
        (formats.date(DateStyle::Short, at.date_naive()), false)
    }
}

/// Another device changed synced preferences: show them as if they had
/// changed here.
fn reload_preferences(
    app: &AppWindow,
    state: &Rc<RefCell<InboxState>>,
    runtime: &tokio::runtime::Handle,
) {
    let Some(core) = state.borrow().core.clone() else {
        return;
    };
    let app = app.as_weak();
    let state = Rc::clone(state);
    let apply_runtime = runtime.clone();
    documents::run_request(
        runtime,
        Box::pin(async move { core.load_settings().await }),
        move |settings| match (app.upgrade(), settings) {
            (Some(app), Ok(settings)) => apply_settings(
                &app,
                &state,
                &apply_runtime,
                &settings,
                SettingsChange::Synced,
            ),
            (_, Err(error)) => tracing::warn!(%error, "reading synced preferences failed"),
            _ => {}
        },
    );
}

/// Another device added or changed accounts: they are listed again. Sync
/// never removes an account here.
fn reload_accounts(
    state: &Rc<RefCell<InboxState>>,
    runtime: &tokio::runtime::Handle,
    ui_tasks: &UiSender<UiTaskUpdate>,
    announce: bool,
) {
    let Some(core) = state.borrow().core.clone() else {
        return;
    };
    let updates = ui_tasks.clone();
    runtime.spawn(async move {
        let _ = updates
            .send(UiTaskUpdate {
                // Read again after lost events, only one from another device
                // is announced.
                message: if announce {
                    UiMessage::plain("Accounts updated from your other devices.")
                } else {
                    UiMessage::EMPTY
                },
                accounts: core.load_account_snapshot().await.ok(),
                account_removal: None,
                calendar_connections: core.load_calendar_connections().await.ok(),
                carddav_connections: core.load_carddav_connections().await.ok(),
                calendar_error: None,
                clear_account_form: false,
                finishes_account_setup: false,
                finishes_oauth: false,
            })
            .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_on_their_own_line_start_like_sentences() {
        assert_eq!(
            sentence("could not reach Google Drive"),
            "Could not reach Google Drive"
        );
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn last_synced_shows_a_time_today_and_a_date_before() {
        let now = Local.with_ymd_and_hms(2026, 11, 7, 15, 0, 0).unwrap();
        let today = Local.with_ymd_and_hms(2026, 11, 7, 9, 5, 0).unwrap();
        let (text, is_today) = last_synced(Some(today.timestamp_millis()), &now);
        assert!(is_today);
        assert!(text.contains("05"), "{text}");
        let earlier = Local.with_ymd_and_hms(2026, 10, 22, 9, 5, 0).unwrap();
        let (text, is_today) = last_synced(Some(earlier.timestamp_millis()), &now);
        assert!(!is_today);
        assert!(text.contains("22"), "{text}");
        assert_eq!(last_synced(None, &now), (String::new(), false));
    }
}
