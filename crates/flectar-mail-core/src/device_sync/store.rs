//! The sync state this device keeps in its database, and the records one run
//! works on.
//!
//! A run loads the mirror (every record as this device last had it from
//! Google Drive) and the outbox (changes made here since) into a
//! [`RunStore`], takes on what the other devices wrote, then saves the
//! result and hands the app the changes it must take on, in one transaction.

use super::collections::readable;
use super::merge;
pub(crate) use super::record::RecordId;
use super::record::{Clock, Content, Entry, Stamp, Version};
use crate::error::{CoreError, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The version of [`DriveState`].
const STATE_FORMAT: u32 = 1;

/// Which files in Google Drive this device knows, and in which version. By
/// id, since a name in Drive can stand for more than one file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DriveState {
    format: u32,
    pub vault_file: String,
    pub vault_md5: String,
    /// This device's own file, once it uploaded it.
    pub own_file: Option<String>,
    pub own_md5: String,
    /// The other devices' files this device has taken on, and the version
    /// of each.
    pub files: BTreeMap<String, String>,
}

impl DriveState {
    pub fn new(vault_file: String, vault_md5: String) -> Self {
        Self {
            format: STATE_FORMAT,
            vault_file,
            vault_md5,
            ..Self::default()
        }
    }
}

/// This device's row in `device_sync`.
#[derive(Clone, Debug)]
pub(crate) struct SyncRow {
    /// The Google account whose Drive holds the sync data.
    pub account: String,
    /// `None` for a row Flectar's own sync service left, which this version
    /// doesn't use.
    pub state: Option<DriveState>,
    pub clock: (u64, u32),
    pub adopting: bool,
    pub last_synced_at: Option<i64>,
    pub last_error: Option<String>,
}

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn record_id(bytes: Vec<u8>) -> Result<RecordId> {
    bytes
        .try_into()
        .map_err(|_| CoreError::Other("a stored sync record id is not 16 bytes".into()))
}

/// Whether this device is taking on the other devices' items after joining
/// them: `None` while sync is off.
pub(crate) fn adopting(conn: &Connection) -> Result<Option<bool>> {
    Ok(conn
        .query_row("SELECT adopting FROM device_sync WHERE id = 1", [], |row| {
            row.get(0)
        })
        .optional()?)
}

/// Whether no local change waits to go up.
pub(crate) fn outbox_is_empty(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM device_sync_outbox)",
        [],
        |row| row.get(0),
    )?)
}

pub(crate) fn load_row(conn: &Connection) -> Result<Option<SyncRow>> {
    Ok(conn
        .query_row(
            "SELECT server_url, chain, clock_ms, clock_counter, adopting, last_synced_at,
                    last_error
             FROM device_sync WHERE id = 1",
            [],
            |row| {
                Ok(SyncRow {
                    account: row.get(0)?,
                    state: serde_json::from_str(&row.get::<_, String>(1)?)
                        .ok()
                        .filter(|state: &DriveState| state.format == STATE_FORMAT),
                    clock: (
                        to_u64(row.get(2)?),
                        u32::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                    ),
                    adopting: row.get(4)?,
                    last_synced_at: row.get(5)?,
                    last_error: row.get(6)?,
                })
            },
        )
        .optional()?)
}

/// Start syncing on this device through the Drive of the Google account
/// `account`. Any earlier sync state is dropped.
pub(crate) fn create_row(
    conn: &Connection,
    account: &str,
    state: &DriveState,
    adopting: bool,
    now_ms: i64,
) -> Result<()> {
    clear(conn)?;
    conn.execute(
        "INSERT INTO device_sync (id, server_url, chain, adopting, created_at)
         VALUES (1, ?1, ?2, ?3, ?4)",
        params![account, serde_json::to_string(state)?, adopting, now_ms],
    )?;
    Ok(())
}

/// Stop syncing on this device: the sync state goes, the app's data stays.
pub(crate) fn clear(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM device_sync;
         DELETE FROM device_sync_mirror;
         DELETE FROM device_sync_outbox;
         DELETE FROM device_sync_local;
         DELETE FROM sign_in_shares;
         DELETE FROM sign_in_arrivals;
         DELETE FROM app_key_shares;",
    )?;
    Ok(())
}

pub(crate) fn set_state(conn: &Connection, state: &DriveState) -> Result<()> {
    conn.execute(
        "UPDATE device_sync SET chain = ?1 WHERE id = 1",
        params![serde_json::to_string(state)?],
    )?;
    Ok(())
}

