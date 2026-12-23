//! Devices that sync through a stand-in for Google: its sign-in service and
//! the app's hidden folder in Drive.

use super::collections;
use super::google::{Endpoints, Google};
use super::*;
use crate::accounts::credentials::CredentialStore;
use crate::config::Paths;
use crate::db::{repo, testutil};
use crate::models::{Snippet, TimeFormat};
use crate::oauth::flow::OAuthOutcome;
use std::collections::{BTreeSet, HashMap};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const PASSWORD: &str = "correct horse battery";
const GOOGLE_ACCOUNT: &str = "ana@exemplo.example";

#[derive(Default)]
struct Memory(Mutex<HashMap<(i64, Slot), String>>);

impl CredentialStore for Memory {
    fn store(&self, account_id: i64, slot: Slot, secret: &str) -> Result<()> {
        lock(&self.0).insert((account_id, slot), secret.into());
        Ok(())
    }

    fn load(&self, account_id: i64, slot: Slot) -> Result<String> {
        lock(&self.0)
            .get(&(account_id, slot))
            .cloned()
            .ok_or_else(|| CoreError::Auth("no stored credential".into()))
    }

    fn delete(&self, account_id: i64, slot: Slot) -> Result<()> {
        lock(&self.0).remove(&(account_id, slot));
        Ok(())
    }

    fn delete_all(&self, account_id: i64) -> Result<()> {
        lock(&self.0).retain(|(owner, _), _| *owner != account_id);
        Ok(())
    }
}

struct Stored {
    name: String,
    content: Vec<u8>,
    created: u64,
}

/// What Google holds: the folder's files, and the sign-ins it takes.
#[derive(Default)]
struct State {
    files: BTreeMap<String, Stored>,
    refresh_tokens: BTreeSet<String>,
    access_tokens: BTreeSet<String>,
    issued: u64,
    /// The writes it answered, to see when a run uploads nothing.
    writes: usize,
}

#[derive(Clone)]
struct Drive {
    origin: String,
    state: Arc<Mutex<State>>,
}

