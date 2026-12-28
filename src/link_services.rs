//! Settings for files sent by link: the storage they go from, a Gmail or Microsoft account's
//! own Google Drive or OneDrive, turned on through the account's sign-in, and how long links
//! work.

use crate::browser::ExternalUrlOpener;
use crate::mail::CoreMailSource;
use crate::ui_message::{AppWindowMessages, UiMessage};
use crate::{AppWindow, InboxState, LinkServiceRow, LinkServices};
use flectar_mail_core::links::LinkService;
use flectar_mail_core::models::{Account, Provider};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How long links work, by the card's choices: 7, 14, 30 and 90 days, and as long as the file
/// is kept.
const EXPIRY_DAYS: [u32; 5] = [7, 14, 30, 90, 0];
/// The choice links start at, 30 days.
const DEFAULT_EXPIRY_INDEX: i32 = 2;

pub(super) fn install(
    app: &AppWindow,
    state: &Rc<RefCell<InboxState>>,
    runtime: &tokio::runtime::Handle,
    opener: ExternalUrlOpener,
) {
    let ui = app.global::<LinkServices>();
    let core = {
        let state = Rc::clone(state);
        move || state.borrow().core.clone()
    };
    // The accounts whose storage the card lists. A shared mailbox has none
    // of its own: its OneDrive would be the Outlook account's it opens with.
    let accounts = {
        let state = Rc::clone(state);
        move || {
            let state = state.borrow();
            state
                .connected_accounts
                .iter()
                .filter(|account| {
                    !state
                        .account_configs
                        .iter()
                        .any(|config| config.id == account.id && config.is_shared_mailbox())
                })
                .cloned()
                .collect::<Vec<_>>()
        }
    };

    let weak = app.as_weak();
    let refresh_core = core.clone();
    let refresh_runtime = runtime.clone();
    let refresh_accounts = accounts.clone();
    ui.on_refresh(move || {
        if let (Some(app), Some(core)) = (weak.upgrade(), refresh_core()) {
            refresh(&app, &core, &refresh_runtime, &refresh_accounts());
        }
    });

    // Turning on an account's storage widens its sign-in in the browser, as the app's other
    // sign-ins do, one at a time.
    let cancelled = Rc::new(Cell::new(false));
    let weak = app.as_weak();
    let turn_on_core = core.clone();
    let turn_on_runtime = runtime.clone();
    let turn_on_accounts = accounts.clone();
    let turn_on_cancelled = Rc::clone(&cancelled);
    ui.on_turn_on(move |account_id| {
        let (Some(app), Some(core)) = (weak.upgrade(), turn_on_core()) else {
            return;
        };
        if app.get_oauth_in_progress() || app.get_oauth_settings_saving() {
            return;
        }
        let ui = app.global::<LinkServices>();
        ui.set_error("".into());
        ui.set_authorizing(account_id);
        turn_on_cancelled.set(false);
        app.set_oauth_authorization_url("".into());
        app.set_oauth_browser_error(false);
        app.set_oauth_in_progress(true);
        let browser_app = app.as_weak();
        let opener = opener.clone();
        let add_core = core.clone();
        let task = turn_on_runtime.spawn(async move {
            add_core
                .add_cloud_link_service(i64::from(account_id), move |url| {
                    crate::oauth_browser::begin(browser_app, url, opener)
                })
                .await
        });
        let weak = app.as_weak();
        let runtime = turn_on_runtime.clone();
        let accounts = turn_on_accounts.clone();
        let cancelled = Rc::clone(&turn_on_cancelled);
        let _ = slint::spawn_local(async move {
            let finished = task.await;
            let Some(app) = weak.upgrade() else {
                return;
            };
            app.set_oauth_in_progress(false);
            app.set_oauth_authorization_url("".into());
            app.set_oauth_browser_error(false);
            let ui = app.global::<LinkServices>();
            ui.set_authorizing(0);
            match finished {
                Ok(Ok(_)) => {
                    refresh(&app, &core, &runtime, &accounts());
                    services_changed();
                }
                // Stopped, as Cancel here or the app's other Cancel sign-in does.
                Ok(Err(error)) if cancelled.get() || error.ends_with("sign-in cancelled") => {}
                Ok(Err(error)) => ui.set_error(error.into()),
                Err(join) => ui.set_error(join.to_string().into()),
            }
        });
    });

    let cancel_core = core.clone();
    ui.on_cancel_turn_on(move || {
        cancelled.set(true);
        if let Some(core) = cancel_core() {
            core.cancel_oauth();
        }
    });

    let weak = app.as_weak();
    let remove_core = core.clone();
    let remove_runtime = runtime.clone();
    ui.on_remove(move |id| {
        let (Some(app), Some(core)) = (weak.upgrade(), remove_core()) else {
            return;
        };
        if let Err(error) = remove_runtime.block_on(core.remove_link_service(i64::from(id))) {
            app.global::<LinkServices>().set_error(error.into());
        }
        refresh(&app, &core, &remove_runtime, &accounts());
        services_changed();
    });

    let weak = app.as_weak();
    let expiry_runtime = runtime.clone();
    ui.on_expiry_chosen(move |_| {
        if let (Some(app), Some(core)) = (weak.upgrade(), core()) {
            save_expiry(&app, &core, &expiry_runtime);
        }
    });
}

