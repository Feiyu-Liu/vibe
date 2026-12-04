//! Per-request scratch directories. An OS file lock lets cleanup distinguish a
//! live upload or decode (including in another server process) from a crash.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::{error, AppState};

#[derive(Clone)]
pub(super) struct TranscriptionFiles(PathBuf);

pub(super) struct JobFiles {
    dir: tempfile::TempDir,
    _lease: File,
}

impl JobFiles {
    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }
}

#[derive(Default, serde::Serialize, utoipa::ToSchema)]
pub(super) struct CleanupResult {
    removed_files: u64,
    removed_bytes: u64,
}

impl TranscriptionFiles {
    pub(super) fn new() -> io::Result<Self> {
        #[cfg(unix)]
        let name = format!("vibe-server-transcriptions-{}", unsafe { libc::geteuid() });
        #[cfg(not(unix))]
        let name = "vibe-server-transcriptions";
        let dir = std::env::temp_dir().join(name);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(err) = builder.create(&dir) {
            if err.kind() != ErrorKind::AlreadyExists {
                return Err(err);
            }
        }
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() {
            return Err(io::Error::other("invalid transcription scratch directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
                return Err(io::Error::other(
                    "transcription scratch directory must be private to the server user",
                ));
            }
        }
        Ok(Self(dir))
    }

    // Coordinate publication of a newly created job and its lease with cleanup.
    fn directory_lock(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.join(".lock"))?;
        file.lock()?;
        Ok(file)
    }

    pub(super) fn begin(&self) -> io::Result<JobFiles> {
        let _lock = self.directory_lock()?;
        let dir = tempfile::Builder::new().prefix("job-").tempdir_in(&self.0)?;
        let lease = File::create_new(dir.path().join(".lease"))?;
        lease.lock()?;
        Ok(JobFiles { dir, _lease: lease })
    }

    fn cleanup(&self) -> io::Result<CleanupResult> {
        let _lock = self.directory_lock()?;
        let mut result = CleanupResult::default();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with("job-") || !entry.file_type()?.is_dir() {
                continue;
            }
            // A completed job may have just dropped its TempDir.
            if let Err(err) = clean_job(&entry.path(), &mut result) {
                if err.kind() != ErrorKind::NotFound {
                    return Err(err);
                }
            }
        }
        Ok(result)
    }
}

fn clean_job(dir: &Path, result: &mut CleanupResult) -> io::Result<()> {
    let marker = dir.join(".lease");
    if !fs::symlink_metadata(&marker)?.is_file() {
        return Ok(());
    }
    let lease = OpenOptions::new().read(true).write(true).open(&marker)?;
    match lease.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(err)) => return Err(err),
    }
    let mut has_other_entries = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".lease" {
            continue;
        }
        if entry.file_type()?.is_file()
            && (name.starts_with("vibe-upload-") || (name.starts_with("vibe-") && name.ends_with(".wav")))
        {
            let bytes = entry.metadata()?.len();
            fs::remove_file(entry.path())?;
            result.removed_files += 1;
            result.removed_bytes += bytes;
        } else {
            has_other_entries = true;
        }
    }
    if !has_other_entries {
        drop(lease);
        fs::remove_file(marker)?;
        fs::remove_dir(dir)?;
    }
    Ok(())
}

#[utoipa::path(delete, path = "/v1/transcription-files", responses(
    (status = 200, description = "Unused uploaded media and decoded audio removed", body = CleanupResult),
    (status = 401, description = "Invalid or missing bearer token", body = super::ErrorResponse),
    (status = 500, description = "Cleanup failed", body = super::ErrorResponse)
))]
pub(super) async fn clear(State(state): State<AppState>) -> Response {
    match tokio::task::spawn_blocking(move || state.files.cleanup()).await {
        Ok(Ok(result)) => Json(result).into_response(),
        Ok(Err(err)) => error(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", &err.to_string()),
        Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, "cleanup_failed", &err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_abandoned_transcription_files() {
        let root = tempfile::tempdir().unwrap();
        let files = TranscriptionFiles(root.path().to_owned());
        let active = files.begin().unwrap();
        let active_upload = active.path().join("vibe-upload-live");
        fs::write(&active_upload, b"active").unwrap();
        let abandoned = files.begin().unwrap().dir.keep(); // Releases the job's OS lease.
        fs::write(abandoned.join("vibe-upload-abc"), b"data").unwrap();
        fs::write(abandoned.join("vibe-abc.wav"), b"decoded").unwrap();
        let outside = root.path().join("original.mp4");
        fs::write(&outside, b"original").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, abandoned.join("vibe-link.wav")).unwrap();
        let result = files.cleanup().unwrap();
        assert_eq!((result.removed_files, result.removed_bytes), (2, 11));
        assert_eq!(fs::read(active_upload).unwrap(), b"active");
        assert_eq!(fs::read(outside).unwrap(), b"original");
        assert_eq!(files.cleanup().unwrap().removed_files, 0);
    }
}