impl Drive {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let drive = Self {
            origin: format!("http://{}/", listener.local_addr().unwrap()),
            state: Arc::default(),
        };
        let served = drive.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let served = served.clone();
                tokio::spawn(async move { served.answer(stream).await });
            }
        });
        drive
    }

    async fn answer(&self, stream: tokio::net::TcpStream) {
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let mut headers = HashMap::new();
        loop {
            let mut header = String::new();
            stream.read_line(&mut header).await.unwrap();
            if header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let length = headers
            .get("content-length")
            .map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let (status, answer) = self.serve(&method, &target, &headers, &body);
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            answer.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&answer).await.unwrap();
        stream.flush().await.unwrap();
    }

    fn serve(
        &self,
        method: &str,
        target: &str,
        headers: &HashMap<String, String>,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut state = lock(&self.state);
        let state = &mut *state;
        let path = target.split('?').next().unwrap_or_default();
        if path == "/token" {
            let form: HashMap<String, String> =
                url::form_urlencoded::parse(body).into_owned().collect();
            if !state.refresh_tokens.contains(&form["refresh_token"]) {
                return (400, br#"{"error":"invalid_grant"}"#.to_vec());
            }
            state.issued += 1;
            let access = format!("access-{}", state.issued);
            state.access_tokens.insert(access.clone());
            return json(&serde_json::json!({"access_token": access, "expires_in": 3600}));
        }
        let signed_in = headers
            .get("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| state.access_tokens.contains(token));
        if !signed_in {
            return (401, b"{}".to_vec());
        }
        let about = |id: &str, file: &Stored| {
            serde_json::json!({
                "id": id,
                "name": file.name,
                "md5Checksum": format!("{:x?}", ring::digest::digest(&ring::digest::SHA256, &file.content).as_ref()),
                "createdTime": format!("{:012}", file.created),
            })
        };
        let id = path.rsplit('/').next().unwrap_or_default();
        match (method, path) {
            ("GET", "/drive/v3/files") => {
                assert!(target.contains("spaces=appDataFolder"), "{target}");
                let files: Vec<_> = state
                    .files
                    .iter()
                    .map(|(id, file)| about(id, file))
                    .collect();
                json(&serde_json::json!({"files": files}))
            }
            ("POST", "/upload/drive/v3/files") => {
                state.writes += 1;
                let boundary = headers["content-type"].split("boundary=").nth(1).unwrap();
                let (name, content) = parts(body, boundary);
                state.issued += 1;
                let (id, created) = (format!("file-{}", state.issued), state.issued);
                let file = Stored {
                    name,
                    content,
                    created,
                };
                let answer = json(&about(&id, &file));
                state.files.insert(id, file);
                answer
            }
            _ if !state.files.contains_key(id) => (404, b"{}".to_vec()),
            ("GET", _) if target.contains("alt=media") => (200, state.files[id].content.clone()),
            ("GET", _) => json(&about(id, &state.files[id])),
            ("PATCH", _) => {
                state.writes += 1;
                state.files.get_mut(id).unwrap().content = body.to_vec();
                json(&about(id, &state.files[id]))
            }
            ("DELETE", _) => {
                state.files.remove(id);
                (204, Vec::new())
            }
            _ => (400, b"{}".to_vec()),
        }
    }

    /// The user signs in to Google in the browser.
    fn sign_in(&self) -> Google {
        let mut state = lock(&self.state);
        state.issued += 1;
        let refresh = format!("refresh-{}", state.issued);
        let access = format!("access-{}", state.issued);
        state.refresh_tokens.insert(refresh.clone());
        state.access_tokens.insert(access.clone());
        Google::signed_in(
            &self.endpoints(),
            OAuthOutcome {
                email: GOOGLE_ACCOUNT.into(),
                display_name: None,
                avatar_url: None,
                microsoft_tenant: None,
                access_token: access,
                expires_in: Some(3600),
                refresh_token: Some(refresh),
                client_id: "client".into(),
                client_secret: None,
            },
        )
        .unwrap()
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints {
            api: self.origin.clone(),
            token: format!("{}token", self.origin),
        }
    }

    fn names(&self) -> Vec<String> {
        lock(&self.state)
            .files
            .values()
            .map(|file| file.name.clone())
            .collect()
    }

    fn device_files(&self) -> usize {
        self.names()
            .iter()
            .filter(|name| name.starts_with("device-"))
            .count()
    }
}

fn json(value: &serde_json::Value) -> (u16, Vec<u8>) {
    (200, value.to_string().into_bytes())
}

/// The name and the content of a multipart upload.
fn parts(body: &[u8], boundary: &str) -> (String, Vec<u8>) {
    let find = |from: usize, needle: &[u8]| {
        from + body[from..]
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap()
    };
    let about = find(0, b"\r\n\r\n") + 4;
    let end = find(about, b"\r\n--");
    let about: serde_json::Value = serde_json::from_slice(&body[about..end]).unwrap();
    assert_eq!(about["parents"][0], "appDataFolder");
    let content = find(end, b"\r\n\r\n") + 4;
    let end = find(content, format!("\r\n--{boundary}--").as_bytes());
    (
        about["name"].as_str().unwrap().to_owned(),
        body[content..end].to_vec(),
    )
}

/// One of the user's devices.
struct Device {
    core: Core,
    credentials: Arc<Memory>,
    drive: Drive,
    _dir: tempfile::TempDir,
}

impl Device {
    async fn new(drive: &Drive, name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let credentials = Arc::new(Memory::default());
        let core =
            Core::start_mail_ui_with_credentials(Paths::for_tests(dir.path()), credentials.clone())
                .await
                .unwrap();
        *lock(&core.device_sync.endpoints) = drive.endpoints();
        core.describe_device(DeviceDescription {
            name: name.into(),
            platform: "linux".into(),
        });
        Self {
            core,
            credentials,
            drive: drive.clone(),
            _dir: dir,
        }
    }

    async fn connect(&self) -> SyncSetup {
        self.core
            .device_sync_signed_in(self.drive.sign_in())
            .await
            .unwrap()
    }

    /// Connect to the Drive and turn sync on.
    async fn join(&self) {
        self.connect().await;
        assert!(
            self.core
                .device_sync_turn_on(PASSWORD.into())
                .await
                .unwrap()
        );
        self.sync().await;
        // What only this device had goes up with the next run.
        self.sync().await;
    }

    async fn sync(&self) {
        let through = self.core.device_sync_run().await.unwrap();
        assert!(through, "{:?}", self.core.device_sync_status().state);
    }

    async fn state(&self) -> DeviceSyncState {
        self.core.device_sync_status().state
    }

    async fn template(&self, name: &str) -> Snippet {
        self.core
            .save_snippet(None, name.into(), None, None, format!("Text of {name}"))
            .await
            .unwrap()
    }

    async fn templates(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .core
            .list_snippets()
            .await
            .unwrap()
            .into_iter()
            .map(|snippet| snippet.name)
            .collect();
        names.sort();
        names
    }

    async fn account(&self, email: &'static str, password: &str) -> i64 {
        let id = self
            .core
            .db
            .write(move |conn| {
                repo::accounts::insert(
                    conn,
                    &repo::accounts::NewAccount {
                        email,
                        display_name: None,
                        avatar_url: None,
                        provider: crate::models::Provider::Generic,
                        auth_kind: crate::models::AuthKind::Password,
                        mail_protocol: crate::models::MailProtocol::Imap,
                        username: email,
                        jmap_url: "",
                        jmap_account_id: None,
                        ews_url: "",
                        incoming_host: "127.0.0.1",
                        incoming_port: 9,
                        smtp_host: "127.0.0.1",
                        smtp_port: 9,
                    },
                    &testutil::account_settings(),
                )
            })
            .await
            .unwrap();
        self.credentials
            .store(id, Slot::Password, password)
            .unwrap();
        id
    }

    async fn accounts(&self) -> Vec<String> {
        self.core
            .list_accounts()
            .await
            .unwrap()
            .into_iter()
            .map(|account| account.email)
            .collect()
    }

    /// Every record this device knows.
    async fn records(&self) -> Vec<Entry> {
        self.core
            .db
            .read(|conn| store::load_mirror(conn))
            .await
            .unwrap()
            .into_values()
            .filter_map(|version| version.content.into_entry())
            .collect()
    }
}

#[tokio::test]
async fn a_second_device_gets_the_accounts_passwords_and_templates() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.account("ana@correio.example", "mail-password").await;
    laptop.template("Greeting").await;
    assert_eq!(laptop.connect().await, SyncSetup::ChoosePassword);
    assert_eq!(
        laptop.core.device_sync_connected_account().await.as_deref(),
        Some(GOOGLE_ACCOUNT)
    );
    // Too short to protect anything.
    assert!(
        laptop
            .core
            .device_sync_turn_on("short".into())
            .await
            .is_err()
    );
    laptop.join().await;
    assert_eq!(laptop.state().await, DeviceSyncState::Idle);

    let desktop = Device::new(&drive, "Desktop").await;
    desktop.template("Farewell").await;
    assert_eq!(desktop.connect().await, SyncSetup::EnterPassword);
    assert!(
        !desktop
            .core
            .device_sync_turn_on("not the password".into())
            .await
            .unwrap()
    );
    assert_eq!(desktop.state().await, DeviceSyncState::Off);
    assert!(
        desktop
            .core
            .device_sync_turn_on(PASSWORD.into())
            .await
            .unwrap()
    );
    desktop.sync().await;
    assert_eq!(desktop.accounts().await, ["ana@correio.example"]);
    assert_eq!(desktop.templates().await, ["Farewell", "Greeting"]);
    let account = desktop.core.list_accounts().await.unwrap()[0].id;
    assert_eq!(
        desktop.credentials.load(account, Slot::Password).unwrap(),
        "mail-password"
    );

    // What the second device had reaches the first.
    desktop.sync().await;
    laptop.sync().await;
    assert_eq!(laptop.templates().await, ["Farewell", "Greeting"]);
    let devices = laptop.core.device_sync_status().devices;
    let named: Vec<_> = devices
        .iter()
        .map(|device| (device.name.as_str(), device.this_device))
        .collect();
    assert_eq!(named, [("Laptop", true), ("Desktop", false)]);

    // Google holds one vault and one file for each device, and can read
    // neither who writes nor what.
    assert_eq!(drive.device_files(), 2);
    assert_eq!(drive.names().len(), 3);
    for file in lock(&drive.state).files.values() {
        let text = String::from_utf8_lossy(&file.content);
        for secret in ["correio", "mail-password", "Greeting", "Laptop", PASSWORD] {
            assert!(!text.contains(secret), "{secret} in {}", file.name);
        }
    }
}

