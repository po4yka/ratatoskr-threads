//! The content-addressed directory of raw evidence: provider answers and export archives.
//!
//! An object is written beside its final place and moved there when its digest is known, so a name
//! never leads to a part of an object. A second writer of the same content replaces it with the same
//! bytes, which also repairs an object that the disk damaged.

use sha2::{Digest as _, Sha256};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

/// How old an unfinished object is before nobody can still be writing it.
const ABANDONED_AFTER: Duration = Duration::from_hours(24);

/// Why raw evidence was not stored, read or deleted.
#[derive(Debug, thiserror::Error)]
pub enum RawObjectError {
    /// The directory could not be read or written.
    #[error("raw evidence storage failed")]
    Storage(#[from] std::io::Error),
    /// An object disagreed with the digest in its name.
    #[error("stored raw evidence disagrees with its content digest")]
    DigestMismatch,
    /// The object is larger than its limit.
    #[error("raw evidence exceeds its size limit")]
    TooLarge,
}

/// Why a received object was not stored.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReceiveObjectError {
    /// The sender stopped before the end.
    #[error("the object did not arrive")]
    Sender(#[source] std::io::Error),
    /// The bytes have another size or another digest than the sender declared.
    #[error("the object differs from its declaration")]
    Mismatch,
    /// The directory failed.
    #[error(transparent)]
    Storage(#[from] RawObjectError),
}

/// A bounded service-owned SHA-256 raw-evidence directory with immutable reused bodies.
#[derive(Debug, Clone)]
pub struct RawObjectStore {
    root: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredRaw {
    pub(crate) blob_ref: String,
    pub(crate) content_hash: Vec<u8>,
    pub(crate) byte_size: i64,
    pub(crate) media_type: &'static str,
}

/// An unfinished object. It is removed when its writer gives up, also when the task is cancelled.
struct Unfinished {
    path: PathBuf,
    file: fs::File,
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // After the move to the final place there is nothing here.
        let _ = std::fs::remove_file(&self.path);
    }
}

impl RawObjectStore {
    /// Creates a service-owned raw evidence store rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Stores one provider answer before anything reads it.
    pub(crate) async fn store(&self, bytes: &[u8]) -> Result<StoredRaw, RawObjectError> {
        let content_hash = Sha256::digest(bytes).to_vec();
        let byte_size = i64::try_from(bytes.len()).map_err(|_| RawObjectError::TooLarge)?;
        let mut unfinished = self.begin().await?;
        unfinished.file.write_all(bytes).await?;
        self.finish(unfinished, &content_hash).await?;
        Ok(StoredRaw {
            blob_ref: blob_ref(&content_hash),
            content_hash,
            byte_size,
            media_type: "application/json",
        })
    }

    /// Stores an archive of exactly `byte_size` bytes with the digest `content_hash` while it
    /// arrives. Of any other one nothing stays.
    pub(crate) async fn receive<R>(
        &self,
        reader: &mut R,
        content_hash: &[u8],
        byte_size: u64,
    ) -> Result<StoredRaw, ReceiveObjectError>
    where
        R: AsyncRead + Unpin,
    {
        let mut unfinished = self.begin().await?;
        let mut hasher = Sha256::new();
        let mut received = 0_u64;
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            let length = reader
                .read(&mut buffer)
                .await
                .map_err(ReceiveObjectError::Sender)?;
            let chunk = buffer.get(..length).unwrap_or_default();
            if chunk.is_empty() {
                break;
            }
            received = received.saturating_add(chunk.len() as u64);
            if received > byte_size {
                return Err(ReceiveObjectError::Mismatch);
            }
            hasher.update(chunk);
            unfinished
                .file
                .write_all(chunk)
                .await
                .map_err(RawObjectError::Storage)?;
        }
        if received != byte_size || hasher.finalize().as_slice() != content_hash {
            return Err(ReceiveObjectError::Mismatch);
        }
        self.finish(unfinished, content_hash).await?;
        Ok(StoredRaw {
            blob_ref: blob_ref(content_hash),
            content_hash: content_hash.to_vec(),
            byte_size: i64::try_from(byte_size).map_err(|_| RawObjectError::TooLarge)?,
            media_type: "application/zip",
        })
    }

    /// The path of an object whose reference names its digest. The object may be gone.
    pub(crate) fn path(
        &self,
        reference: &str,
        content_hash: &[u8],
    ) -> Result<PathBuf, RawObjectError> {
        if reference != blob_ref(content_hash) {
            return Err(RawObjectError::DigestMismatch);
        }
        Ok(self.place(content_hash))
    }

    /// Removes what a writer left behind whose process ended in the middle.
    pub(crate) async fn remove_abandoned(&self) -> Result<(), RawObjectError> {
        let mut entries = match fs::read_dir(self.root.join("tmp")).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = entries.next_entry().await? {
            let modified = entry.metadata().await?.modified()?;
            if modified.elapsed().is_ok_and(|age| age > ABANDONED_AFTER) {
                fs::remove_file(entry.path()).await?;
            }
        }
        Ok(())
    }

    /// Deletes one service-owned object only when its reference and current bytes match.
    pub(crate) async fn delete_if_matches(
        &self,
        blob_ref: &str,
        content_hash: &[u8],
    ) -> Result<(), RawObjectError> {
        let path = self.path(blob_ref, content_hash)?;
        if !fs::try_exists(&path).await? {
            return Ok(());
        }
        let (checked, expected) = (path.clone(), content_hash.to_vec());
        tokio::task::spawn_blocking(move || verify(&checked, &expected))
            .await
            .map_err(std::io::Error::other)??;
        fs::remove_file(&path).await?;
        if fs::try_exists(&path).await? {
            return Err(RawObjectError::Storage(std::io::Error::other(
                "deleted raw object remains present",
            )));
        }
        Ok(())
    }

    fn place(&self, content_hash: &[u8]) -> PathBuf {
        self.root.join("sha256").join(hex(content_hash))
    }

    async fn begin(&self) -> Result<Unfinished, RawObjectError> {
        let directory = self.root.join("tmp");
        fs::create_dir_all(&directory).await?;
        let path = directory.join(Uuid::now_v7().to_string());
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .await?;
        Ok(Unfinished { path, file })
    }

    async fn finish(
        &self,
        unfinished: Unfinished,
        content_hash: &[u8],
    ) -> Result<(), RawObjectError> {
        unfinished.file.sync_all().await?;
        let place = self.place(content_hash);
        fs::create_dir_all(self.root.join("sha256")).await?;
        fs::rename(&unfinished.path, place).await?;
        Ok(())
    }
}

/// Checks an object against its digest without holding it in memory. This blocks the thread.
pub(crate) fn verify(path: &Path, expected_hash: &[u8]) -> Result<(), RawObjectError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        hasher.update(buffer.get(..length).unwrap_or_default());
    }
    if hasher.finalize().as_slice() == expected_hash {
        Ok(())
    } else {
        Err(RawObjectError::DigestMismatch)
    }
}

fn blob_ref(content_hash: &[u8]) -> String {
    format!("threads-archive/raw/sha256/{}", hex(content_hash))
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(result, "{byte:02x}");
    }
    result
}
