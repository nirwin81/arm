//! Collecting the audio files to process.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// File extensions treated as audio when walking a directory.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "spx", "m4a", "m4b", "m4p", "mp4", "aac", "ape", "wv",
    "mpc", "wav", "aif", "aiff", "aifc",
];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(is_audio_extension)
        .unwrap_or(false)
}

/// True if `ext` (without the dot, any case) is one the tool processes.
pub fn is_audio_extension(ext: &str) -> bool {
    AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(ext))
}

/// Recursively collect audio files under `dir`, sorted for stable output.
///
/// Symlinked directories are not followed, which avoids cycles. Unreadable
/// subdirectories are reported through `on_error` and skipped.
pub fn collect_audio_files(
    dir: &Path,
    on_error: &mut dyn FnMut(&Path, io::Error),
) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut first = true;

    while let Some(current) = stack.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            // Failing to read the root directory is fatal; deeper failures are not.
            Err(e) if first => return Err(e),
            Err(e) => {
                on_error(&current, e);
                continue;
            }
        };
        first = false;

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    on_error(&current, e);
                    continue;
                }
            };
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(e) => {
                    on_error(&path, e);
                    continue;
                }
            };
            if file_type.is_dir() {
                stack.push(path);
            } else if (file_type.is_file() || file_type.is_symlink()) && is_audio_file(&path) {
                files.push(path);
            }
        }
    }

    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_extensions_case_insensitively() {
        assert!(is_audio_file(Path::new("song.MP3")));
        assert!(is_audio_file(Path::new("dir/song.flac")));
        assert!(!is_audio_file(Path::new("cover.jpg")));
        assert!(!is_audio_file(Path::new("noext")));
    }
}
