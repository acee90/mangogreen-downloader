use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

use super::error::{DownloadError, Result};
use crate::models::{now_nanos, unique_output_path};

/// The temporary files of one job. They are removed when the job ends, however it ends.
pub struct Workspace {
    /// Holds HLS segments. Created on first use.
    dir: PathBuf,
    /// The unfinished output, beside its final place so that finishing is only a rename.
    part: PathBuf,
}

impl Workspace {
    pub fn new(state_dir: &Path, download_dir: &Path) -> Self {
        // Unique per job: a cancelled URL can be added again while the old job still cleans up.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = format!("{:x}-{}", now_nanos(), NEXT.fetch_add(1, Ordering::Relaxed));
        Self {
            dir: state_dir.join("tmp").join(&id),
            part: download_dir.join(format!("mangogreen-{id}.part")),
        }
    }

    pub fn part(&self) -> &Path {
        &self.part
    }

    pub async fn dir(&self) -> Result<&Path> {
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| DownloadError::Io("임시 폴더 생성", e))?;
        Ok(&self.dir)
    }

    /// Gives the finished output its final name, without replacing an existing file.
    pub async fn publish(&self, dir: &Path, stem: &str, ext: &str) -> Result<PathBuf> {
        // Jobs with the same title must not pick the same free name.
        static NAMING: Mutex<()> = Mutex::const_new(());
        let _naming = NAMING.lock().await;
        let (path, _) = unique_output_path(dir, stem, ext);
        tokio::fs::rename(&self.part, &path)
            .await
            .map_err(|e| DownloadError::Io("파일 저장", e))?;
        Ok(path)
    }

    /// Removes everything. A write that was under way when the job was cancelled can still
    /// add a file for a moment, so this tries again until nothing is left.
    pub async fn clean(&self) {
        for _ in 0..20 {
            self.remove();
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !self.dir.exists() && !self.part.exists() {
                return;
            }
        }
        tracing::warn!("Temporary files are left in {}", self.dir.display());
    }

    fn remove(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Covers an engine that shuts down in the middle of a job.
impl Drop for Workspace {
    fn drop(&mut self) {
        self.remove();
    }
}