pub(crate) fn set_error(conn: &Connection, error: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE device_sync SET last_error = ?1 WHERE id = 1",
        params![error],
    )?;
    Ok(())
}

fn stamp(ms: i64, counter: i64, device: Vec<u8>) -> Result<Stamp> {
    Ok(Stamp {
        ms: to_u64(ms),
        counter: u32::try_from(counter).unwrap_or(0),
        device: record_id(device)?,
    })
}

/// A stored version: its item, or without a body, its deletion.
fn content(collection: String, schema: Option<i64>, body: Option<String>) -> Result<Content> {
    Ok(match body {
        Some(body) => Content::Entry(Entry {
            collection,
            schema: schema
                .and_then(|schema| u32::try_from(schema).ok())
                .unwrap_or(0),
            body: serde_json::from_str(&body)?,
        }),
        None => Content::Deleted { collection },
    })
}

/// The two tables of versions, which hold the same columns.
#[derive(Clone, Copy)]
enum Table {
    Mirror,
    Outbox,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Mirror => "device_sync_mirror",
            Self::Outbox => "device_sync_outbox",
        }
    }

    /// Left from when a server numbered every version.
    fn sequence(self) -> &'static str {
        match self {
            Self::Mirror => "seq",
            Self::Outbox => "base_seq",
        }
    }

    /// The schema a deletion keeps: the outbox's column takes no NULL, the
    /// mirror's asks for one.
    fn deletion_schema(self) -> Option<u32> {
        match self {
            Self::Mirror => None,
            Self::Outbox => Some(0),
        }
    }

    fn load(self, conn: &Connection) -> Result<BTreeMap<RecordId, Version>> {
        let mut statement = conn.prepare(&format!(
            "SELECT record_id, stamp_ms, stamp_counter, stamp_device, collection, schema, body
             FROM {}",
            self.name()
        ))?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        let mut versions = BTreeMap::new();
        for row in rows {
            let (id, ms, counter, device, collection, schema, body) = row?;
            versions.insert(
                record_id(id)?,
                Version {
                    stamp: stamp(ms, counter, device)?,
                    content: content(collection, schema, body)?,
                },
            );
        }
        Ok(versions)
    }

    fn put(self, conn: &Connection, id: &RecordId, version: &Version) -> Result<()> {
        let (schema, body) = match &version.content {
            Content::Entry(entry) => (
                Some(entry.schema),
                Some(serde_json::to_string(&entry.body)?),
            ),
            Content::Deleted { .. } => (self.deletion_schema(), None),
        };
        conn.prepare_cached(&format!(
            "INSERT OR REPLACE INTO {}
               (record_id, {}, stamp_ms, stamp_counter, stamp_device, collection, schema, body)
             VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7)",
            self.name(),
            self.sequence()
        ))?
        .execute(params![
            &id[..],
            to_i64(version.stamp.ms),
            version.stamp.counter,
            &version.stamp.device[..],
            version.content.collection(),
            schema,
            body
        ])?;
        Ok(())
    }

    /// Write what changed from `loaded` to `now`: most runs take on a few
    /// records of many.
    fn save(
        self,
        conn: &Connection,
        loaded: &BTreeMap<RecordId, Version>,
        now: &BTreeMap<RecordId, Version>,
    ) -> Result<()> {
        for id in loaded.keys().filter(|id| !now.contains_key(*id)) {
            conn.execute(
                &format!("DELETE FROM {} WHERE record_id = ?1", self.name()),
                params![&id[..]],
            )?;
        }
        for (id, version) in now {
            if loaded.get(id) != Some(version) {
                self.put(conn, id, version)?;
            }
        }
        Ok(())
    }
}

/// Every record as this device last had it from Google Drive.
pub(crate) fn load_mirror(conn: &Connection) -> Result<BTreeMap<RecordId, Version>> {
    Table::Mirror.load(conn)
}

/// The changes made here that wait to go up.
pub(crate) fn load_outbox(conn: &Connection) -> Result<BTreeMap<RecordId, Version>> {
    Table::Outbox.load(conn)
}

/// Queue the deletion of a record, such as that of another device's own.
pub(crate) fn delete_record(
    conn: &Connection,
    id: &RecordId,
    collection: &str,
    clock: &Clock,
) -> Result<()> {
    Table::Outbox.put(
        conn,
        id,
        &Version {
            stamp: clock.now(),
            content: Content::Deleted {
                collection: collection.to_owned(),
            },
        },
    )
}

