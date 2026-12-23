//! Inbox routing: resolve each thread to exactly one overlay tab so an email
//! lands in a single place. Precedence:
//!   1. the tab a rule (#238) or the user put the thread in (`pinned_tab`)
//!   2. built-in heuristic ([`crate::autolabel::classify`])
//!   3. otherwise unrouted -> Important/Other by `is_automated`
//!
//! The resolved key is stored in `threads.routed_tab`, inside the sync
//! transaction.

use crate::autolabel::{self, Category};
use crate::error::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// Everything the heuristic needs about a thread, taken from its newest incoming (non-draft, non-outgoing) message.
pub struct ThreadFacts {
    pub from_addr: String,
    pub subject: String,
    pub is_automated: bool,
    pub has_list_headers: bool,
    pub sender_known: bool,
    pub snippet: String,
}

impl ThreadFacts {
    fn as_msg_facts(&self) -> autolabel::MessageFacts<'_> {
        autolabel::MessageFacts {
            from_addr: &self.from_addr,
            subject: &self.subject,
            is_automated: self.is_automated,
            has_list_headers: self.has_list_headers,
            sender_known: self.sender_known,
        }
    }
}

/// Route key for an auto-category label row (resolved by stable keyword, so user
/// renames don't break it), e.g. `"label:5"`.
fn category_label_key(conn: &Connection, cat: Category) -> Result<Option<String>> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM labels WHERE keyword = ?1 AND is_auto = 1",
            params![cat.keyword()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.map(|id| format!("label:{id}")))
}

fn parse_label_key(key: &str) -> Option<i64> {
    key.strip_prefix("label:").and_then(|s| s.parse().ok())
}

fn newest_inbound_id(conn: &Connection, thread_id: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM messages WHERE thread_id = ?1 AND is_outgoing = 0 AND is_draft = 0
             ORDER BY date DESC, id DESC LIMIT 1",
            params![thread_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Facts from a thread's newest incoming message, or `None` when it has no
/// incoming message (all outgoing/draft).
pub fn thread_facts(conn: &Connection, thread_id: i64) -> Result<Option<ThreadFacts>> {
    let row = conn
        .query_row(
            "SELECT COALESCE(m.from_addr,''), COALESCE(m.subject,''), m.is_automated,
                    m.list_unsubscribe, COALESCE(m.snippet,'')
             FROM messages m
             WHERE m.thread_id = ?1 AND m.is_outgoing = 0 AND m.is_draft = 0
             ORDER BY m.date DESC, m.id DESC LIMIT 1",
            params![thread_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(from, subject, is_automated, unsub, snippet)| {
        let from = from.to_lowercase();
        let sender_known = autolabel::sender_known(conn, &from);
        ThreadFacts {
            from_addr: from,
            subject,
            is_automated,
            has_list_headers: unsub.is_some(),
            sender_known,
            snippet,
        }
    }))
}

/// Write a thread's resolved tab and keep the auto-category chip consistent with
/// it (exclusive: at most one auto-category label per thread). `key` is a route
/// key or `None` (unrouted -> Important/Other).
pub fn apply_tab(conn: &Connection, thread_id: i64, key: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE threads SET routed_tab = ?2 WHERE id = ?1",
        params![thread_id, key],
    )?;
    let target_label = key.and_then(parse_label_key);
    // Drop every auto-category membership on this thread except the target one.
    conn.execute(
        "DELETE FROM message_labels
         WHERE message_id IN (SELECT id FROM messages WHERE thread_id = ?1)
           AND label_id IN (SELECT id FROM labels WHERE is_auto = 1)
           AND label_id IS NOT ?2",
        params![thread_id, target_label],
    )?;
    if let Some(lid) = target_label {
        // Guard the message_labels foreign key: a key can outlive its label row
        // (e.g. a category deleted between resolve and apply).
        let exists: i64 = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM labels WHERE id = ?1)",
            params![lid],
            |r| r.get(0),
        )?;
        if exists != 0
            && let Some(msg_id) = newest_inbound_id(conn, thread_id)?
        {
            crate::db::repo::labels::add_to_message(conn, msg_id, lid)?;
        }
    }
    Ok(())
}

