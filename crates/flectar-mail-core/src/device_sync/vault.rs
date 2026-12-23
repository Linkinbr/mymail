//! What the sync password protects.
//!
//! Every record goes to Google Drive sealed under the vault's key: 32 random
//! bytes that the first device makes. The key itself sits in Drive too, in
//! the vault file, sealed under a key that Argon2id derives from the sync
//! password. A device that joins opens it once with the password and keeps
//! it in the system credential store, so changing the password seals the
//! same key again and leaves the other devices alone.
//!
//! Each seal has a key of its own, derived with a random salt, so its nonce
//! can stay zero.

use super::record::{RecordId, hex, unhex};
use crate::error::{CoreError, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rand::RngCore as _;
use ring::{aead, hkdf, hmac};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

/// The shortest sync password. Whoever reaches the user's Drive can try
/// passwords at leisure, only as fast as Argon2id lets them.
pub const MIN_PASSWORD_CHARS: usize = 8;

const FORMAT: u32 = 1;
/// What deriving the password's key costs: 64 MiB and three passes, about a
/// fifth of a second on a computer.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
/// The most a vault file may ask for, so a damaged one can't take the
/// device's memory.
const MAX_MEMORY_KIB: u32 = 1024 * 1024;
const MAX_PASSES: u32 = 64;
const MAX_LANES: u32 = 16;

const SALT_BYTES: usize = 32;
const LABEL: &[u8] = b"flectar-mail drive sync v1";

fn damaged() -> CoreError {
    CoreError::Other("the sync data in Google Drive is damaged".into())
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    rand::rng().fill_bytes(&mut bytes);
    bytes
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive(salt: &[u8], key: &[u8; 32], purpose: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(key)
        .expand(&[LABEL, purpose], Length(out.len()))
        .and_then(|key| key.fill(&mut out))
        .expect("32 bytes are within what HKDF-SHA256 gives");
    out
}

fn sealing_key(key: &[u8; 32], salt: &[u8]) -> aead::LessSafeKey {
    let key = derive(salt, key, b"seal");
    aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &key)
            .expect("the key is as long as the cipher asks"),
    )
}

/// Seals `plain` under `key`; `context` must be the same to open it.
fn seal(key: &[u8; 32], context: &[u8], plain: &[u8]) -> Vec<u8> {
    let salt: [u8; SALT_BYTES] = random();
    let mut data = plain.to_vec();
    sealing_key(key, &salt)
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key([0; aead::NONCE_LEN]),
            aead::Aad::from(context),
            &mut data,
        )
        .expect("a sync file is far below the cipher's limit");
    let mut sealed = salt.to_vec();
    sealed.append(&mut data);
    sealed
}

fn open(key: &[u8; 32], context: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (salt, data) = sealed.split_at_checked(SALT_BYTES)?;
    let mut data = data.to_vec();
    let plain = sealing_key(key, salt)
        .open_in_place(
            aead::Nonce::assume_unique_for_key([0; aead::NONCE_LEN]),
            aead::Aad::from(context),
            &mut data,
        )
        .ok()?
        .len();
    data.truncate(plain);
    Some(data)
}

/// The vault's keys, as a device that syncs holds them.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Keys {
    /// Tells this vault from one made after it was deleted.
    pub vault: RecordId,
    master: [u8; 32],
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys").finish_non_exhaustive()
    }
}

impl Keys {
    pub fn random() -> Self {
        Self {
            vault: random(),
            master: random(),
        }
    }

    /// The keys as the credential store keeps them.
    pub fn encode(&self) -> String {
        let mut bytes = self.vault.to_vec();
        bytes.extend_from_slice(&self.master);
        STANDARD.encode(bytes)
    }

    pub fn decode(text: &str) -> Option<Self> {
        let bytes = STANDARD.decode(text).ok()?;
        let (vault, master) = bytes.split_at_checked(16)?;
        Some(Self {
            vault: vault.try_into().ok()?,
            master: master.try_into().ok()?,
        })
    }

    fn key(&self, purpose: &[u8]) -> [u8; 32] {
        derive(&self.vault, &self.master, purpose)
    }