/// The hash `device_sync_local` keeps of a record body.
pub(crate) fn body_hash(entry: &Entry) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(entry.collection.as_bytes());
    hasher.update([0]);
    hasher.update(entry.schema.to_be_bytes());
    hasher.update(entry.body.to_string().as_bytes());
    hasher.finalize().into()
}

pub(crate) fn load_local_hashes(conn: &Connection) -> Result<BTreeMap<RecordId, [u8; 32]>> {
    let mut statement = conn.prepare("SELECT record_id, hash FROM device_sync_local")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    let mut hashes = BTreeMap::new();
    for row in rows {
        let (id, hash) = row?;
        let hash: [u8; 32] = hash
            .try_into()
            .map_err(|_| CoreError::Other("a stored sync hash is not 32 bytes".into()))?;
        hashes.insert(record_id(id)?, hash);
    }
    Ok(hashes)
}

pub(crate) fn set_local_hash(
    conn: &Connection,
    id: &RecordId,
    hash: Option<[u8; 32]>,
) -> Result<()> {
    match hash {
        Some(hash) => conn.execute(
            "INSERT OR REPLACE INTO device_sync_local (record_id, hash) VALUES (?1, ?2)",
            params![&id[..], &hash[..]],
        )?,
        None => conn.execute(
            "DELETE FROM device_sync_local WHERE record_id = ?1",
            params![&id[..]],
        )?,
    };
    Ok(())
}

/// When the shared version of a record was written, in ms since the epoch.
pub(crate) fn mirrored_stamp_ms(conn: &Connection, id: &RecordId) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT stamp_ms FROM device_sync_mirror WHERE record_id = ?1",
            params![&id[..]],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten())
}

/// The shared version of a record, if there's one.
pub(crate) fn mirrored_entry(conn: &Connection, id: &RecordId) -> Result<Option<Entry>> {
    let row = conn
        .query_row(
            "SELECT collection, schema, body FROM device_sync_mirror WHERE record_id = ?1",
            params![&id[..]],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(match row {
        Some((collection, schema, body)) => content(collection, schema, body)?.into_entry(),
        None => None,
    })
}

/// Whether a local change to the record waits to reach the server.
pub(crate) fn has_pending(conn: &Connection, id: &RecordId) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM device_sync_outbox WHERE record_id = ?1)",
        params![&id[..]],
        |row| row.get(0),
    )?)
}

/// Whether the item is one this device never took on although the group
/// has it, such as a preference another device set before this device's
/// version knew it. Like a device that joins, it takes on the group's copy
/// at the next pull, rather than putting its own over every device's.
fn awaits_group_copy(
    id: &RecordId,
    entry: &Entry,
    hashes: &BTreeMap<RecordId, [u8; 32]>,
    mirror: &BTreeMap<RecordId, Version>,
) -> bool {
    !hashes.contains_key(id)
        && mirror
            .get(id)
            .and_then(|mirrored| mirrored.content.entry())
            .is_some_and(|mirrored| mirrored.collection == entry.collection)
}

/// Whether [`track`] has anything to look at: an item that changed since
/// the last check, or one that went. `mirror` is what the others have.
pub(crate) fn untracked(
    conn: &Connection,
    local: &BTreeMap<RecordId, Entry>,
    mirror: &BTreeMap<RecordId, Version>,
) -> Result<bool> {
    let hashes = load_local_hashes(conn)?;
    for (id, entry) in local {
        if hashes.get(id) != Some(&body_hash(entry))
            && (!awaits_group_copy(id, entry, &hashes, mirror) || has_pending(conn, id)?)
        {
            return Ok(true);
        }
    }
    Ok(hashes.keys().any(|id| !local.contains_key(id)))
}