#[tokio::test]
async fn nothing_about_messages_is_ever_uploaded() {
    let drive = Drive::start().await;
    let device = Device::new(&drive, "Laptop").await;
    let account = device.account("ana@correio.example", "mail-password").await;
    device.template("Greeting").await;
    device
        .core
        .db
        .write(move |conn| {
            let folder = repo::folders::by_role(conn, account, crate::models::roles::INBOX)?;
            let folder = match folder {
                Some(folder) => folder.id,
                None => {
                    conn.execute(
                        "INSERT INTO folders (account_id, path, role) VALUES (?1, 'INBOX', 'inbox')",
                        [account],
                    )?;
                    conn.last_insert_rowid()
                }
            };
            conn.execute(
                "INSERT INTO threads (id, account_id, subject_norm, last_message_at)
                 VALUES (70, ?1, 'Segredo do contrato', 1)",
                [account],
            )?;
            conn.execute(
                "INSERT INTO messages (id, account_id, folder_id, thread_id, message_id, subject,
                                       from_addr, date, is_read, is_draft)
                 VALUES (71, ?1, ?2, 70, 'contrato@correio.example', 'Segredo do contrato',
                         'bia@outra.example', 1, 1, 0)",
                [account, folder],
            )?;
            repo::snoozes::set(conn, 70, account, i64::MAX, Some(folder))?;
            repo::reply_reminders::set(conn, account, "contrato@correio.example", i64::MAX)?;
            repo::actions::enqueue(
                conn,
                account,
                "send",
                Some(71),
                Some(70),
                &serde_json::json!({"draftId": 71, "scheduled": true}),
                Some(i64::MAX - 1),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    device.join().await;

    let records = device.records().await;
    let kinds: BTreeSet<&str> = records
        .iter()
        .map(|entry| entry.collection.as_str())
        .collect();
    let allowed = BTreeSet::from([
        collections::PREF,
        collections::ACCOUNT,
        collections::SIGNATURE,
        collections::DEVICE,
        collections::TEMPLATE,
        collections::SIGN_IN,
        collections::BLOCK,
        collections::APP_KEYS,
    ]);
    assert!(kinds.is_subset(&allowed), "{kinds:?}");
    assert!(kinds.contains(collections::ACCOUNT) && kinds.contains(collections::TEMPLATE));
    for entry in &records {
        let body = entry.body.to_string();
        for part in ["Segredo do contrato", "contrato@", "bia@outra"] {
            assert!(!body.contains(part), "{part} in {}", entry.collection);
        }
    }
}

#[tokio::test]
async fn changes_travel_both_ways_and_an_idle_device_uploads_nothing() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.join().await;
    let desktop = Device::new(&drive, "Desktop").await;
    desktop.join().await;
    laptop.sync().await;

    // Each changes something else before they sync.
    let greeting = laptop.template("Greeting").await;
    desktop.template("Farewell").await;
    desktop
        .core
        .update_settings(|settings| settings.time_format = TimeFormat::TwentyFourHour)
        .await
        .unwrap();
    laptop.sync().await;
    desktop.sync().await;
    laptop.sync().await;
    for device in [&laptop, &desktop] {
        assert_eq!(device.templates().await, ["Farewell", "Greeting"]);
        assert_eq!(
            device.core.get_settings().await.unwrap().time_format,
            TimeFormat::TwentyFourHour
        );
    }

    // Deleted here, deleted there.
    laptop.core.delete_snippet(greeting.id).await.unwrap();
    laptop.sync().await;
    desktop.sync().await;
    assert_eq!(desktop.templates().await, ["Farewell"]);

    // With nothing new, nothing is written.
    laptop.sync().await;
    desktop.sync().await;
    let writes = lock(&drive.state).writes;
    laptop.sync().await;
    desktop.sync().await;
    laptop.sync().await;
    assert_eq!(lock(&drive.state).writes, writes);
}

#[tokio::test]
async fn a_removed_device_stops_and_keeps_its_data() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.template("Greeting").await;
    laptop.join().await;
    let phone = Device::new(&drive, "Phone").await;
    phone.join().await;
    phone.template("From the phone").await;
    phone.sync().await;
    laptop.sync().await;

    let id = laptop
        .core
        .device_sync_status()
        .devices
        .into_iter()
        .find(|device| !device.this_device)
        .unwrap()
        .id;
    laptop.core.device_sync_remove_device(id).await.unwrap();
    assert_eq!(drive.device_files(), 1);
    assert_eq!(laptop.core.device_sync_status().devices.len(), 1);

    phone.template("Too late").await;
    assert!(!phone.core.device_sync_run().await.unwrap());
    assert_eq!(phone.state().await, DeviceSyncState::Removed);
    assert_eq!(phone.templates().await.len(), 3);
    assert!(phone.credentials.load(0, Slot::DeviceSync).is_err());
    // What it shared before stays; what it did after doesn't arrive.
    laptop.sync().await;
    assert_eq!(laptop.templates().await, ["From the phone", "Greeting"]);

    // It may join again, as a new device.
    phone.join().await;
    laptop.sync().await;
    assert_eq!(laptop.templates().await.len(), 3);
    assert_eq!(laptop.core.device_sync_status().devices.len(), 2);
}

