use std::io::Read;
use std::path::Path;
use std::sync::mpsc::Sender;

// WSL의 release_script도 한 바이트 더 읽어 긴 명령의 앞부분만 잘라 쓰지 않는다.
const MAX_LINE: usize = 300;

pub(super) fn command(bytes: &[u8]) -> Option<String> {
    let line = bytes.split(|b| *b == b'\n').next()?;
    if line.len() > MAX_LINE {
        return None;
    }
    let line = std::str::from_utf8(line.strip_suffix(b"\r").unwrap_or(line)).ok()?;
    let token = [
        "claude --resume ",
        "codex resume ",
        "opencode --session ",
        "agy --conversation ",
    ]
    .iter()
    .find_map(|prefix| line.strip_prefix(prefix))?;
    if token.is_empty()
        || token.starts_with('-')
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(line.to_owned())
}

pub(crate) fn read_native(root: &Path, id: u64, tx: Sender<String>) {
    let file = root.join("resume").join(format!("tab-{id}"));
    if !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return;
    }
    let Ok(input) = std::fs::File::open(file) else {
        return;
    };
    let mut data = Vec::new();
    if input
        .take(MAX_LINE as u64 + 1)
        .read_to_end(&mut data)
        .is_ok()
    {
        if let Some(line) = command(&data) {
            let _ = tx.send(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_only_offers_one_known_command_and_one_plain_id() {
        for line in [
            "claude --resume 1122-3344",
            "codex resume a_b",
            "opencode --session ses_A",
            "agy --conversation abc",
        ] {
            assert_eq!(
                command(format!("{line}\r\n123\n4\n").as_bytes()).as_deref(),
                Some(line)
            );
        }
        for line in [
            "",
            "codex resume ",
            "codex resume --help",
            "codex resume $(echo a)",
            "claude --resume a;whoami",
            "agy --conversation x\0z",
            "codex resume a b",
            "echo valid",
            "codex resume a\u{1b}[2J",
        ] {
            assert_eq!(command(line.as_bytes()), None);
        }
        assert_eq!(
            command(format!("codex resume {}", "x".repeat(MAX_LINE)).as_bytes()),
            None
        );
    }

    #[test]
    fn native_close_reads_just_the_requested_tab_before_cleanup() {
        let root = std::env::temp_dir().join(format!("mast-reopen-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("resume")).unwrap();
        std::fs::write(root.join("resume/tab-8"), b"codex resume xyz\n42\n1").unwrap();
        let read = |id| {
            let (tx, rx) = std::sync::mpsc::channel();
            read_native(&root, id, tx);
            rx.try_recv().ok()
        };
        assert_eq!(read(8).as_deref(), Some("codex resume xyz"));
        assert_eq!(read(7), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
