//! Keeps this device's setup the same on the user's other devices, through
//! the app's hidden folder in the user's own Google Drive: accounts with
//! their preferences, the synced preferences, signatures, mail profiles,
//! templates, blocked senders, and if the user wants, passwords and
//! sign-ins. No message, nor anything about one, ever goes there: mail,
//! contacts and calendars keep syncing with their own servers.
//!
//! The folder holds the vault (`vault`), whose keys the sync password
//! protects, and one file per device with every record that device knows
//! (`record`), sealed under those keys. A device writes only its own file,
//! so two never write over each other; it reads the others' and, record by
//! record, takes the newest (`store`, `merge`). `collections` turns the
//! app's items into records and back, `sign_ins` and `app_keys` carry the
//! secrets, and this module runs the loop.

mod app_keys;
pub(crate) use app_keys::note_saved as note_app_keys_saved;
mod collections;
pub(crate) use collections::synced_settings_changed;
mod drive;
mod exchange;
mod google;
mod merge;
mod record;
mod sign_ins;
mod store;
#[cfg(test)]
mod tests;
mod vault;
pub use vault::MIN_PASSWORD_CHARS;

use crate::Core;
use crate::accounts::credentials::{self, Slot};
use crate::error::{CoreError, Result};
use crate::events::CoreEvent;
use crate::models::now_ms;
use crate::waiting::large_step;
use collections::{FollowUp, Names};
use exchange::Outcome;
use google::{Endpoints, Google, SignIn};
use record::{Clock, Entry, RecordId, hex, unhex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use store::{DriveState, RunStore};
use tokio::sync::Notify;
use vault::{Keys, VaultFile};

/// How often a device that syncs looks for changes made here. They go up
/// within this time even when no part of the app asks for a sync.
const CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// How often it looks for the other devices' changes.
const PULL_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// The longest wait before trying again after runs that failed.
const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// How long to wait before syncing again after `failures` runs in a row
/// failed: none after a run that worked, then a check's interval, doubled
/// each time, up to a quarter of an hour.
fn retry_backoff(failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    CHECK_INTERVAL
        .saturating_mul(2u32.saturating_pow(failures - 1))
        .min(MAX_RETRY_BACKOFF)
}

/// Where sync stands on this device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DeviceSyncState {
    #[default]
    Off,
    Idle,
    Syncing,
    /// The last attempt failed; the loop tries again.
    Error(String),
    /// Google no longer takes this device's sign-in to Drive: the user signs
    /// in again. Everything else stays as it is.
    SignInNeeded,
    /// Another device took this one off the list. Sync is off here, and the
    /// app's data stays.
    Removed,
    /// The sync data in Drive was deleted, or started over, from another
    /// device. Sync is off here, and the app's data stays.
    Deleted,
}

/// A device that syncs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncDevice {
    /// Hex device id.
    pub id: String,
    pub name: String,
    pub platform: String,
    pub this_device: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceSyncStatus {
    pub state: DeviceSyncState,
    /// The Google account whose Drive holds the sync data.
    pub account: Option<String>,
    pub last_synced_at: Option<i64>,
    pub devices: Vec<SyncDevice>,
}

/// What comes after the sign-in to Google.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSetup {
    /// The Drive holds no sync data: the user chooses the sync password.
    ChoosePassword,
    /// Another device made it: the user enters its sync password.
    EnterPassword,
    /// This device synced already, and does again.
    Resumed,
}

/// How this device appears in the list of devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDescription {
    pub name: String,
    /// "linux", "windows", "android", "ios", ...
    pub platform: String,
}

impl Default for DeviceDescription {
    /// The host name and the operating system Rust reports. The app's
    /// platform layer names the device better through
    /// [`Core::describe_device`].
    fn default() -> Self {
        let name = hostname::get()
            .ok()
            .and_then(|name| name.into_string().ok())
            .filter(|name| !name.is_empty() && name != "localhost")
            .unwrap_or_default();
        Self {
            name,
            platform: std::env::consts::OS.to_owned(),
        }
    }
}

/// What the credential store keeps for a device that syncs.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    device: String,
    keys: String,
    google: SignIn,
}

