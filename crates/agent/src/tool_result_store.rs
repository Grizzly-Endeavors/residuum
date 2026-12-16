use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use residuum_inference::ImageData;
use tokio::io::AsyncWriteExt;

pub const HISTORY_RESULT_MAX_CHARS: usize = 32_000;

const HEAD_CHARS: usize = 8_000;

const TAIL_CHARS: usize = 4_000;

const RETENTION: Duration = Duration::from_hours(7 * 24);

#[derive(Debug, Clone)]
pub struct ToolResultStore {
    root: PathBuf,
    dir: PathBuf,
}

impl ToolResultStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, agent: &str) -> Self {
        let root = root.into();
        let dir = root.join(agent);
        Self { root, dir }
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) async fn keep_for_history(
        &self,
        output: String,
        tool_name: &str,
        tool_call_id: &str,
    ) -> String {
        if output.len() <= HISTORY_RESULT_MAX_CHARS
            || output.chars().count() <= HISTORY_RESULT_MAX_CHARS
        {
            return output;
        }
        let name = file_name(tool_name, tool_call_id, ".txt");
        match self.save(output.as_bytes(), &name).await {
            Ok(path) => {
                tracing::debug!(
                    tool_name,
                    tool_call_id,
                    chars = output.chars().count(),
                    path = %path.display(),
                    "saved an oversized tool result to a file and kept an excerpt in history"
                );
                self.sweep_in_background();
                excerpt(&output, &path)
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    tool_name,
                    tool_call_id,
                    dir = %self.dir.display(),
                    "failed to save an oversized tool result; keeping the full result in history"
                );
                output
            }
        }
    }

    /// Save each image a tool returned to a file and say where, so the agent
    /// can pass it on (to `send_message`'s `file_path`, say): the model sees
    /// an image, but has no other way to name it. Returns one line per image,
    /// to append to the tool's result.
    pub(crate) async fn save_images(
        &self,
        images: &[ImageData],
        tool_name: &str,
        tool_call_id: &str,
    ) -> String {
        let mut notes = Vec::with_capacity(images.len());
        for (n, image) in images.iter().enumerate() {
            let name = file_name(
                tool_name,
                tool_call_id,
                &format!("-{}.{}", n + 1, image_extension(image.request_media_type())),
            );
            let saved = match base64::engine::general_purpose::STANDARD.decode(&image.data) {
                Ok(bytes) => self.save(&bytes, &name).await,
                Err(e) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            };
            notes.push(match saved {
                Ok(path) => {
                    tracing::debug!(
                        tool_name,
                        tool_call_id,
                        path = %path.display(),
                        "saved an image a tool returned to a file"
                    );
                    format!(
                        "[Image saved at {}. To send it to someone, pass this path as \
                         send_message's file_path.]",
                        path.display()
                    )
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        tool_name,
                        tool_call_id,
                        dir = %self.dir.display(),
                        "failed to save an image a tool returned"
                    );
                    format!("[The image couldn't be saved to a file, so it can't be sent on: {e}]")
                }
            });
        }
        if !images.is_empty() {
            self.sweep_in_background();
        }
        notes.join("\n")
    }

    fn sweep_in_background(&self) {
        let store = self.clone();
        drop(residuum_core::util::spawn_in_span(async move {
            store.sweep_expired().await;
        }));
    }

    async fn save(&self, bytes: &[u8], name: &str) -> std::io::Result<PathBuf> {
        tokio::fs::create_dir_all(&self.dir).await?;
        let path = self.dir.join(name);
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        Ok(path)
    }

    pub async fn sweep_expired(&self) -> usize {
        let cutoff = SystemTime::now()
            .checked_sub(RETENTION)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        self.sweep_before(cutoff).await
    }

    async fn sweep_before(&self, cutoff: SystemTime) -> usize {
        let mut removed = 0;
        let mut agent_dirs = Vec::new();
        for entry in list_dir(&self.root).await {
            match entry.file_type().await {
                Ok(kind) if kind.is_dir() => agent_dirs.push(entry.path()),
                Ok(kind) if kind.is_file() => {
                    removed += usize::from(remove_if_expired(&entry.path(), cutoff).await);
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(
                    error = %e,
                    path = %entry.path().display(),
                    "failed to inspect a saved tool result entry"
                ),
            }
        }
        for dir in agent_dirs {
            for entry in list_dir(&dir).await {
                if entry.file_type().await.is_ok_and(|kind| kind.is_file()) {
                    removed += usize::from(remove_if_expired(&entry.path(), cutoff).await);
                }
            }
        }
        if removed > 0 {
            tracing::debug!(
                removed,
                root = %self.root.display(),
                "deleted expired saved tool results"
            );
        }
        removed
    }
}

async fn list_dir(dir: &Path) -> Vec<tokio::fs::DirEntry> {
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::warn!(error = %e, dir = %dir.display(), "failed to list saved tool results");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => out.push(entry),
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, dir = %dir.display(), "failed to list saved tool results");
                break;
            }
        }
    }
    out
}

