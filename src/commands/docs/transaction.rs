//! Cooperative writer serialization and no-follow, generation-checked atomic replacement.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::policy::{MAX_POLICY_BYTES, POLICY_PATH};

pub(super) struct Transaction {
    directory: File,
    path: PathBuf,
    original: Option<Capture>,
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // A concurrent fork may briefly retain a descriptor before exec closes it. Explicitly
        // release the shared open-file lock rather than relying on the last descriptor closing.
        let _ = fs2::FileExt::unlock(&self.directory);
    }
}

#[derive(PartialEq)]
struct Capture {
    bytes: Vec<u8>,
    // Generation metadata detects concurrent replacement, including equal-content rewrites.
    generation: (u64, u64, u64, i64, i64, i64, i64, u32),
}

impl Transaction {
    pub(super) fn capture(root: &Path) -> Result<Self> {
        let directory = File::open(root).context("open configuration directory")?;
        fs2::FileExt::try_lock_exclusive(&directory)
            .context("another documentation editor holds the repository lock; retry")?;
        let path = root.join(POLICY_PATH);
        let original = read(&path)?;
        Ok(Self {
            directory,
            path,
            original,
        })
    }

    pub(super) fn bytes(&self) -> Option<&[u8]> {
        self.original
            .as_ref()
            .map(|capture| capture.bytes.as_slice())
    }

    pub(super) fn publish(&self, candidate: &[u8]) -> Result<()> {
        if self.bytes() == Some(candidate) {
            return Ok(());
        }
        let temporary = self.prepare(candidate)?;
        ensure!(
            read(&self.path)? == self.original,
            "configuration changed during documentation edit; retry"
        );
        if self.original.is_some() {
            temporary.persist(&self.path).map_err(|error| error.error)?;
        } else {
            temporary
                .persist_noclobber(&self.path)
                .map_err(|error| error.error)?;
        }
        self.directory
            .sync_all()
            .context("sync configuration directory")?;
        Ok(())
    }

    fn prepare(&self, candidate: &[u8]) -> Result<tempfile::NamedTempFile> {
        let parent = self.path.parent().context("configuration has no parent")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        if let Some(original) = &self.original {
            temporary
                .as_file()
                .set_permissions(fs::Permissions::from_mode(original.generation.7))?;
        }
        temporary.write_all(candidate)?;
        temporary.as_file().sync_all()?;
        Ok(temporary)
    }
}

fn read(path: &Path) -> Result<Option<Capture>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("inspect configuration"),
    };
    ensure!(
        metadata.is_file(),
        "configuration must be a regular file, not a symlink"
    );
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .context("open configuration without following symlinks")?;
    ensure!(
        metadata.len() <= MAX_POLICY_BYTES as u64,
        "configuration exceeds {MAX_POLICY_BYTES} bytes"
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take((MAX_POLICY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_POLICY_BYTES,
        "configuration exceeds {MAX_POLICY_BYTES} bytes"
    );
    let generation = generation(&metadata);
    ensure!(
        generation == self::generation(&file.metadata()?)
            && generation == self::generation(&fs::symlink_metadata(path)?),
        "configuration changed while reading; retry"
    );
    Ok(Some(Capture { bytes, generation }))
}

fn generation(metadata: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64, u32) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.mode(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_helpers_and_refuses_concurrent_edits_and_replacements() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(POLICY_PATH);
        fs::write(&path, b"original").unwrap();
        let transaction = Transaction::capture(root.path()).unwrap();
        assert!(Transaction::capture(root.path()).is_err());
        fs::write(&path, b"concurrent edit").unwrap();
        assert!(transaction.publish(b"candidate").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"concurrent edit");
        // A duplicate descriptor models a child retaining the open file across a fork.
        let inherited_descriptor = transaction.directory.try_clone().unwrap();
        drop(transaction);
        let transaction = Transaction::capture(root.path()).unwrap();
        drop(inherited_descriptor);
        fs::rename(&path, root.path().join("old")).unwrap();
        fs::write(&path, b"concurrent edit").unwrap();
        assert!(transaction.publish(b"candidate").is_err());
        drop(transaction);
        fs::remove_file(&path).unwrap();
        let transaction = Transaction::capture(root.path()).unwrap();
        fs::write(&path, b"created concurrently").unwrap();
        assert!(transaction.publish(b"candidate").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"created concurrently");
    }
}
