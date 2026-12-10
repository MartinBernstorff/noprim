//! OWNER: agent C. Port of `noprim_io.paths`, plus pathlib normalisation.
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// pathlib's parse of a POSIX path: the anchor ("", "/" or "//") and the parts,
/// with empty and "." parts dropped ("a//./b" is "a/b"; ".." is kept).
fn parsed(spelling: &Path) -> (&'static [u8], Vec<&[u8]>) {
    let bytes = spelling.as_os_str().as_bytes();
    let root: &'static [u8] = if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        b"//"
    } else if bytes.starts_with(b"/") {
        b"/"
    } else {
        b""
    };
    let parts = bytes
        .split(|b| *b == b'/')
        .filter(|part| !part.is_empty() && *part != b".")
        .collect();
    (root, parts)
}

fn joined(root: &[u8], parts: &[&[u8]]) -> PathBuf {
    let mut out = root.to_vec();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push(b'/');
        }
        out.extend_from_slice(part);
    }
    if out.is_empty() {
        out.push(b'.');
    }
    PathBuf::from(OsString::from_vec(out))
}

/// What `pathlib.Path(spelling)` normalises to, so `Display` equals Python's `str(path)`.
pub fn pure_path(spelling: &Path) -> PathBuf {
    let (root, parts) = parsed(spelling);
    joined(root, &parts)
}

/// `ancestry`: start and all its parents (as pathlib's `.parents` gives them).
pub fn ancestry(start: &Path) -> Vec<PathBuf> {
    let (root, parts) = parsed(start);
    (0..=parts.len())
        .rev()
        .map(|len| joined(root, &parts[..len]))
        .collect()
}

/// `repo_root`: the nearest ancestor containing `.git`.
pub fn repo_root(start: &Path) -> Option<PathBuf> {
    ancestry(start)
        .into_iter()
        .find(|ancestor| ancestor.join(".git").exists())
}

/// `Path.resolve()` (non-strict `os.path.realpath`): absolute, with symlinks resolved
/// as far as the path exists and "." and ".." collapsed.
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut rest: VecDeque<OsString> = split(&absolute);
    let mut result = PathBuf::from("/");
    let mut followed = 0;
    while let Some(name) = rest.pop_front() {
        if name == "." {
            continue;
        }
        if name == ".." {
            result.pop();
            continue;
        }
        let candidate = result.join(&name);
        let is_link =
            std::fs::symlink_metadata(&candidate).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link || followed > 40 {
            result = candidate;
            continue;
        }
        followed += 1;
        match std::fs::read_link(&candidate) {
            Ok(target) => {
                if target.is_absolute() {
                    result = PathBuf::from("/");
                }
                for (index, part) in split(&target).into_iter().enumerate() {
                    rest.insert(index, part);
                }
            }
            Err(_) => result = candidate,
        }
    }
    result
}

fn split(path: &Path) -> VecDeque<OsString> {
    path.as_os_str()
        .as_bytes()
        .split(|b| *b == b'/')
        .filter(|part| !part.is_empty())
        .map(|part| OsStr::from_bytes(part).to_os_string())
        .collect()
}

/// `PurePath.relative_to(other).as_posix()`, or None where Python raises ValueError.
/// Both paths are compared part by part after pathlib's normalisation.
pub fn relative_to(path: &Path, other: &Path) -> Option<String> {
    let (root, parts) = parsed(path);
    let (other_root, other_parts) = parsed(other);
    if root != other_root
        || parts.len() < other_parts.len()
        || parts[..other_parts.len()] != other_parts[..]
    {
        return None;
    }
    let rest = &parts[other_parts.len()..];
    Some(joined(b"", rest).to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(spelling: &str) -> String {
        pure_path(Path::new(spelling)).display().to_string()
    }

    #[test]
    fn normalises_like_pathlib() {
        for (spelling, expected) in [
            ("", "."),
            (".", "."),
            ("./a", "a"),
            ("a//b", "a/b"),
            ("a/b/", "a/b"),
            ("a/./b", "a/b"),
            ("../a/..", "../a/.."),
            ("//x", "//x"),
            ("///x", "/x"),
            ("/", "/"),
            ("//", "//"),
            ("././", "."),
        ] {
            assert_eq!(shown(spelling), expected, "{spelling:?}");
        }
    }

    #[test]
    fn ancestry_is_start_then_parents() {
        let shown = |p: &str| {
            ancestry(Path::new(p))
                .iter()
                .map(|a| a.display().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown("/a/b"), ["/a/b", "/a", "/"]);
        assert_eq!(shown("a/b"), ["a/b", "a", "."]);
        assert_eq!(shown("."), ["."]);
        assert_eq!(shown("//a"), ["//a", "//"]);
    }

    #[test]
    fn relative_to_is_lexical() {
        assert_eq!(
            relative_to(Path::new("/a/b/c.py"), Path::new("/a")).as_deref(),
            Some("b/c.py")
        );
        assert_eq!(
            relative_to(Path::new("/a"), Path::new("/a")).as_deref(),
            Some(".")
        );
        assert_eq!(relative_to(Path::new("/ab"), Path::new("/a")), None);
    }

    #[test]
    fn repo_root_finds_a_git_file_or_directory() {
        let base = std::env::temp_dir().join(format!("noprim-paths-{}", std::process::id()));
        let nested = base.join("x/y");
        std::fs::create_dir_all(&nested).unwrap();
        assert_ne!(repo_root(&nested), Some(base.clone()));
        std::fs::write(base.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(repo_root(&nested), Some(base.clone()));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