async fn remove_if_expired(path: &Path, cutoff: SystemTime) -> bool {
    let modified = match tokio::fs::metadata(path).await.and_then(|m| m.modified()) {
        Ok(modified) => modified,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "failed to read a saved tool result's age");
            return false;
        }
    };
    if modified >= cutoff {
        return false;
    }
    match tokio::fs::remove_file(path).await {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "failed to delete an expired saved tool result");
            false
        }
    }
}

/// `suffix` follows the call id: `.txt` for a result, `-<n>.<ext>` for an
/// image.
fn file_name(tool_name: &str, tool_call_id: &str, suffix: &str) -> String {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.9fZ");
    format!(
        "{stamp}-{}-{}{suffix}",
        file_name_part(tool_name),
        file_name_part(tool_call_id)
    )
}

fn image_extension(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

fn file_name_part(part: &str) -> String {
    part.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect()
}

fn excerpt(output: &str, path: &Path) -> String {
    let head_end = head_end(output);
    let tail_start = tail_start(output).max(head_end);
    let head = output.get(..head_end).unwrap_or_default();
    let tail = output.get(tail_start..).unwrap_or_default();
    let before_tail = output.get(..tail_start).unwrap_or_default();

    let total_chars = output.chars().count();
    let total_lines = output.lines().count();
    let first_omitted = head.matches('\n').count() + 1;
    let newlines_before_tail = before_tail.matches('\n').count();
    let last_omitted = if before_tail.ends_with('\n') {
        newlines_before_tail
    } else {
        newlines_before_tail + 1
    };
    // One read_file call over the whole omitted range would be as long as
    // the result itself and get cut again, so the note points at a paged read:
    // each read_file page fits under the threshold and names the next offset.
    let how_to_read = if first_omitted >= last_omitted {
        format!(
            "Part of line {first_omitted} is left out here; read it with exec (for example \
             cut -c or head -c), since read_file cuts long lines."
        )
    } else {
        format!(
            "Lines {first_omitted}-{last_omitted} are left out here; read them with read_file \
             starting at offset {}, a page at a time (each page names the next offset), or \
             search the file with exec.",
            first_omitted.saturating_sub(1)
        )
    };

    let note = format!(
        "[Output too long to keep in full: {total_chars} characters, {total_lines} lines. \
         The full output is saved at {}. {how_to_read}]",
        path.display()
    );
    format!("{}\n\n{note}\n\n{tail}", head.trim_end_matches('\n'))
}

fn head_end(output: &str) -> usize {
    let cut = output
        .char_indices()
        .nth(HEAD_CHARS)
        .map_or(output.len(), |(i, _)| i);
    let head = output.get(..cut).unwrap_or_default();
    match head.rfind('\n') {
        Some(nl) if nl >= cut / 2 => nl + 1,
        _ => cut,
    }
}

fn tail_start(output: &str) -> usize {
    let cut = output
        .char_indices()
        .rev()
        .nth(TAIL_CHARS - 1)
        .map_or(0, |(i, _)| i);
    let tail = output.get(cut..).unwrap_or_default();
    match tail.find('\n') {
        Some(nl) if nl < tail.len() / 2 => cut + nl + 1,
        _ => cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered_lines(count: usize) -> String {
        use std::fmt::Write as _;
        (1..=count).fold(String::new(), |mut text, n| {
            _ = writeln!(text, "line {n}");
            text
        })
    }

    fn saved_files(dir: &Path) -> Vec<PathBuf> {
        match std::fs::read_dir(dir) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_result_at_the_threshold_is_kept_whole() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let output = "x".repeat(HISTORY_RESULT_MAX_CHARS);

        let kept = store
            .keep_for_history(output.clone(), "exec", "call-1")
            .await;

        assert_eq!(kept, output, "a result at the threshold is not touched");
        assert!(saved_files(store.dir()).is_empty(), "nothing is saved");
    }

    #[tokio::test]
    async fn the_threshold_counts_characters_not_bytes() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let output = "€".repeat(HISTORY_RESULT_MAX_CHARS);

        let kept = store
            .keep_for_history(output.clone(), "exec", "call-1")
            .await;

        assert_eq!(kept, output);
        assert_eq!(saved_files(store.dir()), Vec::<PathBuf>::new());
    }

    #[tokio::test]
    async fn an_oversized_result_is_saved_whole_and_excerpted_by_line() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let output = numbered_lines(10_000);

        let kept = store
            .keep_for_history(output.clone(), "mcp tool/odd:name", "call:1")
            .await;

        let files = saved_files(store.dir());
        assert_eq!(files.len(), 1, "one file per offloaded result: {files:?}");
        let file = files.first().unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), output);
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(
            name.ends_with("-mcptooloddname-call1.txt"),
            "tool name and call id are reduced to safe characters: {name}"
        );

        assert!(
            kept.chars().count() < HEAD_CHARS + TAIL_CHARS + 1_000,
            "{}",
            kept.len()
        );
        assert!(kept.starts_with("line 1\nline 2\n"), "head is kept");
        assert!(kept.ends_with("line 10000\n"), "tail is kept");
        assert!(
            kept.contains(&format!("saved at {}", file.display())),
            "the note names the file: {kept}"
        );
        assert!(
            kept.contains("10000 lines"),
            "the note gives the size: {kept}"
        );

        let (head, rest) = kept.split_once("\n\n[").unwrap();
        let (note, tail) = rest.split_once("]\n\n").unwrap();
        let last_head_line: usize = head
            .lines()
            .last()
            .unwrap()
            .trim_start_matches("line ")
            .parse()
            .unwrap();
        let first_tail_line: usize = tail
            .lines()
            .next()
            .unwrap()
            .trim_start_matches("line ")
            .parse()
            .unwrap();
        let expected = format!(
            "Lines {}-{} are left out here; read them with read_file starting at offset {}, \
             a page at a time",
            last_head_line + 1,
            first_tail_line - 1,
            last_head_line,
        );
        assert!(
            note.contains(&expected),
            "expected {expected:?} in {note:?}"
        );
        assert!(
            !note.contains("limit"),
            "the note never suggests one read covering the whole omitted range: {note:?}"
        );
    }

    #[tokio::test]
    async fn saving_a_result_also_deletes_expired_ones() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        std::fs::create_dir_all(store.dir()).unwrap();
        let expired = store.dir().join("expired.txt");
        std::fs::write(&expired, "old result").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&expired)
            .unwrap()
            .set_modified(SystemTime::now() - RETENTION - Duration::from_secs(60))
            .unwrap();

        store
            .keep_for_history(numbered_lines(10_000), "exec", "call-1")
            .await;

        residuum_core::testing::wait::until_true("the expired result to be deleted", || {
            !expired.exists()
        })
        .await;
        assert_eq!(saved_files(store.dir()).len(), 1, "the new result is kept");
    }

    #[tokio::test]
    async fn each_image_is_saved_with_its_own_name_and_noted() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let png = ImageData {
            media_type: "image/png".to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nrest"),
        };
        let jpeg = ImageData {
            media_type: "image/jpeg".to_string(),
            data: base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xffrest"),
        };

        let notes = store
            .save_images(&[png, jpeg], "browser_take_screenshot", "call-1")
            .await;

        let mut saved = saved_files(store.dir());
        saved.sort();
        let names: Vec<_> = saved
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(
            names
                .iter()
                .any(|n| n.ends_with("-browser_take_screenshot-call-1-1.png")),
            "{names:?}"
        );
        assert!(
            names
                .iter()
                .any(|n| n.ends_with("-browser_take_screenshot-call-1-2.jpg")),
            "{names:?}"
        );
        for path in &saved {
            assert!(
                notes.contains(&format!("[Image saved at {}.", path.display())),
                "every file is named: {notes}"
            );
        }
        assert_eq!(notes.lines().count(), 2, "{notes}");
    }

    #[tokio::test]
    async fn an_image_that_cannot_be_decoded_is_noted_not_saved() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let broken = ImageData {
            media_type: "image/png".to_string(),
            data: "not base64!".to_string(),
        };

        let notes = store.save_images(&[broken], "screenshot", "call-1").await;

        assert!(
            notes.starts_with("[The image couldn't be saved to a file"),
            "{notes}"
        );
        assert_eq!(saved_files(store.dir()), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_single_long_line_is_cut_by_characters() {
        let output = format!("START{}END", "x".repeat(50_000));
        let kept = excerpt(&output, Path::new("/hub/tool-results/scout/r.txt"));

        assert!(kept.starts_with("START"));
        assert!(kept.ends_with("END"));
        assert!(kept.contains("Part of line 1 is left out here"), "{kept}");
        assert!(kept.contains("50008 characters, 1 lines"), "{kept}");
    }

    #[test]
    fn excerpt_cuts_on_character_boundaries() {
        let output = "é".repeat(40_000);
        let kept = excerpt(&output, Path::new("/r.txt"));
        assert!(kept.starts_with('é') && kept.ends_with('é'));
    }

    #[tokio::test]
    async fn sweep_deletes_results_older_than_the_retention_for_every_agent() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path(), "scout");
        let other_agent = root.path().join("deleted-agent");
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::create_dir_all(&other_agent).unwrap();

        let now = SystemTime::now();
        let expired = now - RETENTION - Duration::from_secs(60);
        let write = |path: &Path, modified: SystemTime| {
            std::fs::write(path, "result").unwrap();
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        };
        let old_own = store.dir().join("old.txt");
        let fresh_own = store.dir().join("fresh.txt");
        let old_other = other_agent.join("old.txt");
        write(&old_own, expired);
        write(&fresh_own, now);
        write(&old_other, expired);

        let removed = store.sweep_before(now - RETENTION).await;

        assert_eq!(removed, 2);
        assert!(!old_own.exists(), "this agent's expired result is deleted");
        assert!(
            !old_other.exists(),
            "a deleted agent's expired result is deleted"
        );
        assert!(fresh_own.exists(), "a result inside the retention is kept");
    }

    #[tokio::test]
    async fn sweep_with_nothing_saved_yet_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let store = ToolResultStore::new(root.path().join("tool-results"), "scout");
        assert_eq!(store.sweep_expired().await, 0);
    }
}
