//! Snoozed conversations, which `snoozes` hides on this device.

use crate::error::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

/// Snooze a conversation.
pub fn set(
    conn: &Connection,
    thread_id: i64,
    account_id: i64,
    wake_at: i64,
    orig_folder_id: Option<i64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO snoozes (thread_id, account_id, wake_at, orig_folder_id)
         VALUES (?1,?2,?3,?4)
         ON CONFLICT(thread_id) DO UPDATE SET wake_at = excluded.wake_at",
        params![thread_id, account_id, wake_at, orig_folder_id],
    )?;
    Ok(())
}

/// End a conversation's snooze.
pub fn clear(conn: &Connection, thread_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM snoozes WHERE thread_id = ?1",
        params![thread_id],
    )?;
    Ok(())
}

/// Threads whose wake time has passed, with that time.
pub fn woken(conn: &Connection, now_ms: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare("SELECT thread_id, wake_at FROM snoozes WHERE wake_at <= ?1")?;
    let rows = stmt
        .query_map(params![now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Bring a woken conversation back at `at`: it moves to the top of the
/// inbox, as Gmail brings back snoozed mail, and its newest message turns
/// unread, so it stands out, unless its folder wouldn't let it be marked
/// read again.
pub fn mark_woken(conn: &Connection, thread_id: i64, at: i64) -> Result<()> {
    let newest = conn
        .query_row(
            "SELECT id FROM messages WHERE thread_id = ?1 ORDER BY date DESC LIMIT 1",
            params![thread_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(newest) = newest
        && super::rights::can_mark_read(conn, newest)?
    {
        super::messages::set_read(conn, newest, false)?;
    }
    super::threads::resurface(conn, thread_id, at)?;
    Ok(())
}

/// When the next snooze after `now_ms` ends.
pub fn next_wake_after(conn: &Connection, now_ms: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MIN(wake_at) FROM snoozes WHERE wake_at > ?1",
        params![now_ms],
        |row| row.get(0),
    )?)
}

/// The conversation as migration 055 names it: the provider's thread id
/// where the account has one, and the newest message's Message-ID.
pub fn anchor(conn: &Connection, thread_id: i64) -> Result<Value> {
    let mut anchor = Map::new();
    let ids: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT gm_thrid, jmap_id FROM threads WHERE id = ?1",
            params![thread_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((gmail, jmap)) = ids {
        if let Some(gmail) = gmail.filter(|id| !id.is_empty()) {
            anchor.insert("gmThrid".into(), gmail.into());
        }
        if let Some(jmap) = jmap.filter(|id| !id.is_empty()) {
            anchor.insert("jmapThread".into(), jmap.into());
        }
    }
    let message_id: Option<String> = conn
        .query_row(
            "SELECT message_id FROM messages
             WHERE thread_id = ?1 AND message_id IS NOT NULL AND message_id <> ''
               AND is_draft = 0
             ORDER BY date DESC LIMIT 1",
            params![thread_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(message_id) = message_id {
        anchor.insert("messageId".into(), message_id.into());
    }
    Ok(Value::Object(anchor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testutil;

    #[test]
    fn set_wake_clear_lifecycle() {
        let c = testutil::conn();
        testutil::seed_account(&c);
        let (t1, _) = testutil::seed_message(&c, "a@b.c", "one", false);
        let (t2, _) = testutil::seed_message(&c, "d@e.f", "two", false);

        set(&c, t1, 1, 1_000, Some(1)).unwrap();
        set(&c, t2, 1, 5_000, None).unwrap();
        // upsert moves the wake time instead of duplicating
        set(&c, t2, 1, 6_000, None).unwrap();

        assert_eq!(next_wake_after(&c, 999).unwrap(), Some(1_000));
        assert_eq!(next_wake_after(&c, 1_000).unwrap(), Some(6_000));
        assert_eq!(woken(&c, 1_500).unwrap(), vec![(t1, 1_000)]);
        assert_eq!(woken(&c, 10_000).unwrap().len(), 2);
        assert!(woken(&c, 500).unwrap().is_empty());

        clear(&c, t1).unwrap();
        assert_eq!(next_wake_after(&c, 0).unwrap(), Some(6_000));
        assert_eq!(next_wake_after(&c, 6_000).unwrap(), None);
    }

    #[test]
    fn woken_mail_turns_unread_where_it_can_be_read_again() {
        let conn = testutil::conn();
        testutil::seed_account(&conn);
        let (thread, message) = testutil::seed_message(&conn, "a@b.c", "one", false);
        for may_mark in [true, false] {
            conn.execute("UPDATE folders SET can_mark_read = ?1", [may_mark])
                .unwrap();
            crate::repo::messages::set_read(&conn, message, true).unwrap();
            mark_woken(&conn, thread, 5_000).unwrap();
            let woken = crate::repo::messages::get_row(&conn, message).unwrap();
            assert_eq!(woken.unwrap().is_read, !may_mark);
        }
    }
}