/// Puts a thread in tab `key` for good: routing keeps it there until a rule
/// or the user puts it elsewhere, or `None` lets routing choose again.
pub fn pin_tab(conn: &Connection, thread_id: i64, key: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE threads SET pinned_tab = ?2 WHERE id = ?1",
        params![thread_id, key],
    )?;
    apply_tab(conn, thread_id, key)
}

/// Resolve and store a thread's tab: the one it was put in, else the
/// built-in heuristic's.
pub fn route_thread(conn: &Connection, thread_id: i64) -> Result<()> {
    let pinned: Option<String> = conn
        .query_row(
            "SELECT pinned_tab FROM threads WHERE id = ?1",
            params![thread_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if let Some(key) = pinned {
        apply_tab(conn, thread_id, Some(&key))?;
        return Ok(());
    }

    let Some(facts) = thread_facts(conn, thread_id)? else {
        apply_tab(conn, thread_id, None)?;
        return Ok(());
    };

    let key = match autolabel::classify(&facts.as_msg_facts()) {
        Some(cat) => category_label_key(conn, cat)?,
        None => None,
    };
    apply_tab(conn, thread_id, key.as_deref())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testutil;

    fn seed_auto_thread(conn: &Connection, from: &str, subject: &str, automated: bool) -> i64 {
        let (thread, _msg) = testutil::seed_message(conn, from, subject, automated);
        thread
    }

    fn append_incoming(
        conn: &Connection,
        thread_id: i64,
        from: &str,
        subject: &str,
        date: i64,
        automated: bool,
    ) -> i64 {
        conn.execute(
            "INSERT INTO messages (thread_id, account_id, folder_id, subject, from_addr,
             date, is_read, is_automated, is_draft, is_outgoing)
             VALUES (?1, 1, 1, ?2, ?3, ?4, 0, ?5, 0, 0)",
            params![thread_id, subject, from, date, automated as i64],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn label_id(conn: &Connection, keyword: &str) -> i64 {
        conn.query_row(
            "SELECT id FROM labels WHERE keyword = ?1",
            params![keyword],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn routed(conn: &Connection, thread_id: i64) -> Option<String> {
        conn.query_row(
            "SELECT routed_tab FROM threads WHERE id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn tab_ids(conn: &Connection, tab: crate::db::repo::threads::TabFilter) -> Vec<i64> {
        use crate::db::repo::threads::{ListArgs, list};
        use crate::models::View;
        list(
            conn,
            &ListArgs {
                view: View::Inbox,
                tab: Some(tab),
                account_id: None,
                account_ids: None,
                folder_id: None,
                cursor: None,
                limit: 50,
                order: crate::models::ListOrder::NewestFirst,
            },
        )
        .unwrap()
        .threads
        .iter()
        .map(|x| x.id)
        .collect()
    }

    #[test]
    fn heuristic_routes_marketing() {
        let c = testutil::conn();
        testutil::seed_account(&c);
        let t = seed_auto_thread(&c, "offers@shop.example", "50% off everything", true);
        route_thread(&c, t).unwrap();
        let key: Option<String> = c
            .query_row(
                "SELECT routed_tab FROM threads WHERE id = ?1",
                params![t],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            key,
            Some(format!(
                "label:{}",
                label_id(&c, "FlectarMailAutoMarketing")
            ))
        );
    }

    #[test]
    fn plain_human_mail_stays_unrouted() {
        let c = testutil::conn();
        testutil::seed_account(&c);
        let t = seed_auto_thread(&c, "alice@example.com", "Lunch tomorrow?", false);
        route_thread(&c, t).unwrap();
        let key: Option<String> = c
            .query_row(
                "SELECT routed_tab FROM threads WHERE id = ?1",
                params![t],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(key, None);
    }

    #[test]
    fn apply_tab_keeps_one_auto_label() {
        let c = testutil::conn();
        testutil::seed_account(&c);
        let t = seed_auto_thread(&c, "x@shop.example", "sale", true);
        let marketing = format!("label:{}", label_id(&c, "FlectarMailAutoMarketing"));
        let news = format!("label:{}", label_id(&c, "FlectarMailAutoNews"));
        apply_tab(&c, t, Some(&marketing)).unwrap();
        apply_tab(&c, t, Some(&news)).unwrap();
        // Only the News chip should remain on the thread.
        let labels = crate::db::repo::labels::for_thread(&c, t).unwrap();
        assert_eq!(labels, vec![label_id(&c, "FlectarMailAutoNews")]);
        // Switching to unrouted clears the chip entirely.
        apply_tab(&c, t, None).unwrap();
        assert!(
            crate::db::repo::labels::for_thread(&c, t)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn routed_thread_leaves_the_other_tab() {
        use crate::db::repo::threads::{ListArgs, TabFilter, list};
        use crate::models::View;
        let c = testutil::conn();
        testutil::seed_account(&c);
        // Automated marketing blast: without routing it would show under Other.
        let t = seed_auto_thread(&c, "offers@shop.example", "50% off everything", true);
        route_thread(&c, t).unwrap();
        let marketing = label_id(&c, "FlectarMailAutoMarketing");

        let ids = |tab| {
            list(
                &c,
                &ListArgs {
                    view: View::Inbox,
                    tab: Some(tab),
                    account_id: None,
                    account_ids: None,
                    folder_id: None,
                    cursor: None,
                    limit: 50,
                    order: crate::models::ListOrder::NewestFirst,
                },
            )
            .unwrap()
            .threads
            .iter()
            .map(|x| x.id)
            .collect::<Vec<_>>()
        };
        assert_eq!(ids(TabFilter::AutoLabel(marketing)), vec![t]);
        assert!(
            ids(TabFilter::Other).is_empty(),
            "a routed thread must not also appear in Other"
        );
        assert!(ids(TabFilter::Important).is_empty());
    }

    #[test]
    fn apply_tab_tolerates_a_missing_label() {
        let c = testutil::conn();
        c.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        testutil::seed_account(&c);
        let (t, _m) = testutil::seed_message(&c, "a@b.c", "hi", false);
        // A route key for a label that doesn't exist must not blow up the FK.
        apply_tab(&c, t, Some("label:99999")).unwrap();
        assert_eq!(routed(&c, t).as_deref(), Some("label:99999"));
        assert!(
            crate::db::repo::labels::for_thread(&c, t)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_pinned_tab_wins_over_the_heuristic() {
        use crate::db::repo::threads::TabFilter;
        let c = testutil::conn();
        testutil::seed_account(&c);
        let t = seed_auto_thread(&c, "offers@shop.example", "50% off everything", true);
        // A rule's News tab wins over the Marketing heuristic.
        let news = format!("label:{}", label_id(&c, "FlectarMailAutoNews"));
        pin_tab(&c, t, Some(&news)).unwrap();
        route_thread(&c, t).unwrap();
        assert_eq!(routed(&c, t), Some(news));
        // Automated mail can be put in Important.
        pin_tab(&c, t, Some("important")).unwrap();
        route_thread(&c, t).unwrap();
        assert_eq!(routed(&c, t).as_deref(), Some("important"));
        assert_eq!(tab_ids(&c, TabFilter::Important), vec![t]);
        assert!(tab_ids(&c, TabFilter::Other).is_empty());
        // Let go, routing chooses again.
        pin_tab(&c, t, None).unwrap();
        route_thread(&c, t).unwrap();
        assert_ne!(routed(&c, t).as_deref(), Some("important"));
    }

    #[test]
    fn mixed_thread_follows_its_newest_incoming_message() {
        use crate::db::repo::threads::TabFilter;
        let c = testutil::conn();
        testutil::seed_account(&c);
        let t = seed_auto_thread(&c, "notifications@example.com", "Automated start", true);
        let latest = append_incoming(&c, t, "alice@example.com", "A human follow-up", 2000, false);

        route_thread(&c, t).unwrap();
        assert_eq!(routed(&c, t), None);
        assert_eq!(tab_ids(&c, TabFilter::Important), vec![t]);
        assert!(tab_ids(&c, TabFilter::Other).is_empty());

        c.execute(
            "UPDATE messages SET is_automated = 1, date = 3000 WHERE id = ?1",
            params![latest],
        )
        .unwrap();
        route_thread(&c, t).unwrap();
        assert_eq!(routed(&c, t), None);
        assert_eq!(tab_ids(&c, TabFilter::Other), vec![t]);
        assert!(tab_ids(&c, TabFilter::Important).is_empty());
    }
}