/// Every message shows or hides Share files by link, as a service came or went.
fn services_changed() {
    crate::composer::with_composers(|composers| composers.link_services_changed());
}

/// Lists the storage of `accounts` that have their own, on or not, and how long links work.
fn refresh(
    app: &AppWindow,
    core: &CoreMailSource,
    runtime: &tokio::runtime::Handle,
    accounts: &[Account],
) {
    let ui = app.global::<LinkServices>();
    match runtime.block_on(core.link_services()) {
        Ok(services) => {
            let rows = rows(accounts, &services);
            ui.set_services(ModelRc::new(VecModel::from(rows)));
        }
        Err(error) => ui.set_error(error.into()),
    }
    if let Ok(settings) = runtime.block_on(core.load_settings()) {
        let index = EXPIRY_DAYS
            .iter()
            .position(|days| *days == settings.link_expiry_days)
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(DEFAULT_EXPIRY_INDEX);
        ui.set_expiry_index(index);
    }
}

/// The card's rows: each Gmail and Microsoft account's storage, with its service where it's
/// on.
fn rows(accounts: &[Account], services: &[LinkService]) -> Vec<LinkServiceRow> {
    accounts
        .iter()
        .filter_map(|account| {
            let name = match account.provider {
                Provider::Gmail => "Google Drive",
                Provider::Microsoft => "OneDrive",
                Provider::Generic => return None,
            };
            let service = services
                .iter()
                .find(|service| service.account_id == account.id);
            Some(LinkServiceRow {
                id: service
                    .and_then(|service| i32::try_from(service.id).ok())
                    .unwrap_or_default(),
                account_id: i32::try_from(account.id).unwrap_or_default(),
                name: name.into(),
                detail: account.email.as_str().into(),
            })
        })
        .collect()
}

fn save_expiry(app: &AppWindow, core: &CoreMailSource, runtime: &tokio::runtime::Handle) {
    let ui = app.global::<LinkServices>();
    let days = usize::try_from(ui.get_expiry_index())
        .ok()
        .and_then(|index| EXPIRY_DAYS.get(index).copied())
        .unwrap_or(EXPIRY_DAYS[2]);
    match runtime.block_on(core.set_link_expiry_days(days)) {
        Ok(()) => app.set_sync_status(UiMessage::plain("Large files preference saved.")),
        Err(error) => app.set_sync_status(UiMessage::detail(
            "Could not save the large files preference: {}",
            error,
        )),
    }
}
