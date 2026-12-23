//! One exchange of records with the sync folder: read the files of the
//! devices that changed, merge them, and write this device's own.

use super::Link;
use super::drive::{File, Folder};
use super::record::{Content, Entry, RecordId, Stamp, Version, hex, unhex};
use super::store::RunStore;
use super::vault::VaultFile;
use crate::Core;
use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const VAULT_NAME: &str = "vault.json";
const DEVICE_PREFIX: &str = "device-";

fn device_file_name(device: &RecordId) -> String {
    format!("{DEVICE_PREFIX}{}", hex(device))
}

fn device_of(file: &File) -> Option<RecordId> {
    unhex(file.name.strip_prefix(DEVICE_PREFIX)?)
}

/// How an exchange ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Done,
    /// Another device took this one off the list.
    Removed,
    /// The sync data is gone, or was started over.
    Deleted,
}

/// Something in the folder changed between two looks: the next run sees it.
pub(super) fn changed_meanwhile() -> CoreError {
    CoreError::Network("the sync data in Google Drive changed meanwhile; try again".into())
}

/// The vault among `files`. Two devices that both started at once made two:
/// the first counts, for both.
pub(super) fn find_vault(files: &[File]) -> Option<File> {
    files
        .iter()
        .filter(|file| file.name == VAULT_NAME)
        .min_by(|a, b| (&a.created, &a.id).cmp(&(&b.created, &b.id)))
        .cloned()
}

/// Put a new vault in a folder that has none.
pub(super) async fn create_vault(folder: &Folder, token: &str, vault: &VaultFile) -> Result<File> {
    let before = folder.list(token).await?;
    if find_vault(&before).is_some() {
        return Err(CoreError::Other(
            "another device just turned sync on; sign in to Google again".into(),
        ));
    }
    // Files whose vault is gone open no more.
    for file in &before {
        folder.delete(token, &file.id).await?;
    }
    let made = folder.create(token, VAULT_NAME, &vault.to_bytes()?).await?;
    if find_vault(&folder.list(token).await?).is_some_and(|first| first.id != made.id) {
        folder.delete(token, &made.id).await?;
        return Err(CoreError::Other(
            "another device just turned sync on; sign in to Google again".into(),
        ));
    }
    Ok(made)
}

/// Delete everything in the folder. The vault goes first: without it the
/// other devices stop, whatever else is left.
pub(super) async fn delete_all(folder: &Folder, token: &str) -> Result<()> {
    let mut files = folder.list(token).await?;
    files.sort_by_key(|file| file.name != VAULT_NAME);
    for file in files {
        folder.delete(token, &file.id).await?;
    }
    Ok(())
}

/// A record as a device's file holds it.
#[derive(Serialize, Deserialize)]
struct FileRecord {
    id: String,
    stamp: Stamp,
    collection: String,
    /// Without them, the record was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schema: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<Value>,
}

/// What a device's file holds: every record it knows.
#[derive(Serialize, Deserialize)]
struct DeviceFile {
    records: Vec<FileRecord>,
}

impl DeviceFile {
    fn of(mirror: &BTreeMap<RecordId, Version>) -> Self {
        Self {
            records: mirror
                .iter()
                .map(|(id, version)| {
                    let entry = version.content.entry();
                    FileRecord {
                        id: hex(id),
                        stamp: version.stamp,
                        collection: version.content.collection().to_owned(),
                        schema: entry.map(|entry| entry.schema),
                        body: entry.map(|entry| entry.body.clone()),
                    }
                })
                .collect(),
        }
    }

    fn versions(self) -> impl Iterator<Item = (RecordId, Version)> {
        self.records.into_iter().filter_map(|record| {
            let content = match (record.schema, record.body) {
                (Some(schema), Some(body)) => Content::Entry(Entry {
                    collection: record.collection,
                    schema,
                    body,
                }),
                _ => Content::Deleted {
                    collection: record.collection,
                },
            };
            Some((
                unhex(&record.id)?,
                Version {
                    stamp: record.stamp,
                    content,
                },
            ))
        })
    }
}

/// Whether a device took itself off the list, or another one did.
fn has_left(run: &RunStore, device: &RecordId) -> bool {
    run.mirror
        .get(device)
        .is_some_and(|version| version.content.entry().is_none())
}