/// Record local changes: compare the app's items with the hashes of the last
/// check, and queue an upload for each one that changed or vanished.
pub(crate) fn track(
    conn: &Connection,
    local: &BTreeMap<RecordId, Entry>,
    clock: &Clock,
) -> Result<usize> {
    let hashes = load_local_hashes(conn)?;
    let mirror = load_mirror(conn)?;
    let outbox = load_outbox(conn)?;
    let mut queued = 0;
    for (id, entry) in local {
        let hash = body_hash(entry);
        if hashes.get(id) == Some(&hash) {
            continue;
        }
        if !outbox.contains_key(id) && awaits_group_copy(id, entry, &hashes, &mirror) {
            continue;
        }
        let mirrored = mirror.get(id).and_then(|version| version.content.entry());
        // A newer version wrote this record with fields this one would drop:
        // leave it alone until this device updates. A higher schema this
        // version reads may go down again, as an account's does when it
        // sends from now on.
        if mirrored
            .is_some_and(|mirrored| mirrored.collection == entry.collection && !readable(mirrored))
        {
            continue;
        }
        // The item may only now match what the others have, after a merge.
        let unchanged = mirrored.is_some_and(|mirrored| body_hash(mirrored) == hash)
            && !outbox.contains_key(id);
        if !unchanged {
            Table::Outbox.put(
                conn,
                id,
                &Version {
                    stamp: clock.now(),
                    content: Content::Entry(entry.clone()),
                },
            )?;
            queued += 1;
        }
        set_local_hash(conn, id, Some(hash))?;
    }
    for id in hashes.keys().filter(|id| !local.contains_key(*id)) {
        // The deletion names the collection of what it deletes: as the
        // others have it, or as it waits to go up.
        let collection = mirror
            .get(id)
            .or_else(|| outbox.get(id))
            .map(|version| version.content.collection())
            .unwrap_or_default();
        delete_record(conn, id, collection, clock)?;
        set_local_hash(conn, id, None)?;
        queued += 1;
    }
    Ok(queued)
}

/// A record change the app must take on after a run.
#[derive(Clone, Debug)]
pub(crate) struct Incoming {
    /// The record as this device knew it, to find what a deletion removes.
    pub previous: Option<Entry>,
    /// `None` deletes the item.
    pub next: Option<Entry>,
}

/// The records of one run, in memory.
pub(crate) struct RunStore {
    pub state: DriveState,
    pub mirror: BTreeMap<RecordId, Version>,
    pub outbox: BTreeMap<RecordId, Version>,
    pub incoming: BTreeMap<RecordId, Incoming>,
    clock: Arc<Clock>,
    /// The mirror and outbox as loaded: [`RunStore::save`] writes only what
    /// the run changed.
    loaded_mirror: BTreeMap<RecordId, Version>,
    loaded_outbox: BTreeMap<RecordId, Version>,
}

impl RunStore {
    pub fn load(conn: &Connection, state: DriveState, clock: Arc<Clock>) -> Result<Self> {
        let mirror = load_mirror(conn)?;
        let outbox = load_outbox(conn)?;
        Ok(Self {
            state,
            loaded_mirror: mirror.clone(),
            loaded_outbox: outbox.clone(),
            mirror,
            outbox,
            incoming: BTreeMap::new(),
            clock,
        })
    }

    /// Whether this device's file in Drive misses something this device
    /// knows: a change made here, or one another device made.
    pub fn has_news(&self) -> bool {
        !self.outbox.is_empty() || self.mirror != self.loaded_mirror
    }

    fn take(&mut self, id: RecordId, previous: Option<Entry>, next: Option<Entry>) {
        let previous = self
            .incoming
            .remove(&id)
            .map_or(previous, |earlier| earlier.previous);
        self.incoming.insert(id, Incoming { previous, next });
    }

    /// Take on what the other devices wrote. A version older than the one
    /// this device knows changes nothing; a change made here that hasn't
    /// gone up yet merges with the newer version field by field.
    pub fn take_on(&mut self, changes: BTreeMap<RecordId, Version>) {
        for (id, change) in changes {
            self.clock.observe(&change.stamp);
            let known = self.mirror.get(&id);
            if known.is_some_and(|known| known.stamp >= change.stamp) {
                continue;
            }
            let base = known.and_then(|known| known.content.entry().cloned());
            self.mirror.insert(id, change.clone());
            let pending = self.outbox.get(&id).cloned();
            match (change.content, pending) {
                // Another device's deletion wins over an edit here.
                (Content::Deleted { .. }, _) => {
                    self.outbox.remove(&id);
                    self.take(id, base, None);
                }
                (Content::Entry(remote), None) => self.take(id, base, Some(remote)),
                // A deletion here wins over another device's edit, and must
                // be the newer one for the others to see it so.
                (
                    Content::Entry(_),
                    Some(Version {
                        content: content @ Content::Deleted { .. },
                        ..
                    }),
                ) => {
                    let stamp = self.clock.now();
                    self.outbox.insert(id, Version { stamp, content });
                }
                (
                    Content::Entry(remote),
                    Some(Version {
                        content: Content::Entry(local),
                        stamp,
                    }),
                ) => {
                    let body = if local.collection == remote.collection {
                        let base = base
                            .as_ref()
                            .filter(|base| base.collection == remote.collection)
                            .map(|base| &base.body);
                        merge::body(base, &local, &remote, change.stamp > stamp)
                    } else {
                        remote.body.clone()
                    };
                    if body == remote.body {
                        self.outbox.remove(&id);
                        self.take(id, base, Some(remote));
                    } else {
                        let merged = Entry {
                            collection: remote.collection,
                            schema: local.schema.max(remote.schema),
                            body,
                        };
                        // Newer than the version it was merged with, since
                        // the clock has seen that version's stamp.
                        self.outbox.insert(
                            id,
                            Version {
                                stamp: self.clock.now(),
                                content: Content::Entry(merged.clone()),
                            },
                        );
                        self.take(id, base, Some(merged));
                    }
                }
            }
        }
    }