/// A device that syncs: who it is, the vault's keys, and its way to Drive.
struct Link {
    device: RecordId,
    keys: Keys,
    clock: Arc<Clock>,
    google: Google,
}

impl Link {
    fn stored(&self) -> Result<String> {
        Ok(serde_json::to_string(&Stored {
            device: hex(&self.device),
            keys: self.keys.encode(),
            google: self.google.sign_in.clone(),
        })?)
    }
}

/// A Google account the user just signed in to, waiting for the sync
/// password.
struct Connection {
    google: Google,
    /// The vault it holds already, and that file's id and version.
    vault: Option<(VaultFile, drive::File)>,
}

/// The sync service a [`Core`] holds.
pub(crate) struct Service {
    endpoints: Mutex<Endpoints>,
    link: Mutex<Option<Arc<Link>>>,
    connection: tokio::sync::Mutex<Option<Connection>>,
    wake: Notify,
    run_lock: tokio::sync::Mutex<()>,
    status: Mutex<DeviceSyncStatus>,
    device: Mutex<DeviceDescription>,
    /// Fired once the window has finished starting, like the accounts wait
    /// for, so a keyring prompt never lands on top of the intro.
    ui_ready: Notify,
    /// Sync is on but its keys couldn't be read yet, say from a locked
    /// keyring: the loop tries again.
    resume_pending: AtomicBool,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deriving a password's key takes a moment: do it off the async threads.
async fn derive<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| CoreError::Other(error.to_string()))?
}

impl Service {
    pub(crate) fn new() -> Self {
        Self {
            endpoints: Mutex::default(),
            link: Mutex::default(),
            connection: tokio::sync::Mutex::default(),
            wake: Notify::new(),
            run_lock: tokio::sync::Mutex::default(),
            status: Mutex::default(),
            device: Mutex::default(),
            ui_ready: Notify::new(),
            resume_pending: AtomicBool::new(false),
        }
    }

    fn link(&self) -> Option<Arc<Link>> {
        lock(&self.link).clone()
    }

    fn require_link(&self) -> Result<Arc<Link>> {
        self.link()
            .ok_or_else(|| CoreError::Other("sync is off on this device".into()))
    }

    /// The window has finished starting.
    pub(crate) fn notify_ui_ready(&self) {
        self.ui_ready.notify_one();
    }
}

impl Core {
    fn sync_service(&self) -> &Service {
        &self.device_sync
    }

    fn emit_sync_status(&self) {
        let status = lock(&self.sync_service().status).clone();
        self.bus.emit(CoreEvent::DeviceSync(Box::new(status)));
    }

    fn set_sync_state(&self, state: DeviceSyncState) {
        lock(&self.sync_service().status).state = state;
        self.emit_sync_status();
    }

    /// Name this device in the list of devices. The platform layer calls it
    /// at startup.
    pub fn describe_device(&self, description: DeviceDescription) {
        *lock(&self.sync_service().device) = description;
    }

    /// Where sync stands, as last reported.
    pub fn device_sync_status(&self) -> DeviceSyncStatus {
        lock(&self.sync_service().status).clone()
    }

