use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;
use vellum_core::error::CoreError;
use vellum_core::types::validate_screen_filename;
use vellum_render::RenderedPng;

/// Content-addressed on-disk PNG cache storing `<sha256>.png` files with strict
/// filename validation (`INV-SEC-02`) and atomic writes.
#[derive(Debug, Clone)]
pub struct PngCache {
    dir: PathBuf,
}

impl PngCache {
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Atomically persists a rendered PNG as `<sha256>.png` and returns its filename.
    pub fn write_png(&self, png: &RenderedPng) -> io::Result<String> {
        let filename = format!("{}.png", png.sha256);
        let dest = self.dir.join(&filename);
        if dest.exists() {
            return Ok(filename);
        }
        let tmp = self
            .dir
            .join(format!(".tmp-{}-{}.png", png.sha256, Uuid::new_v4()));
        fs::write(&tmp, &png.bytes)?;
        fs::rename(&tmp, &dest)?;
        Ok(filename)
    }

    /// Checks whether `<sha256>.png` is present on disk.
    pub fn exists_hash(&self, sha256: &str) -> bool {
        let filename = format!("{sha256}.png");
        validate_screen_filename(&filename).is_ok() && self.dir.join(filename).is_file()
    }

    /// Reads a cached PNG by filename after validating `^[a-f0-9]{16,64}\.png$` (`INV-SEC-02`).
    pub fn read_png(&self, filename: &str) -> Result<Option<Vec<u8>>, CacheReadError> {
        validate_screen_filename(filename).map_err(CacheReadError::InvalidFilename)?;
        let path = self.dir.join(filename);
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CacheReadError::Io(e)),
        }
    }

    /// Removes unreferenced `<sha256>.png` files older than `min_age_secs` from the cache
    /// directory. Pass `min_age_secs = 0` during startup or explicit screen deletion.
    pub fn sweep_unreferenced(
        &self,
        live_hashes: &HashSet<String>,
        min_age_secs: u64,
    ) -> io::Result<usize> {
        let mut removed = 0usize;
        let min_age = Duration::from_secs(min_age_secs);
        let now = SystemTime::now();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if validate_screen_filename(name).is_err() {
                continue;
            }
            let stem = name.trim_end_matches(".png");
            if live_hashes.contains(stem) {
                continue;
            }
            if min_age_secs > 0
                && let Ok(meta) = entry.metadata()
                && let Ok(modified) = meta.modified()
                && let Ok(age) = now.duration_since(modified)
                && age < min_age
            {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CacheReadError {
    #[error(transparent)]
    InvalidFilename(CoreError),
    #[error("cache I/O error: {0}")]
    Io(io::Error),
}
