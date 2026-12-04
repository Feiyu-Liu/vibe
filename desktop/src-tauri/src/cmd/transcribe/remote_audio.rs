//! Audio preparation before uploading a desktop job. Keep the source path for playback and export.
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::AtomicBool;

use eyre::{bail, ensure, Context, Result};
use tempfile::{Builder, TempPath};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub(super) fn requires_extraction(path: &Path) -> bool {
    // Container formats (including MOV, M4A and WebM) can carry video, cover art or attachments.
    // Unrecognised extensions take the extraction path too.
    !matches!(
        extension(path).as_str(),
        "wav" | "mp3" | "aac" | "flac" | "aif" | "aiff" | "opus"
    )
}

pub(super) async fn extract(ffmpeg: &Path, source: &Path, staging: &Path, abort: &AtomicBool) -> Result<TempPath> {
    let mp4 = matches!(extension(source).as_str(), "mp4" | "mov" | "m4v" | "m4a" | "m4b");
    // Copy AAC into an MP4 audio container to preserve codec delay/edit lists. Matroska
    // also accepts audio such as PCM and Vorbis that an M4A muxer cannot represent.
    let mut formats = Vec::new();
    if mp4 {
        formats.push((".m4a", "copy"));
    }
    formats.extend([(".mka", "copy"), (".mka", "flac")]);
    let mut last_error = String::new();
    for (suffix, codec) in formats {
        let out = Builder::new()
            .prefix("vibe-upload-audio-")
            .suffix(suffix)
            .tempfile_in(staging)?
            .into_temp_path();
        let (status, error) = run(ffmpeg, source, &out, codec, abort).await?;
        if status.success() {
            ensure!(out.metadata()?.len() > 0, "FFmpeg extracted an empty audio track");
            return Ok(out);
        }
        let lower = error.to_ascii_lowercase();
        if lower.contains("matches no streams") {
            bail!("No audio track found in the selected file");
        }
        if lower.contains("no space left") || lower.contains("not enough space") {
            bail!("Insufficient disk space to extract the audio: {error}");
        }
        last_error = error;
    }
    bail!("Could not extract audio for remote transcription: {last_error}")
}

async fn run(ffmpeg: &Path, source: &Path, output: &Path, codec: &str, abort: &AtomicBool) -> Result<(ExitStatus, String)> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:a",
            "-vn",
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-c:a",
            codec,
        ])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

    let mut child = cmd.spawn().wrap_err("Could not start FFmpeg to extract audio")?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let wait = async {
        tokio::select! {
            result = child.wait() => Ok(result?),
            () = super::aborted(abort) => {
                child.kill().await?;
                bail!("Audio extraction cancelled")
            }
        }
    };
    let read = async {
        // Drain while waiting: a corrupt frame may print an error for every packet.
        let mut tail = Vec::new();
        let mut buf = [0; 2048];
        loop {
            let n = stderr.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
            if tail.len() > 2048 {
                tail.drain(..tail.len() - 2048);
            }
        }
        Ok(String::from_utf8_lossy(&tail).trim().to_owned())
    };
    tokio::try_join!(wait, read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn copies_all_audio_tracks_and_releases_only_its_copy() {
        let Some(ffmpeg) = crate::ffmpeg::find_ffmpeg_path() else {
            return;
        };
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/fixtures/two-tracks.mp4");
        let scratch = tempdir().unwrap();
        let extracted = extract(&ffmpeg, &fixture, scratch.path(), &AtomicBool::new(false))
            .await
            .unwrap();
        let path = extracted.to_path_buf();
        let probe = Command::new(&ffmpeg)
            .args(["-hide_banner", "-i"])
            .arg(&path)
            .output()
            .await
            .unwrap();
        let info = String::from_utf8_lossy(&probe.stderr);
        assert_eq!(info.matches("Audio: aac").count(), 2, "{info}");
        assert!(!info.contains("Video:"), "{info}");
        drop(extracted);
        assert!(!path.exists());
        assert!(fixture.is_file());
    }
}
