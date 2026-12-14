//! Where security records live. Records are small JSON strings under keys
//! like `admin` or `apikey/<id>`.
//!
//! - [`FileStore`]: a JSON file in the node's data directory (memory backend,
//!   single node). Written atomically, mode 0600 on Unix.
//! - The Cassandra backend implements [`SecretStore`] on the keyspace
//!   `kairos_security`, shared by every node (ADR 0006).

use async_trait::async_trait;
use kairox_core::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Every record as `(key, value)`.
    async fn list(&self) -> Result<Vec<(String, String)>>;
    /// One record, read from the store now (not a cache). The default
    /// scans [`SecretStore::list`].
    async fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.list().await?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v))
    }
    async fn put(&self, key: &str, value: &str) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
}

/// Records in memory only (tests).
#[derive(Default)]
pub struct MemorySecretStore(Mutex<BTreeMap<String, String>>);

#[async_trait]
impl SecretStore for MemorySecretStore {
    async fn list(&self) -> Result<Vec<(String, String)>> {
        Ok(self.0.lock().await.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    async fn put(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().await.insert(key.to_string(), value.to_string());
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().await.remove(key);
        Ok(())
    }
}

/// Records in one JSON file.
pub struct FileStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        FileStore { path: path.into(), lock: Mutex::new(()) }
    }

    fn read(path: &Path) -> Result<BTreeMap<String, String>> {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| Error::Storage(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn write(path: &Path, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let text = serde_json::to_string_pretty(map).map_err(|e| Error::Storage(e.to_string()))?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        {
            use std::io::Write;
            let mut f = opts.open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[async_trait]
impl SecretStore for FileStore {
    async fn list(&self) -> Result<Vec<(String, String)>> {
        let _g = self.lock.lock().await;
        Ok(Self::read(&self.path)?.into_iter().collect())
    }
    async fn put(&self, key: &str, value: &str) -> Result<()> {
        let _g = self.lock.lock().await;
        let mut m = Self::read(&self.path)?;
        m.insert(key.to_string(), value.to_string());
        Self::write(&self.path, &m)
    }
    async fn delete(&self, key: &str) -> Result<()> {
        let _g = self.lock.lock().await;
        let mut m = Self::read(&self.path)?;
        m.remove(key);
        Self::write(&self.path, &m)
    }
}