    /// The id of the record of an item known by its name, such as a
    /// preference: the same on every device, and telling nothing without
    /// the keys.
    pub fn named_record_id(&self, name: &str) -> RecordId {
        let mut id = [0; 16];
        id.copy_from_slice(&self.digest(b"record", name.as_bytes())[..16]);
        id
    }

    fn digest(&self, purpose: &[u8], data: &[u8]) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key(purpose));
        let mut out = [0; 32];
        out.copy_from_slice(hmac::sign(&key, data).as_ref());
        out
    }

    /// Shows when a secret changes, and gives nothing of it away without the
    /// keys.
    pub fn fingerprint(&self, secret: &[u8]) -> Vec<u8> {
        self.digest(b"fingerprint", secret).to_vec()
    }

    /// Seals a password or sign-in for a record: the app's database and the
    /// records only ever hold it sealed.
    pub fn seal_secret(&self, secret: &[u8]) -> String {
        STANDARD.encode(seal(&self.key(b"secret"), &self.vault, secret))
    }

    pub fn open_secret(&self, sealed: &str) -> Result<Vec<u8>> {
        STANDARD
            .decode(sealed)
            .ok()
            .and_then(|data| open(&self.key(b"secret"), &self.vault, &data))
            .ok_or_else(|| CoreError::Other("a sealed sign-in does not open".into()))
    }

    /// Seals what `device` puts in its file.
    pub fn seal_file(&self, device: &RecordId, plain: &[u8]) -> Vec<u8> {
        seal(&self.key(b"device file"), device, plain)
    }

    /// Opens the file of `device`: `None` when it was made under other keys,
    /// for another device, or was changed since.
    pub fn open_file(&self, device: &RecordId, sealed: &[u8]) -> Option<Vec<u8>> {
        open(&self.key(b"device file"), device, sealed)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kdf {
    algorithm: String,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    salt: String,
}

/// The vault file, as Drive holds it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VaultFile {
    format: u32,
    /// The vault's id, in hex.
    id: String,
    kdf: Kdf,
    /// The master key, sealed under the password's key.
    key: String,
}

impl VaultFile {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file: Self = serde_json::from_slice(bytes).map_err(|_| damaged())?;
        if file.format != FORMAT {
            return Err(CoreError::Other(
                "a newer version of the app keeps the sync data in Google Drive: update this one"
                    .into(),
            ));
        }
        Ok(file)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    pub fn vault(&self) -> Option<RecordId> {
        unhex(&self.id)
    }

    /// Seals `keys` under `password`. Takes a moment, and memory: call it
    /// off the async threads.
    pub fn seal(keys: &Keys, password: &str) -> Result<Self> {
        let salt: [u8; SALT_BYTES] = random();
        let kdf = Kdf {
            algorithm: "argon2id".into(),
            memory_kib: MEMORY_KIB,
            passes: PASSES,
            lanes: 1,
            salt: STANDARD.encode(salt),
        };
        let key = password_key(&kdf, password)?;
        Ok(Self {
            format: FORMAT,
            id: hex(&keys.vault),
            kdf,
            key: STANDARD.encode(seal(&key, &keys.vault, &keys.master)),
        })
    }

    /// The keys, or `None` when `password` isn't the one that sealed them.
    /// As slow as [`Self::seal`].
    pub fn open(&self, password: &str) -> Result<Option<Keys>> {
        let vault = self.vault().ok_or_else(damaged)?;
        let sealed = STANDARD.decode(&self.key).map_err(|_| damaged())?;
        let key = password_key(&self.kdf, password)?;
        let Some(master) = open(&key, &vault, &sealed) else {
            return Ok(None);
        };
        Ok(Some(Keys {
            vault,
            master: master.try_into().map_err(|_| damaged())?,
        }))
    }
}