#[tokio::test]
async fn turning_off_keeps_the_sync_data_for_the_next_device() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.template("Greeting").await;
    laptop.join().await;
    laptop.core.device_sync_turn_off().await.unwrap();
    assert_eq!(laptop.state().await, DeviceSyncState::Off);
    assert_eq!(laptop.templates().await, ["Greeting"]);

    // The only copy outlives the device that made it.
    let desktop = Device::new(&drive, "Desktop").await;
    assert_eq!(desktop.connect().await, SyncSetup::EnterPassword);
    desktop.join().await;
    assert_eq!(desktop.templates().await, ["Greeting"]);
    assert_eq!(desktop.core.device_sync_status().devices.len(), 1);
    // The file of the device that left goes once its content is taken over.
    assert_eq!(drive.device_files(), 1);
}

#[tokio::test]
async fn deleting_sync_stops_every_device_and_leaves_their_data() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.template("Greeting").await;
    laptop.join().await;
    let desktop = Device::new(&drive, "Desktop").await;
    desktop.join().await;

    laptop.core.device_sync_delete_everywhere().await.unwrap();
    assert!(drive.names().is_empty());
    assert_eq!(laptop.state().await, DeviceSyncState::Off);
    assert!(!desktop.core.device_sync_run().await.unwrap());
    assert_eq!(desktop.state().await, DeviceSyncState::Deleted);
    for device in [&laptop, &desktop] {
        assert_eq!(device.templates().await, ["Greeting"]);
    }
}