    /// Load this device's sync state at startup and run the loop.
    pub(crate) async fn device_sync_loop(&self) {
        // The keys come from the keyring, which may prompt: wait for the
        // window, as the accounts do, and go on without one after a minute.
        tokio::select! {
            () = self.sync_service().ui_ready.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
        large_step(self.try_resume_device_sync()).await;
        let mut last_pull = None;
        // Runs that failed in a row, and when to try again: a change here,
        // or Sync now, tries at once.
        let mut failures: u32 = 0;
        let mut retry_at = tokio::time::Instant::now();
        loop {
            let woken = tokio::select! {
                () = self.sync_service().wake.notified() => true,
                () = tokio::time::sleep(CHECK_INTERVAL) => false,
            };
            if self.sync_service().link().is_none() {
                if self.sync_service().resume_pending.load(Ordering::Relaxed) {
                    large_step(self.try_resume_device_sync()).await;
                }
                continue;
            }
            if !woken && tokio::time::Instant::now() < retry_at {
                continue;
            }
            let pull = woken
                || last_pull.is_none_or(|at: tokio::time::Instant| at.elapsed() >= PULL_INTERVAL);
            match large_step(self.run_device_sync(pull)).await {
                Ok(true) => last_pull = Some(tokio::time::Instant::now()),
                Ok(false) => {}
                Err(error) => tracing::info!(%error, "a sync run failed"),
            }
            let failed = matches!(
                lock(&self.sync_service().status).state,
                DeviceSyncState::Error(_) | DeviceSyncState::SignInNeeded
            );
            failures = if failed {
                failures.saturating_add(1)
            } else {
                0
            };
            retry_at = tokio::time::Instant::now() + retry_backoff(failures);
        }
    }

    async fn try_resume_device_sync(&self) {
        let service = self.sync_service();
        service.resume_pending.store(false, Ordering::Relaxed);
        if let Err(error) = self.resume_device_sync().await {
            tracing::warn!(%error, "could not resume sync");
            // Everything stays as it was until the keys can be read.
            service.resume_pending.store(true, Ordering::Relaxed);
            self.set_sync_state(DeviceSyncState::Error(error.to_string()));
        }
    }

    async fn resume_device_sync(&self) -> Result<()> {
        let Some(row) = self.db.read(|conn| store::load_row(conn)).await? else {
            return Ok(());
        };
        if row.state.is_none() {
            // Flectar's own sync service left it, and nothing here speaks to
            // that service any more.
            tracing::info!("dropping what Flectar Mail Sync left on this device");
            self.db
                .write(|conn| {
                    let tx = conn.transaction()?;
                    release_shared_sends(&tx)?;
                    tx.commit()?;
                    Ok(())
                })
                .await?;
            return self.drop_sync_state(DeviceSyncState::Off).await;
        }
        let stored =
            match credentials::load_async(self.credentials.clone(), 0, Slot::DeviceSync).await {
                Ok(text) => serde_json::from_str::<Stored>(&text).ok(),
                Err(error) if credentials::is_missing(&error) => None,
                // Locked or unreachable, such as a keyring not unlocked yet.
                Err(error) => return Err(error),
            };
        let known = stored.and_then(|stored| {
            Some((
                unhex(&stored.device)?,
                Keys::decode(&stored.keys)?,
                stored.google,
            ))
        });
        let Some((device, keys, sign_in)) = known else {
            // Without its keys this device can't read the sync data: it has
            // to be set up again.
            tracing::warn!("the sync keys are missing; turning sync off");
            return self.drop_sync_state(DeviceSyncState::Off).await;
        };
        let endpoints = lock(&self.sync_service().endpoints).clone();
        let link = Link {
            device,
            keys,
            clock: Arc::new(Clock::new(device, row.clock)),
            google: Google::new(&endpoints, row.account.clone(), sign_in)?,
        };
        *lock(&self.sync_service().link) = Some(Arc::new(link));
        {
            let mut status = lock(&self.sync_service().status);
            status.account = Some(row.account);
            status.last_synced_at = row.last_synced_at;
            status.state = row
                .last_error
                .map_or(DeviceSyncState::Idle, DeviceSyncState::Error);
        }
        self.refresh_sync_devices().await;
        self.sync_service().wake.notify_one();
        Ok(())
    }

    /// Stop syncing on this device; the app's data stays. Waits for a run in
    /// progress, so none records changes made after this.
    async fn drop_sync_state(&self, state: DeviceSyncState) -> Result<()> {
        let _run = self.sync_service().run_lock.lock().await;
        self.drop_sync_state_locked(state).await
    }

    /// [`Self::drop_sync_state`], from within a run.
    async fn drop_sync_state_locked(&self, state: DeviceSyncState) -> Result<()> {
        let service = self.sync_service();
        *lock(&service.link) = None;
        self.db
            .write(|conn| {
                let tx = conn.transaction()?;
                store::clear(&tx)?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        let deleted =
            credentials::delete_async(self.credentials.clone(), 0, Slot::DeviceSync).await;
        // Off here either way: the page says so even if the keys stayed.
        *lock(&service.status) = DeviceSyncStatus {
            state,
            ..DeviceSyncStatus::default()
        };
        self.emit_sync_status();
        match deleted {
            Err(error) if !credentials::is_missing(&error) => Err(error),
            _ => Ok(()),
        }
    }

    /// Sync now, for example when the app comes to the foreground.
    pub fn device_sync_now(&self) {
        self.sync_service().wake.notify_one();
    }

    /// Run one sync to the end. Returns whether it got through.
    pub async fn device_sync_run(&self) -> Result<bool> {
        self.run_device_sync(true).await
    }

    /// One run: record local changes, then, if there are any or `pull`,
    /// exchange records with Drive and take on what other devices changed.
    /// Returns whether it got through to Drive.
    async fn run_device_sync(&self, pull: bool) -> Result<bool> {
        let service = self.sync_service();
        let _run = service.run_lock.lock().await;
        let Some(link) = service.link() else {
            return Ok(false);
        };
        // Passwords, sign-ins and app keys that changed here go up with this
        // round.
        self.share_sign_ins(&link.keys).await;
        self.share_app_keys(&link.keys).await;

        let names = self.record_names(&link.keys).await?;
        let device_id = link.device;
        let description = lock(&service.device).clone();
        let device_body = serde_json::json!({
            "name": description.name,
            "platform": description.platform,
            "version": env!("CARGO_PKG_VERSION"),
        });

        // Most checks find nothing new. Look first on a reader, so the app's
        // writer isn't held while every synced item is read and hashed.
        if !pull {
            let names = names.clone();
            let device = (device_id, device_body.clone());
            let idle = self
                .db
                .read(move |conn| {
                    if store::adopting(conn)? != Some(false) {
                        return Ok(false);
                    }
                    let mirror = store::load_mirror(conn)?;
                    let local = collections::snapshot(conn, &names, &mirror, device)?;
                    Ok(!store::untracked(conn, &local, &mirror)? && store::outbox_is_empty(conn)?)
                })
                .await?;
            if idle {
                return Ok(false);
            }
        }

        let (mut run, local_before, adopting) = {
            let names = names.clone();
            let device = (device_id, device_body.clone());
            let clock = Arc::clone(&link.clock);
            self.db
                .write(move |conn| {
                    let tx = conn.transaction()?;
                    let row = store::load_row(&tx)?;
                    let adopting = row.as_ref().is_some_and(|row| row.adopting);
                    let state = row
                        .and_then(|row| row.state)
                        .ok_or_else(|| CoreError::Other("sync is off on this device".into()))?;
                    let mirror = store::load_mirror(&tx)?;
                    let local = collections::snapshot(&tx, &names, &mirror, device)?;
                    // What this device had before it joined waits: it takes
                    // the other devices' items first.
                    if !adopting {
                        store::track(&tx, &local, &clock)?;
                    }
                    let run = RunStore::load(&tx, state, clock)?;
                    tx.commit()?;
                    Ok((run, local, adopting))
                })
                .await?
        };
        if !pull && !run.has_news() {
            return Ok(false);
        }
        let mirror_before = run.mirror.clone();

        self.set_sync_state(DeviceSyncState::Syncing);
        match self.exchange_records(&link, &mut run).await {
            Ok(Outcome::Done) => {}
            Ok(Outcome::Removed) => {
                self.drop_sync_state_locked(DeviceSyncState::Removed)
                    .await?;
                return Ok(false);
            }
            Ok(Outcome::Deleted) => {
                self.drop_sync_state_locked(DeviceSyncState::Deleted)
                    .await?;
                return Ok(false);
            }
            Err(error) => {
                self.sync_failed(&error).await;
                return Ok(false);
            }
        }

        let applied = {
            let device = (device_id, device_body);
            self.db
                .write(move |conn| {
                    let tx = conn.transaction()?;
                    // Against the same mirror as at the start: what the run
                    // took on must not look like an edit made here meanwhile.
                    let local_now =
                        collections::snapshot(&tx, &names, &mirror_before, device.clone())?;
                    run.save(&tx, now_ms())?;
                    let hashes = store::load_local_hashes(&tx)?;
                    let waiting: BTreeMap<RecordId, Entry> = run
                        .mirror
                        .iter()
                        .filter(|(id, _)| {
                            !hashes.contains_key(*id) && !run.outbox.contains_key(*id)
                        })
                        .filter_map(|(id, version)| Some((*id, version.content.entry()?.clone())))
                        .collect();
                    let applied = collections::apply(
                        &tx,
                        &run.incoming,
                        &waiting,
                        &local_before,
                        &local_now,
                    )?;
                    let after = collections::snapshot(&tx, &names, &run.mirror, device)?;
                    collections::settle(&tx, &applied.settled, &after)?;
                    if adopting {
                        tx.execute("UPDATE device_sync SET adopting = 0 WHERE id = 1", [])?;
                    }
                    tx.commit()?;
                    Ok(applied)
                })
                .await?
        };
        self.follow_up(applied).await;

        {
            let mut status = lock(&service.status);
            status.state = DeviceSyncState::Idle;
            status.last_synced_at = Some(now_ms());
        }
        self.refresh_sync_devices().await;
        // Accounts other devices shared a sign-in for start syncing here,
        // and app keys they shared go into this device's settings.
        self.install_sign_ins(&link.keys).await;
        self.install_app_keys(&link.keys).await;
        if adopting {
            // Upload what only this device had, now that it has the others'.
            service.wake.notify_one();
        }
        Ok(true)
    }

    /// The record ids of the app's items that are known by name.
    async fn record_names(&self, keys: &Keys) -> Result<Names> {
        let settings = self.get_settings().await?;
        let blocked: Vec<String> = self
            .db
            .read(|conn| crate::db::repo::blocked::list(conn))
            .await?
            .into_iter()
            .map(|sender| sender.address)
            .collect();
        let mut names = Names::default();
        for name in collections::names_needed(&settings, &blocked) {
            let id = keys.named_record_id(&name);
            names.insert(name, id);
        }
        Ok(names)
    }

    /// Tell the rest of the app what the other devices changed.
    async fn follow_up(&self, applied: collections::Applied) {
        for follow_up in applied.follow_ups {
            match follow_up {
                FollowUp::RestartAccount(account_id) => self.restart_actor(account_id).await,
            }
        }
        if applied.accounts_changed {
            // A shared mailbox that arrived after its Outlook account signed
            // in here opens with that sign-in at once.
            if let Err(error) = self.wake_shared_mailboxes().await {
                tracing::warn!(%error, "could not start the shared mailboxes from another device");
            }
            self.bus.emit(CoreEvent::AccountsChanged);
        }
        if applied.settings_changed {
            self.bus.emit(CoreEvent::SettingsChanged);
        }
        if applied.blocked_changed {
            self.bus.emit(CoreEvent::BlockedSendersChanged);
        }
        if applied.folders_changed {
            // Every list: mail filed by role may show elsewhere now.
            self.bus.emit(CoreEvent::MailUpdated { thread_ids: vec![] });
        }
    }

    async fn sync_failed(&self, error: &CoreError) {
        tracing::info!(%error, "sync did not get through to Google Drive");
        if sign_ins::is_rejection(error) {
            self.set_sync_state(DeviceSyncState::SignInNeeded);
            return;
        }
        let message = error.to_string();
        let stored = message.clone();
        let _ = self
            .db
            .write(move |conn| store::set_error(conn, Some(&stored)))
            .await;
        self.set_sync_state(DeviceSyncState::Error(message));
    }

    /// The devices that sync, named by their own records.
    async fn refresh_sync_devices(&self) {
        let Some(link) = self.sync_service().link() else {
            return;
        };
        let mirror = self
            .db
            .read(|conn| store::load_mirror(conn))
            .await
            .unwrap_or_default();
        let description = lock(&self.sync_service().device).clone();
        let mut devices = vec![SyncDevice {
            id: hex(&link.device),
            name: description.name,
            platform: description.platform,
            this_device: true,
        }];
        let mut others: Vec<SyncDevice> = mirror
            .iter()
            .filter(|(id, _)| **id != link.device)
            .filter_map(|(id, version)| Some((id, version.content.entry()?)))
            .filter(|(_, entry)| entry.collection == collections::DEVICE)
            .map(|(id, entry)| {
                let field = |name: &str| {
                    entry.body[name]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_default()
                };
                SyncDevice {
                    id: hex(id),
                    name: field("name"),
                    platform: field("platform"),
                    this_device: false,
                }
            })
            .collect();
        others.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        devices.append(&mut others);
        lock(&self.sync_service().status).devices = devices;
        self.emit_sync_status();
    }

    /// Sign in to the Google account whose Drive holds, or will hold, the
    /// sync data, in the browser that `open_url` opens. What comes next is
    /// up to what the Drive holds; [`Core::cancel_oauth`] stops waiting for
    /// the browser. On a device that syncs already, renews its sign-in.
    pub async fn device_sync_connect(
        &self,
        open_url: impl FnOnce(String) -> std::result::Result<(), String> + Send,
    ) -> Result<SyncSetup> {
        credentials::check_available_async(self.credentials.clone()).await?;
        let outcome = tokio::select! {
            outcome = crate::oauth::flow::authorize_only(
                crate::models::Provider::Gmail,
                &google::SCOPES,
                self.oauth_redirects.clone(),
                open_url,
            ) => outcome?,
            () = self.oauth_cancel.notified() => {
                return Err(CoreError::Auth("sign-in cancelled".into()));
            }
        };
        let endpoints = lock(&self.sync_service().endpoints).clone();
        self.device_sync_signed_in(Google::signed_in(&endpoints, outcome)?)
            .await
    }

    async fn device_sync_signed_in(&self, google: Google) -> Result<SyncSetup> {
        let token = google.token(&self.oauth_redirects).await?;
        let vault = exchange::find_vault(&google.folder.list(&token).await?);
        let vault = match vault {
            Some(file) => {
                let bytes = google
                    .folder
                    .read(&token, &file.id)
                    .await?
                    .ok_or_else(exchange::changed_meanwhile)?;
                Some((VaultFile::parse(&bytes)?, file))
            }
            None => None,
        };
        if let Some(link) = self.sync_service().link() {
            let same = vault
                .as_ref()
                .is_some_and(|(vault, _)| vault.vault() == Some(link.keys.vault));
            // In the same account the data is deleted, which the next run
            // finds and tells.
            if !same && google.account != link.google.account {
                return Err(CoreError::Other(format!(
                    "the Google Drive of {} doesn't hold this device's sync data; sign in to {}",
                    google.account, link.google.account
                )));
            }
            self.renew_link(&link, google).await?;
            return Ok(SyncSetup::Resumed);
        }
        let setup = if vault.is_some() {
            SyncSetup::EnterPassword
        } else {
            SyncSetup::ChoosePassword
        };
        *self.sync_service().connection.lock().await = Some(Connection { google, vault });
        Ok(setup)
    }

    /// Keep syncing with a new sign-in to Google.
    async fn renew_link(&self, old: &Link, google: Google) -> Result<()> {
        let _run = self.sync_service().run_lock.lock().await;
        let account = google.account.clone();
        let link = Link {
            device: old.device,
            keys: old.keys.clone(),
            clock: Arc::clone(&old.clock),
            google,
        };
        credentials::store_async(
            self.credentials.clone(),
            0,
            Slot::DeviceSync,
            link.stored()?,
        )
        .await?;
        *lock(&self.sync_service().link) = Some(Arc::new(link));
        lock(&self.sync_service().status).account = Some(account);
        self.set_sync_state(DeviceSyncState::Idle);
        self.sync_service().wake.notify_one();
        Ok(())
    }

    /// The Google account the user signed in to, while it waits for the sync
    /// password.
    pub async fn device_sync_connected_account(&self) -> Option<String> {
        let connection = self.sync_service().connection.lock().await;
        Some(connection.as_ref()?.google.account.clone())
    }

    /// Forget a sign-in that never got its sync password.
    pub async fn device_sync_forget_connection(&self) {
        *self.sync_service().connection.lock().await = None;
    }

    /// Start syncing with the Drive signed in to by
    /// [`Core::device_sync_connect`]. `password` opens the sync data there,
    /// or protects it from now on when there's none. Returns `false` when it
    /// isn't the password of what's there: the user tries again.
    pub async fn device_sync_turn_on(&self, password: String) -> Result<bool> {
        let mut waiting = self.sync_service().connection.lock().await;
        let connection = waiting
            .as_ref()
            .ok_or_else(|| CoreError::Other("sign in to Google first".into()))?;
        let google = &connection.google;
        let (keys, file, joined) = match &connection.vault {
            Some((vault, file)) => {
                let vault = vault.clone();
                let Some(keys) = derive(move || vault.open(&password)).await? else {
                    return Ok(false);
                };
                (keys, file.clone(), true)
            }
            None => {
                let keys = Keys::random();
                let vault = {
                    let keys = keys.clone();
                    derive(move || VaultFile::seal(&keys, &checked(password)?)).await?
                };
                let token = google.token(&self.oauth_redirects).await?;
                let file = exchange::create_vault(&google.folder, &token, &vault).await?;
                (keys, file, false)
            }
        };
        let device = Keys::random().vault;
        let endpoints = lock(&self.sync_service().endpoints).clone();
        let link = Link {
            device,
            keys,
            clock: Arc::new(Clock::new(device, (0, 0))),
            google: Google::new(&endpoints, google.account.clone(), google.sign_in.clone())?,
        };
        let run = self.sync_service().run_lock.lock().await;
        credentials::store_async(
            self.credentials.clone(),
            0,
            Slot::DeviceSync,
            link.stored()?,
        )
        .await?;
        let account = link.google.account.clone();
        {
            let account = account.clone();
            let state = DriveState::new(file.id, file.md5);
            self.db
                .write(move |conn| {
                    let tx = conn.transaction()?;
                    store::create_row(&tx, &account, &state, joined, now_ms())?;
                    tx.commit()?;
                    Ok(())
                })
                .await?;
        }
        *lock(&self.sync_service().link) = Some(Arc::new(link));
        *lock(&self.sync_service().status) = DeviceSyncStatus {
            state: DeviceSyncState::Idle,
            account: Some(account),
            ..DeviceSyncStatus::default()
        };
        *waiting = None;
        drop(waiting);
        drop(run);
        self.refresh_sync_devices().await;
        self.sync_service().wake.notify_one();
        Ok(true)
    }

    /// Delete the sync data the Drive signed in to holds, whose password the
    /// user lost, to start over. The devices that sync with it stop, and
    /// keep their own data.
    pub async fn device_sync_start_over(&self) -> Result<()> {
        let mut waiting = self.sync_service().connection.lock().await;
        let connection = waiting
            .as_mut()
            .ok_or_else(|| CoreError::Other("sign in to Google first".into()))?;
        let token = connection.google.token(&self.oauth_redirects).await?;
        exchange::delete_all(&connection.google.folder, &token).await?;
        connection.vault = None;
        Ok(())
    }

    /// Protect the sync data with another password. The devices that sync
    /// already go on without asking for it.
    pub async fn device_sync_set_password(&self, password: String) -> Result<()> {
        let _run = self.sync_service().run_lock.lock().await;
        let link = self.sync_service().require_link()?;
        let keys = link.keys.clone();
        let vault = derive(move || VaultFile::seal(&keys, &checked(password)?)).await?;
        let mut state = self
            .db
            .read(|conn| Ok(store::load_row(conn)?.and_then(|row| row.state)))
            .await?
            .ok_or_else(|| CoreError::Other("sync is off on this device".into()))?;
        let token = link.google.token(&self.oauth_redirects).await?;
        let file = link
            .google
            .folder
            .replace(&token, &state.vault_file, vault.to_bytes()?)
            .await?
            .ok_or_else(exchange::changed_meanwhile)?;
        state.vault_md5 = file.md5;
        self.db
            .write(move |conn| store::set_state(conn, &state))
            .await
    }

    /// Take another device off the list: it stops syncing the next time it
    /// looks, and keeps its own data. What it knew stays for the others.
    pub async fn device_sync_remove_device(&self, device_id: String) -> Result<()> {
        let link = self.sync_service().require_link()?;
        let id = unhex(&device_id)
            .filter(|id| *id != link.device)
            .ok_or_else(|| CoreError::Other("invalid device id".into()))?;
        // Its last changes come first.
        self.device_sync_through().await?;
        let clock = Arc::clone(&link.clock);
        self.db
            .write(move |conn| store::delete_record(conn, &id, collections::DEVICE, &clock))
            .await?;
        self.device_sync_through().await
    }

    /// Run one sync, which must get through.
    async fn device_sync_through(&self) -> Result<()> {
        if self.run_device_sync(true).await? {
            return Ok(());
        }
        Err(match self.device_sync_status().state {
            DeviceSyncState::Error(message) => CoreError::Other(message),
            DeviceSyncState::SignInNeeded => CoreError::NeedsReauth,
            _ => CoreError::Other("sync is off on this device".into()),
        })
    }

    /// Sync passwords and sign-ins, or stop, on every device: the setting
    /// syncs too. Off, their records go from Drive; on, each device reads
    /// its credential store again and shares them.
    pub async fn device_sync_set_sign_ins(&self, on: bool) -> Result<()> {
        let was = self
            .update_settings(move |settings| std::mem::replace(&mut settings.sync_sign_ins, on))
            .await?;
        if was == on {
            return Ok(());
        }
        if on {
            self.db
                .write(|conn| {
                    crate::db::repo::sign_ins::recheck_all(conn)?;
                    crate::db::repo::app_keys::offer_again(conn)
                })
                .await?;
        }
        self.device_sync_now();
        Ok(())
    }

    /// Stop syncing on this device. The app's data stays here, and the sync
    /// data stays in Drive for the other devices, or to set this one up
    /// again.
    pub async fn device_sync_turn_off(&self) -> Result<()> {
        // The keys go too: a store that can't change now, such as a locked
        // keyring, leaves everything as it is.
        credentials::check_available_async(self.credentials.clone()).await?;
        self.device_sync_leave_for_reset().await
    }

    /// Stop syncing before this device's data is deleted, so nothing deleted
    /// here reaches the other devices.
    pub(crate) async fn device_sync_leave_for_reset(&self) -> Result<()> {
        if let Some(link) = self.sync_service().link() {
            // Its last changes go up first.
            let last = self.run_device_sync(true).await;
            if matches!(last, Ok(true))
                && let Err(error) = self.say_goodbye(&link).await
            {
                // The other devices can still take this one off the list.
                tracing::warn!(%error, "could not take this device off the sync list");
            }
        }
        self.drop_sync_state(DeviceSyncState::Off).await
    }

    /// Take this device off the list: the last version of its file says so,
    /// and the next device that reads it cleans up after it.
    async fn say_goodbye(&self, link: &Link) -> Result<()> {
        let _run = self.sync_service().run_lock.lock().await;
        let (device, clock) = (link.device, Arc::clone(&link.clock));
        let mut run = self
            .db
            .write(move |conn| {
                store::delete_record(conn, &device, collections::DEVICE, &clock)?;
                let state = store::load_row(conn)?
                    .and_then(|row| row.state)
                    .ok_or_else(|| CoreError::Other("sync is off on this device".into()))?;
                RunStore::load(conn, state, clock)
            })
            .await?;
        run.commit();
        let token = link.google.token(&self.oauth_redirects).await?;
        exchange::upload(link, &token, &mut run).await
    }

    /// Delete the sync data from Drive, for every device. Each keeps its own
    /// data and stops syncing.
    pub async fn device_sync_delete_everywhere(&self) -> Result<()> {
        self.credentials.ask_again();
        let link = self.sync_service().require_link()?;
        let _run = self.sync_service().run_lock.lock().await;
        let token = link.google.token(&self.oauth_redirects).await?;
        exchange::delete_all(&link.google.folder, &token).await?;
        self.drop_sync_state_locked(DeviceSyncState::Off).await
    }
}

fn checked(password: String) -> Result<String> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(CoreError::Other("the sync password is too short".into()));
    }
    Ok(password)
}

/// Scheduled mail that waited for Flectar's sync service to say which device
/// sends it goes out from this one, at its time.
fn release_shared_sends(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE pending_actions
         SET not_before = (SELECT s.send_at FROM synced_sends s WHERE s.action_id = pending_actions.id)
         WHERE kind = 'send' AND state = 'pending'
           AND id IN (SELECT action_id FROM synced_sends
                      WHERE state = 'scheduled' AND shadow_id IS NULL);
         UPDATE pending_actions SET state = 'cancelled'
         WHERE kind = 'send' AND state = 'pending'
           AND id IN (SELECT action_id FROM synced_sends WHERE shadow_id IS NOT NULL);
         DELETE FROM synced_sends;
         DELETE FROM synced_send_files_gone;",
    )?;
    Ok(())
}