fn password_key(kdf: &Kdf, password: &str) -> Result<[u8; 32]> {
    let salt = STANDARD.decode(&kdf.salt).map_err(|_| damaged())?;
    if kdf.algorithm != "argon2id"
        || kdf.memory_kib > MAX_MEMORY_KIB
        || kdf.passes > MAX_PASSES
        || kdf.lanes > MAX_LANES
    {
        return Err(damaged());
    }
    let params = argon2::Params::new(kdf.memory_kib, kdf.passes, kdf.lanes, Some(32))
        .map_err(|_| damaged())?;
    // Keyboards compose accents differently from one system to another.
    let password: String = password.nfkc().collect();
    let mut key = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt, &mut key)
        .map_err(|_| damaged())?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_password_opens_the_vault() {
        let keys = Keys::random();
        let file = VaultFile::seal(&keys, "correct horse").unwrap();
        let stored = file.to_bytes().unwrap();
        // The file gives nothing of the keys away.
        let text = String::from_utf8(stored.clone()).unwrap();
        assert!(!text.contains(&STANDARD.encode(keys.master)));

        let file = VaultFile::parse(&stored).unwrap();
        assert_eq!(file.vault(), Some(keys.vault));
        assert_eq!(file.open("correct horse").unwrap(), Some(keys.clone()));
        assert_eq!(file.open("wrong horse").unwrap(), None);

        // A new password seals the same keys.
        let changed = VaultFile::seal(&keys, "battery staple").unwrap();
        assert_eq!(changed.open("battery staple").unwrap(), Some(keys));
        assert_eq!(changed.open("correct horse").unwrap(), None);
    }

    #[test]
    fn a_password_typed_on_another_system_is_the_same() {
        let keys = Keys::random();
        // "é" as one character, and as "e" with an accent after it.
        let file = VaultFile::seal(&keys, "caf\u{e9} forte").unwrap();
        assert_eq!(file.open("cafe\u{301} forte").unwrap(), Some(keys));
    }

    #[test]
    fn a_vault_file_that_asks_for_too_much_memory_is_refused() {
        let mut file = VaultFile::seal(&Keys::random(), "correct horse").unwrap();
        file.kdf.memory_kib = MAX_MEMORY_KIB + 1;
        assert!(file.open("correct horse").is_err());
        file.format = FORMAT + 1;
        assert!(VaultFile::parse(&file.to_bytes().unwrap()).is_err());
        assert!(VaultFile::parse(b"{}").is_err());
    }

    #[test]
    fn a_device_file_opens_only_as_that_devices_and_unchanged() {
        let keys = Keys::random();
        let sealed = keys.seal_file(&[1; 16], b"state");
        assert_eq!(
            keys.open_file(&[1; 16], &sealed).as_deref(),
            Some(b"state".as_slice())
        );
        assert_eq!(keys.open_file(&[2; 16], &sealed), None);
        assert_eq!(Keys::random().open_file(&[1; 16], &sealed), None);
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(keys.open_file(&[1; 16], &changed), None);
        assert_eq!(keys.open_file(&[1; 16], b"short"), None);
        // Sealed again, it looks different.
        assert_ne!(keys.seal_file(&[1; 16], b"state"), sealed);
    }

    #[test]
    fn secrets_and_names_follow_the_keys() {
        let keys = Keys::random();
        let sealed = keys.seal_secret(b"password");
        assert!(!sealed.contains("password"));
        assert_eq!(keys.open_secret(&sealed).unwrap(), b"password");
        assert!(Keys::random().open_secret(&sealed).is_err());

        let restored = Keys::decode(&keys.encode()).unwrap();
        assert_eq!(restored, keys);
        assert_eq!(
            restored.named_record_id("pref:theme"),
            keys.named_record_id("pref:theme")
        );
        assert_ne!(
            keys.named_record_id("pref:theme"),
            keys.named_record_id("pref:language")
        );
        assert_ne!(
            Keys::random().named_record_id("pref:theme"),
            keys.named_record_id("pref:theme")
        );
        assert_eq!(keys.fingerprint(b"a"), restored.fingerprint(b"a"));
        assert_ne!(keys.fingerprint(b"a"), keys.fingerprint(b"b"));
        assert_eq!(Keys::decode("AAAA"), None);
    }
}
