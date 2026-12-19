use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use lofty::file::FileType;
use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
use lofty::probe::Probe;

use crate::model::{Track, TrackSource};

const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "ogg", "opus", "wav", "aac", "wma", "ape", "alac", "aiff", "wv",
];

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn read_track_metadata(path: PathBuf) -> Track {
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();

    if let Ok(probe) = Probe::open(&path) {
        if let Ok(tagged) = probe.read() {
            let props = tagged.properties();
            let duration_ms = props.duration().as_millis() as u64;
            let audio_spec = match tagged.file_type() {
                FileType::Flac => Some("FLAC".to_string()),
                FileType::Wav => Some("WAV".to_string()),
                FileType::Opus => Some("OPUS".to_string()),
                FileType::Aiff => Some("AIFF".to_string()),
                _ => props
                    .audio_bitrate()
                    .filter(|&br| br > 0)
                    .map(|br| format!("{br}k"))
                    .or_else(|| {
                        path.extension()
                            .and_then(|e| e.to_str())
                            .map(|ext| ext.to_ascii_uppercase())
                    }),
            };
            let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
            let name = tag
                .and_then(|t| t.title().map(|s| s.into_owned()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| fallback_name.clone());
            let artist = tag
                .and_then(|t| t.artist().map(|s| s.into_owned()))
                .unwrap_or_default();
            let album = tag
                .and_then(|t| t.album().map(|s| s.into_owned()))
                .unwrap_or_default();

            return Track {
                source: TrackSource::Local(path),
                name,
                artist,
                album,
                duration_ms,
                audio_spec,
                cover_url: None,
            };
        }
    }

    let ext_spec = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.to_ascii_uppercase());

    Track {
        source: TrackSource::Local(path),
        name: fallback_name,
        artist: String::new(),
        album: String::new(),
        duration_ms: 0,
        audio_spec: ext_spec,
        cover_url: None,
    }
}

/// Extract embedded album cover bytes from a local audio file (MP3/FLAC/M4A/etc.) via `lofty`.
pub fn extract_local_cover_bytes(path: &Path) -> Option<Vec<u8>> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    tag.pictures().first().map(|pic| pic.data().to_vec())
}

fn collect_audio_paths(root: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            dirs.push(p);
        } else if p.is_file() && is_audio_file(&p) {
            files.push(p);
        }
    }
    files.sort();
    dirs.sort();
    out.extend(files);
    for d in dirs {
        collect_audio_paths(&d, out, depth + 1);
    }
}

/// Scan a local directory (or single audio file) on a blocking worker thread so the UI never stalls.
pub async fn scan_local_path(path: PathBuf) -> Result<Vec<Track>> {
    tokio::task::spawn_blocking(move || {
        if !path.exists() {
            return Err(anyhow!("路径不存在: {}", path.display()));
        }
        if path.is_file() {
            if is_audio_file(&path) {
                return Ok(vec![read_track_metadata(path)]);
            }
            return Err(anyhow!("不支持的音频文件: {}", path.display()));
        }

        let mut paths = Vec::new();
        collect_audio_paths(&path, &mut paths, 0);
        let tracks = paths.into_iter().map(read_track_metadata).collect();
        Ok(tracks)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_scan_local_dir_with_wav() {
        let dir = std::env::temp_dir().join(format!(
            "lisc-local-test-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let wav_path = dir.join("demo_track.wav");
        // Minimal valid 44-byte PCM WAV header + 4 bytes silence
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(40u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&(16u32).to_le_bytes());
        wav.extend_from_slice(&(1u16).to_le_bytes()); // PCM
        wav.extend_from_slice(&(1u16).to_le_bytes()); // mono
        wav.extend_from_slice(&(8000u32).to_le_bytes()); // sample rate
        wav.extend_from_slice(&(16000u32).to_le_bytes()); // byte rate
        wav.extend_from_slice(&(2u16).to_le_bytes()); // block align
        wav.extend_from_slice(&(16u16).to_le_bytes()); // bits
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(4u32).to_le_bytes());
        wav.extend_from_slice(&[0u8; 4]);
        fs::write(&wav_path, wav).unwrap();
        fs::write(dir.join("ignore.txt"), b"hello").unwrap();

        let tracks = scan_local_path(dir.clone()).await.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].name, "demo_track");
        assert_eq!(tracks[0].source, TrackSource::Local(wav_path));

        let _ = fs::remove_dir_all(&dir);
    }
}