/// Write this device's file: every record `run` knows.
pub(super) async fn upload(link: &Link, token: &str, run: &mut RunStore) -> Result<()> {
    let plain = serde_json::to_vec(&DeviceFile::of(&run.mirror))?;
    let sealed = link.keys.seal_file(&link.device, &plain);
    let folder = &link.google.folder;
    let replaced = match &run.state.own_file {
        Some(id) => folder.replace(token, id, sealed.clone()).await?,
        None => None,
    };
    let file = match replaced {
        Some(file) => file,
        None => {
            folder
                .create(token, &device_file_name(&link.device), &sealed)
                .await?
        }
    };
    run.state.own_file = Some(file.id);
    run.state.own_md5 = file.md5;
    Ok(())
}

impl Core {
    /// Exchange records with the folder, with a new access token if Google
    /// turns the one at hand down.
    pub(super) async fn exchange_records(
        &self,
        link: &Link,
        run: &mut RunStore,
    ) -> Result<Outcome> {
        let token = link.google.token(&self.oauth_redirects).await?;
        match exchange(link, &token, run).await {
            Err(CoreError::NeedsReauth) => {
                link.google.forget(&token);
                let token = link.google.token(&self.oauth_redirects).await?;
                exchange(link, &token, run).await
            }
            outcome => outcome,
        }
    }
}

async fn exchange(link: &Link, token: &str, run: &mut RunStore) -> Result<Outcome> {
    let folder = &link.google.folder;
    let files = folder.list(token).await?;
    match find_vault(&files) {
        Some(file) if file.id == run.state.vault_file && file.md5 == run.state.vault_md5 => {}
        // The password changed, or the sync data was started over.
        Some(file) => {
            let bytes = folder
                .read(token, &file.id)
                .await?
                .ok_or_else(changed_meanwhile)?;
            if VaultFile::parse(&bytes)?.vault() != Some(link.keys.vault) {
                return Ok(Outcome::Deleted);
            }
            run.state.vault_file = file.id;
            run.state.vault_md5 = file.md5;
        }
        // A list can lag behind; the file itself settles it.
        None if folder.exists(token, &run.state.vault_file).await? => {
            return Err(changed_meanwhile());
        }
        None => return Ok(Outcome::Deleted),
    }

    let own_name = device_file_name(&link.device);
    let mut news: BTreeMap<RecordId, Version> = BTreeMap::new();
    let mut removed = false;
    for file in files.iter().filter(|file| file.name != own_name) {
        let Some(device) = device_of(file) else {
            continue;
        };
        if run.state.files.get(&file.id) == Some(&file.md5) {
            continue;
        }
        let Some(bytes) = folder.read(token, &file.id).await? else {
            continue;
        };
        let read = link
            .keys
            .open_file(&device, &bytes)
            .and_then(|plain| serde_json::from_slice::<DeviceFile>(&plain).ok());
        match read {
            Some(read) => {
                for (id, version) in read.versions() {
                    // A device never comes back under the same id, so this
                    // counts whatever it wrote about itself since.
                    removed |= id == link.device && version.content.entry().is_none();
                    if news.get(&id).is_none_or(|kept| kept.stamp < version.stamp) {
                        news.insert(id, version);
                    }
                }
            }
            // Read again once it changes.
            None => tracing::warn!("a device's sync file can't be read"),
        }
        run.state.files.insert(file.id.clone(), file.md5.clone());
    }
    run.state
        .files
        .retain(|id, _| files.iter().any(|file| file.id == *id));
    if removed {
        return Ok(Outcome::Removed);
    }
    run.take_on(news);

    let own = files
        .iter()
        .find(|file| run.state.own_file.as_deref() == Some(file.id.as_str()));
    let own_as_left = own.is_some_and(|file| file.md5 == run.state.own_md5);
    if !own_as_left {
        run.state.own_file = own.map(|file| file.id.clone());
    }
    if run.has_news() || !own_as_left {
        run.commit();
        upload(link, token, run).await?;
    }
    // What devices that left knew is in this device's file now.
    for file in &files {
        let left =
            device_of(file).is_some_and(|device| device != link.device && has_left(run, &device));
        if left {
            folder.delete(token, &file.id).await?;
            run.state.files.remove(&file.id);
        }
    }
    Ok(Outcome::Done)
}
