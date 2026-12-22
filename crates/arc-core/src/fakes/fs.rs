//! Deterministic in-memory [`Fs`] implementation for tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arc_safety::ScannedFile;

use crate::error::CoreError;
use crate::traits::Fs;

#[derive(Debug)]
struct FakeFsState {
    files: BTreeMap<PathBuf, Vec<u8>>,
    dirs: Vec<PathBuf>,
    available_space: u64,
    fail_create_dir: Option<String>,
}

/// Deterministic in-memory [`Fs`] implementation.
#[derive(Debug, Clone)]
pub struct FakeFs {
    inner: Arc<Mutex<FakeFsState>>,
}

impl Default for FakeFs {
    fn default() -> Self {
        Self::new(u64::MAX)
    }
}

impl FakeFs {
    /// Creates an empty in-memory filesystem with `available_space` free bytes.
    #[must_use]
    pub fn new(available_space: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeFsState {
                files: BTreeMap::new(),
                dirs: Vec::new(),
                available_space,
                fail_create_dir: None,
            })),
        }
    }

    /// Inserts or replaces an in-memory file.
    pub fn insert_file(&self, path: impl Into<PathBuf>, contents: Vec<u8>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.insert(path.into(), contents);
    }

    /// Adjusts reported free disk space.
    pub fn set_available_space(&self, bytes: u64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.available_space = bytes;
    }

    /// Injects an error on subsequent `create_dir_all` calls (pass `None` to clear).
    pub fn set_create_dir_failure(&self, err: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_create_dir = err;
    }

    /// Returns stored bytes for `path`, if present.
    #[must_use]
    pub fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.get(path).cloned()
    }
}

impl Fs for FakeFs {
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(bytes) = guard.files.get(path) {
            let name = path.file_name().ok_or_else(|| {
                CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                    "missing file name".to_owned(),
                ))
            })?;
            return Ok(vec![ScannedFile {
                rel_path: PathBuf::from(name),
                abs_path: path.to_path_buf(),
                size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                is_dir: false,
            }]);
        }

        let mut matched = Vec::new();
        for (file_path, bytes) in &guard.files {
            if let Ok(rel) = file_path.strip_prefix(path)
                && !rel.as_os_str().is_empty()
            {
                matched.push(ScannedFile {
                    rel_path: rel.to_path_buf(),
                    abs_path: file_path.clone(),
                    size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    is_dir: false,
                });
            }
        }

        if matched.is_empty() {
            return Err(CoreError::Safety(arc_safety::SafetyError::PathNotFound {
                path: path.to_path_buf(),
            }));
        }
        Ok(matched)
    }

    fn available_space(&self, _dir: &Path) -> Result<u64, CoreError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(guard.available_space)
    }

    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(msg) = &guard.fail_create_dir {
            return Err(CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                msg.clone(),
            )));
        }
        guard.dirs.push(dir.to_path_buf());
        Ok(())
    }

    fn exists(&self, path: &Path) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.contains_key(path) || guard.dirs.iter().any(|d| d == path)
    }
}