    /// The changes made here went up with this device's file.
    pub fn commit(&mut self) {
        self.mirror.append(&mut self.outbox);
    }

    /// Save what the run changed. The app's items are updated separately,
    /// in the same transaction, from [`RunStore::incoming`].
    pub fn save(&self, conn: &Connection, now_ms: i64) -> Result<()> {
        let (ms, counter) = self.clock.floor();
        conn.execute(
            "UPDATE device_sync SET chain = ?1, clock_ms = ?2, clock_counter = ?3,
                    last_synced_at = ?4, last_error = NULL
             WHERE id = 1",
            params![
                serde_json::to_string(&self.state)?,
                to_i64(ms),
                counter,
                now_ms
            ],
        )?;
        Table::Mirror.save(conn, &self.loaded_mirror, &self.mirror)?;
        Table::Outbox.save(conn, &self.loaded_outbox, &self.outbox)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testutil;
    use serde_json::{Value, json};

    const ID: RecordId = [4; 16];

    fn pref(value: &str) -> Entry {
        Entry {
            collection: "pref".into(),
            schema: 1,
            body: json!({"key": "theme", "value": value}),
        }
    }

    fn stamp(ms: u64, device: u8) -> Stamp {
        Stamp {
            ms,
            counter: 0,
            device: [device; 16],
        }
    }

    fn version(ms: u64, device: u8, entry: Entry) -> Version {
        Version {
            stamp: stamp(ms, device),
            content: Content::Entry(entry),
        }
    }

    fn deletion(ms: u64, device: u8) -> Version {
        Version {
            stamp: stamp(ms, device),
            content: Content::Deleted {
                collection: "pref".into(),
            },
        }
    }

    fn turned_on() -> Connection {
        let conn = testutil::conn();
        let state = DriveState::new("vault".into(), "1".into());
        create_row(&conn, "me@example.com", &state, false, 1).unwrap();
        conn
    }

    fn load(conn: &Connection, clock: &Arc<Clock>) -> RunStore {
        let state = load_row(conn).unwrap().unwrap().state.unwrap();
        RunStore::load(conn, state, Arc::clone(clock)).unwrap()
    }

    /// A run over a device that has [`ID`] as another device wrote it at 10.
    fn run_with(conn: &Connection, entry: Entry) -> (RunStore, Arc<Clock>) {
        Table::Mirror
            .put(conn, &ID, &version(10, 8, entry))
            .unwrap();
        let clock = Arc::new(Clock::new([7; 16], (0, 0)));
        (load(conn, &clock), clock)
    }

    #[test]
    fn a_run_saves_only_the_records_it_changed() {
        let conn = turned_on();
        let kept = [1u8; 16];
        Table::Mirror
            .put(&conn, &kept, &version(1, 8, pref("carbon")))
            .unwrap();
        let (mut run, clock) = run_with(&conn, pref("carbon"));
        assert!(!run.has_news());
        run.outbox.insert([3; 16], version(12, 7, pref("paper")));
        assert!(run.has_news());
        run.take_on(BTreeMap::from([(ID, version(20, 8, pref("snow")))]));
        // A record the run leaves alone is not written back over.
        conn.execute(
            "UPDATE device_sync_mirror SET stamp_ms = 9 WHERE record_id = ?1",
            params![&kept[..]],
        )
        .unwrap();
        run.commit();
        run.state.own_file = Some("mine".into());
        run.save(&conn, 2).unwrap();

        let mirror = load_mirror(&conn).unwrap();
        assert_eq!(mirror[&ID], version(20, 8, pref("snow")));
        assert_eq!(mirror[&kept].stamp.ms, 9);
        assert_eq!(mirror[&[3; 16]], version(12, 7, pref("paper")));
        assert!(load_outbox(&conn).unwrap().is_empty());
        let row = load_row(&conn).unwrap().unwrap();
        assert_eq!(row.state.unwrap().own_file.as_deref(), Some("mine"));
        assert_eq!((row.clock, row.last_synced_at), (clock.floor(), Some(2)));
        assert_eq!(row.clock.0, 20, "it saw the other device's stamp");
    }

    #[test]
    fn a_check_sees_what_changed_since_the_last() {
        let conn = turned_on();
        let clock = Clock::new([7; 16], (0, 0));
        let mut local = BTreeMap::from([(ID, pref("carbon"))]);
        let mirror = BTreeMap::new();
        assert!(untracked(&conn, &local, &mirror).unwrap());
        track(&conn, &local, &clock).unwrap();
        assert!(!untracked(&conn, &local, &mirror).unwrap());
        local.insert(ID, pref("snow"));
        assert!(untracked(&conn, &local, &mirror).unwrap());
        track(&conn, &local, &clock).unwrap();
        local.clear();
        assert!(
            untracked(&conn, &local, &mirror).unwrap(),
            "a deletion counts too"
        );
    }

    #[test]
    fn a_local_deletion_names_what_it_deletes() {
        let conn = turned_on();
        let clock = Clock::new([7; 16], (0, 0));
        track(&conn, &BTreeMap::from([(ID, pref("carbon"))]), &clock).unwrap();
        track(&conn, &BTreeMap::new(), &clock).unwrap();
        let queued = &load_outbox(&conn).unwrap()[&ID].content;
        assert_eq!((queued.collection(), queued.entry()), ("pref", None));
    }

    #[test]
    fn an_older_version_changes_nothing() {
        let conn = turned_on();
        let (mut run, _) = run_with(&conn, pref("carbon"));
        for older in [version(9, 9, pref("snow")), deletion(10, 8)] {
            run.take_on(BTreeMap::from([(ID, older)]));
        }
        assert!(run.incoming.is_empty() && !run.has_news());
    }

    #[test]
    fn a_deletion_elsewhere_wins_over_an_edit_here() {
        let conn = turned_on();
        let (mut run, _) = run_with(&conn, pref("carbon"));
        run.outbox.insert(ID, version(30, 7, pref("snow")));
        run.take_on(BTreeMap::from([(ID, deletion(20, 8))]));
        assert!(run.outbox.is_empty());
        assert!(run.incoming[&ID].next.is_none());
        assert_eq!(run.incoming[&ID].previous, Some(pref("carbon")));
        run.save(&conn, 2).unwrap();
        assert_eq!(load_mirror(&conn).unwrap()[&ID], deletion(20, 8));
    }

    #[test]
    fn a_deletion_here_that_wins_is_newer_than_the_edit_it_beat() {
        let conn = turned_on();
        let (mut run, _) = run_with(&conn, pref("carbon"));
        run.outbox.insert(ID, deletion(15, 7));
        run.take_on(BTreeMap::from([(ID, version(30, 8, pref("snow")))]));
        assert!(run.incoming.is_empty(), "the item stays deleted here");
        run.commit();
        assert!(run.mirror[&ID].content.entry().is_none());
        assert!(
            run.mirror[&ID].stamp > stamp(30, 8),
            "or the others skip it"
        );
    }

    #[test]
    fn edits_on_both_sides_merge_field_by_field() {
        let conn = turned_on();
        let body = |name: &str, color: &str| Entry {
            collection: "profile".into(),
            schema: 1,
            body: json!({"name": name, "color": color}),
        };
        let (mut run, _) = run_with(&conn, body("Work", "blue"));
        run.outbox
            .insert(ID, version(15, 7, body("Office", "blue")));
        run.take_on(BTreeMap::from([(
            ID,
            version(30, 8, body("Work", "green")),
        )]));
        let merged: &Value = &run.incoming[&ID].next.as_ref().unwrap().body;
        assert_eq!(*merged, json!({"name": "Office", "color": "green"}));
        assert!(run.outbox[&ID].stamp > stamp(30, 8));
        run.commit();
        assert_eq!(
            run.mirror[&ID].content.entry(),
            Some(&body("Office", "green"))
        );
    }

    #[test]
    fn what_flectars_sync_service_left_is_no_drive_state() {
        let conn = turned_on();
        assert!(load_row(&conn).unwrap().unwrap().state.is_some());
        conn.execute("UPDATE device_sync SET chain = '[{\"seq\":0}]'", [])
            .unwrap();
        assert!(load_row(&conn).unwrap().unwrap().state.is_none());
    }
}