#[tokio::test]
async fn signing_in_again_after_sync_was_deleted_tells_of_it() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.join().await;
    let desktop = Device::new(&drive, "Desktop").await;
    desktop.join().await;
    laptop.core.device_sync_delete_everywhere().await.unwrap();
    {
        let mut state = lock(&drive.state);
        state.access_tokens.clear();
        state.refresh_tokens.clear();
    }
    assert!(!desktop.core.device_sync_run().await.unwrap());
    assert_eq!(desktop.state().await, DeviceSyncState::SignInNeeded);

    assert_eq!(desktop.connect().await, SyncSetup::Resumed);
    assert!(!desktop.core.device_sync_run().await.unwrap());
    assert_eq!(desktop.state().await, DeviceSyncState::Deleted);
    assert_eq!(desktop.connect().await, SyncSetup::ChoosePassword);
}

#[tokio::test]
async fn the_password_changes_and_a_lost_one_starts_over() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.join().await;
    let desktop = Device::new(&drive, "Desktop").await;
    desktop.join().await;
    let new = "another long password";
    laptop
        .core
        .device_sync_set_password(new.into())
        .await
        .unwrap();
    // The devices that sync go on; a new one needs the new password.
    desktop.sync().await;
    laptop.sync().await;
    let phone = Device::new(&drive, "Phone").await;
    phone.connect().await;
    assert!(
        !phone
            .core
            .device_sync_turn_on(PASSWORD.into())
            .await
            .unwrap()
    );
    assert!(phone.core.device_sync_turn_on(new.into()).await.unwrap());

    // Nobody remembers it: the data goes, and the others stop.
    let tablet = Device::new(&drive, "Tablet").await;
    assert_eq!(tablet.connect().await, SyncSetup::EnterPassword);
    tablet.core.device_sync_start_over().await.unwrap();
    assert!(
        tablet
            .core
            .device_sync_turn_on(PASSWORD.into())
            .await
            .unwrap()
    );
    tablet.sync().await;
    assert!(!laptop.core.device_sync_run().await.unwrap());
    assert_eq!(laptop.state().await, DeviceSyncState::Deleted);
}

