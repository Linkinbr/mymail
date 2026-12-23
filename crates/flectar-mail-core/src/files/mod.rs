//! Names, limits and copies of the files that mail carries.
pub mod progress;

use crate::error::{CoreError, Result};
use std::path::Path;

pub const MAX_TRANSFER: usize = 512 * 1024 * 1024;

fn err(message: impl Into<String>) -> CoreError {
    CoreError::Other(message.into())
}

/// Only a leaf name: never allow remote names to become local paths.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(err(
            "Enter a file name of 1–255 bytes without slashes or control characters.",
        ));
    }
    Ok(())
}

/// Attachment downloads use the existing single-flight cache, then copy via a
/// sibling temporary file so cancellation cannot leave a partial destination.
pub async fn save_cached_file(source: &Path, destination: &Path) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let metadata = tokio::fs::metadata(source).await?;
    if !metadata.is_file() {
        return Err(err("Select a regular file."));
    }
    let progress = progress::begin(3, metadata.len());
    let mut source = tokio::fs::File::open(source)
        .await?
        .take(MAX_TRANSFER as u64 + 1);
    let temp = tempfile::NamedTempFile::new_in(
        destination
            .parent()
            .ok_or_else(|| err("Invalid destination."))?,
    )?;
    let mut file = tokio::fs::File::from_std(temp.reopen()?);
    let mut count = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = source.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).await?;
        count += read as u64;
        if let Some(p) = &progress {
            p.advance(read as u64);
        }
    }
    if count > MAX_TRANSFER as u64 {
        return Err(err("File exceeds the download limit."));
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    persist_new(temp, destination)
}

/// Moves a finished temporary file into place without replacing an existing
/// file; persist_noclobber closes the TOCTOU race where the filesystem can.
fn persist_new(temp: tempfile::NamedTempFile, destination: &Path) -> Result<()> {
    persist_or_rename(temp.persist_noclobber(destination), destination)
}

/// A no-clobber move needs RENAME_NOREPLACE or a hard link. Flatpak's document
/// portal refuses hard links, and eCryptfs, NFS or ntfs-3g underneath reject
/// the flag, so a plain rename finishes the save while the name is still free.
fn persist_or_rename(
    attempt: std::result::Result<std::fs::File, tempfile::PersistError>,
    destination: &Path,
) -> Result<()> {
    let failed = match attempt {
        Ok(_) => return Ok(()),
        Err(failed) => failed,
    };
    let free = failed.error.kind() != std::io::ErrorKind::AlreadyExists
        && std::fs::symlink_metadata(destination)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    let result = if free {
        failed.file.persist(destination).map(drop)
    } else {
        Err(failed)
    };
    result.map_err(|e| err(format!("Could not save file: {}", e.error)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_path_names() {
        for name in ["", ".", "..", "../secret", "a/b", "a\\b", "a\n"] {
            assert!(validate_name(name).is_err());
        }
        assert!(validate_name("Résumé & budget.pdf").is_ok());
    }
    #[tokio::test]
    async fn save_does_not_clobber() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        let replacement = dir.path().join("replacement");
        std::fs::write(&original, b"original").unwrap();
        std::fs::write(&replacement, b"replacement").unwrap();
        let path = dir.path().join("file");
        save_cached_file(&original, &path).await.unwrap();
        assert!(save_cached_file(&replacement, &path).await.is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }
    // A finished temporary file whose no-clobber move failed the way a hard
    // link does through Flatpak's document portal.
    fn refused_move(dir: &Path) -> std::result::Result<std::fs::File, tempfile::PersistError> {
        let mut temp = tempfile::NamedTempFile::new_in(dir).unwrap();
        std::io::Write::write_all(&mut temp, b"saved").unwrap();
        Err(tempfile::PersistError {
            error: std::io::ErrorKind::PermissionDenied.into(),
            file: temp,
        })
    }
    #[test]
    fn save_renames_when_noclobber_is_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        persist_or_rename(refused_move(dir.path()), &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"saved");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn rename_fallback_does_not_clobber() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, b"original").unwrap();
        assert!(persist_or_rename(refused_move(dir.path()), &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
