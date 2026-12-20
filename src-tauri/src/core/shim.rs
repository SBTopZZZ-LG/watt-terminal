//! Shell integration files. They are embedded in the binary and written to a fresh per-session
//! directory, which is used as ZDOTDIR. The user's own dotfiles are never touched.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const FILES: &[(&str, &str)] = &[
    (".zshenv", include_str!("shim/.zshenv")),
    (".zprofile", include_str!("shim/.zprofile")),
    (".zshrc", include_str!("shim/.zshrc")),
    (".zlogin", include_str!("shim/.zlogin")),
    ("integration.zsh", include_str!("shim/integration.zsh")),
    ("integration.ps1", include_str!("shim/integration.ps1")),
];

/// `<tmp>/watt-terminal-<pid>-<name>`, where `<name>` encodes `id` injectively: ASCII letters, digits and '-' stay as they
/// are, every other byte becomes '_' and two hex digits ('_' itself is "_5f"). So distinct ids never share a directory
/// ("a.b" and "a_b" differ). Any leftover directory with that name is removed first (by `write_to`).
pub fn dir_for(id: &str) -> PathBuf {
    let mut safe = String::with_capacity(id.len());
    for b in id.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' {
            safe.push(b as char);
        } else {
            safe.push_str(&format!("_{b:02x}"));
        }
    }
    std::env::temp_dir().join(format!("watt-terminal-{}-{}", std::process::id(), safe))
}

/// Creates the directory with mode 0700 (zsh sources files from it, so other users must not be able to write there) and writes the files.
pub fn write_to(dir: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(dir);
    create_private_dir(dir)?;
    for (name, body) in FILES {
        let mut f = create_private_file(&dir.join(name))?;
        f.write_all(body.as_bytes())?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// The per-level agent-history marker file: `<dir>/.watt-agent-<nonce>`. `nonce` is the level's integration nonce
/// (generated hex for real levels), so concurrent levels and sessions never share a marker.
pub fn marker_path(dir: &Path, nonce: &str) -> PathBuf {
    dir.join(format!(".watt-agent-{nonce}"))
}

/// Arms the marker for level `nonce` in `dir`: content is exactly `<nonce>\n<text>`, no trailing newline added.
/// The file is created/truncated 0600 on unix (the directory is already 0700). Errors carry no command text.
pub fn write_marker(dir: &Path, nonce: &str, text: &str) -> io::Result<()> {
    let path = marker_path(dir, nonce);
    let content = format!("{nonce}\n{text}");
    let written = {
        let mut f = marker_file(&path)?;
        f.write_all(content.as_bytes())
    };
    if let Err(e) = written {
        // No (partial) prefix marker may survive a failed write: the shell hooks would read a truncated command.
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(())
}

#[cfg(unix)]
fn marker_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn marker_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)
}

/// Clears the marker for level `nonce` by truncating it to empty (a missing file is created empty). The shell
/// hooks treat an empty/missing marker as no agent line pending. Errors carry no command text.
pub fn clear_marker(dir: &Path, nonce: &str) -> io::Result<()> {
    let path = marker_path(dir, nonce);
    marker_file(&path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_names_are_injective() {
        let ids = ["a.b", "a_b", "a_b_", "a_2eb", "a-b", "ab", "a b", "a/b", "a\\b", "", "_", "é", "a_5f", "a__b"];
        let dirs: Vec<PathBuf> = ids.iter().map(|id| dir_for(id)).collect();
        for (i, a) in dirs.iter().enumerate() {
            for (j, b) in dirs.iter().enumerate() {
                assert!(i == j || a != b, "ids {:?} and {:?} share {}", ids[i], ids[j], a.display());
            }
        }
    }

    #[test]
    fn marker_write_is_exact_nonce_newline_text_and_clear_truncates_it() {
        let dir = std::env::temp_dir().join(format!("watt-shim-marker-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let nonce = "0123456789abcdef0123456789abcdef";
        assert_eq!(marker_path(&dir, nonce), dir.join(format!(".watt-agent-{nonce}")));
        write_marker(&dir, nonce, "echo hi; echo bye").unwrap();
        assert_eq!(fs::read_to_string(marker_path(&dir, nonce)).unwrap(), format!("{nonce}\necho hi; echo bye"));
        // Overwriting replaces, it does not append.
        write_marker(&dir, nonce, "second").unwrap();
        assert_eq!(fs::read_to_string(marker_path(&dir, nonce)).unwrap(), format!("{nonce}\nsecond"));
        clear_marker(&dir, nonce).unwrap();
        assert_eq!(fs::read_to_string(marker_path(&dir, nonce)).unwrap(), "");
        // Clearing a marker that does not exist yet leaves an empty file.
        clear_marker(&dir, "ffffffffffffffffffffffffffffffff").unwrap();
        assert_eq!(fs::read_to_string(marker_path(&dir, "ffffffffffffffffffffffffffffffff")).unwrap(), "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn marker_write_failure_removes_partial_marker() {
        use std::os::unix::fs::symlink;
        if !Path::new("/dev/full").exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("watt-shim-marker-writefail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let nonce = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        symlink("/dev/full", marker_path(&dir, nonce)).unwrap();
        assert!(write_marker(&dir, nonce, "echo hi").is_err());
        assert!(!marker_path(&dir, nonce).exists(), "partial marker must not survive a failed write");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn marker_file_is_0600_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("watt-shim-marker-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let nonce = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        write_marker(&dir, nonce, "echo hi").unwrap();
        #[cfg(unix)]
        {
            let mode = fs::metadata(marker_path(&dir, nonce)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "marker mode {mode:o}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dir_is_under_temp_dir_and_named_with_pid() {
        let dir = dir_for("7");
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, format!("watt-terminal-{}-7", std::process::id()));
    }
}