#[tokio::test]
async fn a_sign_in_google_ends_waits_for_the_user() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.join().await;
    // An access token that ran out is renewed without a word.
    lock(&drive.state).access_tokens.clear();
    laptop.sync().await;

    {
        let mut state = lock(&drive.state);
        state.access_tokens.clear();
        state.refresh_tokens.clear();
    }
    laptop.template("Greeting").await;
    assert!(!laptop.core.device_sync_run().await.unwrap());
    assert_eq!(laptop.state().await, DeviceSyncState::SignInNeeded);

    // Another account's Drive isn't this device's.
    let other = Drive::start().await;
    let mut someone_else = other.sign_in();
    someone_else.account = "someone.else@example.com".into();
    let error = laptop
        .core
        .device_sync_signed_in(someone_else)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("doesn't hold"), "{error}");

    assert_eq!(laptop.connect().await, SyncSetup::Resumed);
    laptop.sync().await;
    let desktop = Device::new(&drive, "Desktop").await;
    desktop.join().await;
    assert_eq!(desktop.templates().await, ["Greeting"]);
}

#[tokio::test]
async fn sync_goes_on_after_a_restart() {
    let drive = Drive::start().await;
    let laptop = Device::new(&drive, "Laptop").await;
    laptop.join().await;
    // As a start finds it.
    *lock(&laptop.core.device_sync.link) = None;
    *lock(&laptop.core.device_sync.status) = DeviceSyncStatus::default();
    laptop.core.resume_device_sync().await.unwrap();
    let status = laptop.core.device_sync_status();
    assert_eq!(status.state, DeviceSyncState::Idle);
    assert_eq!(status.account.as_deref(), Some(GOOGLE_ACCOUNT));
    assert!(status.last_synced_at.is_some());
    laptop.template("Greeting").await;
    laptop.sync().await;

    // Without its keys, sync is off, and nothing else changes.
    laptop.credentials.delete(0, Slot::DeviceSync).unwrap();
    laptop.core.resume_device_sync().await.unwrap();
    assert_eq!(laptop.state().await, DeviceSyncState::Off);
    assert_eq!(laptop.templates().await, ["Greeting"]);
}

#[tokio::test]
async fn what_flectars_own_service_left_goes_and_its_scheduled_mail_still_goes_out() {
    let drive = Drive::start().await;
    let device = Device::new(&drive, "Laptop").await;
    let account = device.account("ana@correio.example", "mail-password").await;
    device
        .core
        .db
        .write(move |conn| {
            conn.execute(
                "INSERT INTO device_sync (id, server_url, chain, created_at)
                 VALUES (1, 'https://sync.example', '[]', 1)",
                [],
            )?;
            // Another device's message, kept here as a draft to send.
            conn.execute(
                "INSERT INTO threads (id, account_id, subject_norm, last_message_at)
                 VALUES (8, ?1, 'later', 1)",
                [account],
            )?;
            conn.execute(
                "INSERT INTO messages (id, account_id, thread_id, message_id, subject, from_addr,
                                       date, is_read, is_draft)
                 VALUES (9, ?1, 8, 'later@correio.example', 'Later', 'ana@correio.example',
                         1, 1, 1)",
                [account],
            )?;
            for (id, sync_id, shadow) in [(1, "a", None), (2, "b", Some(9))] {
                let sync_id = sync_id.repeat(32);
                conn.execute(
                    "INSERT INTO pending_actions (id, account_id, kind, payload, state, not_before, created_at)
                     VALUES (?1, ?2, 'send', '{}', 'pending', ?3, 1)",
                    rusqlite::params![id, account, i64::MAX],
                )?;
                conn.execute(
                    "INSERT INTO synced_sends (sync_id, account_id, message_id, send_at, origin,
                                               state, action_id, shadow_id, updated_at)
                     VALUES (?1, ?2, 'later@correio.example', 5000, 'cc', 'scheduled', ?3, ?4, 1)",
                    rusqlite::params![sync_id, account, id, shadow],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    device.core.resume_device_sync().await.unwrap();
    assert_eq!(device.state().await, DeviceSyncState::Off);
    let sends: Vec<(i64, String, i64)> = device
        .core
        .db
        .read(|conn| {
            assert!(store::load_row(conn)?.is_none());
            Ok(conn
                .prepare("SELECT id, state, not_before FROM pending_actions ORDER BY id")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?)
        })
        .await
        .unwrap();
    assert_eq!(sends[0], (1, "pending".into(), 5000));
    assert_eq!(sends[1].1, "cancelled");
}

#[test]
fn failed_runs_wait_longer_each_time_up_to_a_quarter_of_an_hour() {
    let waits: Vec<u64> = (0..8)
        .map(|failures| retry_backoff(failures).as_secs())
        .collect();
    assert_eq!(waits, [0, 30, 60, 120, 240, 480, 900, 900]);
}
