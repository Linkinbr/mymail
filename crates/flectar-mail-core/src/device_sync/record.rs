//! What syncs is a set of records: each holds one item, or its deletion,
//! under an id that is the same on every device, stamped with when and where
//! it was written. Between two versions of a record the newer stamp wins.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Mutex, PoisonError};

pub(crate) type RecordId = [u8; 16];

pub(crate) fn hex(id: &RecordId) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<RecordId> {
    if text.len() != 32 {
        return None;
    }
    let mut id = RecordId::default();
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(id)
}

/// One item as a record holds it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// What kind of item it is, such as `pref` or `account`.
    pub collection: String,
    /// The version of the collection's body format.
    pub schema: u32,
    pub body: Value,
}

/// What one version of a record holds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Content {
    Entry(Entry),
    /// The record held an item of `collection`, which a device deleted.
    Deleted {
        collection: String,
    },
}

impl Content {
    /// The collection of the item, or of the item that was deleted.
    pub fn collection(&self) -> &str {
        match self {
            Self::Entry(entry) => &entry.collection,
            Self::Deleted { collection } => collection,
        }
    }

    /// The item, unless it was deleted.
    pub fn entry(&self) -> Option<&Entry> {
        match self {
            Self::Entry(entry) => Some(entry),
            Self::Deleted { .. } => None,
        }
    }

    pub fn into_entry(self) -> Option<Entry> {
        match self {
            Self::Entry(entry) => Some(entry),
            Self::Deleted { .. } => None,
        }
    }
}

/// When and by which device a version was written. Stamps compare by time,
/// then counter, then device, so any two differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Stamp {
    /// Milliseconds since the Unix epoch, or later.
    pub ms: u64,
    /// Orders stamps within one millisecond.
    pub counter: u32,
    pub device: RecordId,
}

/// A version of a record, with its stamp.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Version {
    pub stamp: Stamp,
    pub content: Content,
}

/// Stamps this device's changes, each later than every stamp it issued or
/// saw, even when the system clock is set back.
#[derive(Debug)]
pub(crate) struct Clock {
    device: RecordId,
    last: Mutex<(u64, u32)>,
}

impl Clock {
    /// `floor` is the latest stamp the device stored.
    pub fn new(device: RecordId, floor: (u64, u32)) -> Self {
        Self {
            device,
            last: Mutex::new(floor),
        }
    }

    pub fn now(&self) -> Stamp {
        let wall = chrono::Utc::now().timestamp_millis();
        self.now_at(u64::try_from(wall).unwrap_or(0))
    }

    fn now_at(&self, wall: u64) -> Stamp {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let (ms, counter) = *last;
        *last = if wall > ms {
            (wall, 0)
        } else {
            match counter.checked_add(1) {
                Some(counter) => (ms, counter),
                None => (ms.saturating_add(1), 0),
            }
        };
        Stamp {
            ms: last.0,
            counter: last.1,
            device: self.device,
        }
    }

    /// The latest stamp issued or seen, to store for the next start.
    pub fn floor(&self) -> (u64, u32) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Move past a stamp another device wrote.
    pub fn observe(&self, stamp: &Stamp) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        *last = (*last).max((stamp.ms, stamp.counter));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_always_increase() {
        let clock = Clock::new([1; 16], (0, 0));
        let first = clock.now_at(1_000);
        let same_ms = clock.now_at(1_000);
        let earlier_wall = clock.now_at(500);
        assert!(first < same_ms && same_ms < earlier_wall);
        assert_eq!((earlier_wall.ms, earlier_wall.counter), (1_000, 2));
        assert_eq!(clock.now_at(2_000).counter, 0);
        // Across restarts too.
        let restarted = Clock::new([1; 16], clock.floor());
        assert_eq!(restarted.now_at(1).ms, 2_000);
        assert!(restarted.now_at(1) > earlier_wall);
    }

    #[test]
    fn another_devices_stamps_are_overtaken() {
        let clock = Clock::new([1; 16], (0, 0));
        let remote = Stamp {
            ms: 9_000,
            counter: 4,
            device: [2; 16],
        };
        clock.observe(&remote);
        let next = clock.now_at(1_000);
        assert!(next > remote);
        assert_eq!((next.ms, next.counter), (9_000, 5));
    }
}
