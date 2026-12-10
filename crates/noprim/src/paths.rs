//! OWNER: agent C. Port of `noprim_io.paths`, plus pathlib normalisation.
use std::collections::VecDeque;
use std::env::current_dir;
use std::ffi::{OsStr, OsString};
use std::fs::{read_link, symlink_metadata};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

/// pathlib's parse of a POSIX path, first half: the anchor ("", "/" or "//").
fn anchor(spelling: &Path) -> &'static [u8] {
    let bytes = spelling.as_os_str().as_bytes();
    if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        b"//"
    } else if bytes.starts_with(b"/") {
        b"/"
    } else {
        b""
    }
}

/// pathlib's parse of a POSIX path, second half: the parts, with empty and "." parts
/// dropped ("a//./b" is "a/b"; ".." is kept).
fn parts_of(spelling: &Path) -> Vec<&[u8]> {
    spelling
        .as_os_str()
        .as_bytes()
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty() && *part != b".")
        .collect()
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
#[must_use]
pub fn pure_path(spelling: &Path) -> PathBuf {
    let (root, parts) = (anchor(spelling), parts_of(spelling));
    joined(root, &parts)
}

/// `ancestry`: start and all its parents (as pathlib's `.parents` gives them).
#[must_use]
pub fn ancestry(start: &Path) -> Vec<PathBuf> {
    let (root, parts) = (anchor(start), parts_of(start));
    let mut prefix = parts.as_slice();
    let mut ancestors = vec![joined(root, prefix)];
    while let Some((_, parent)) = prefix.split_last() {
        prefix = parent;
        ancestors.push(joined(root, prefix));
    }
    ancestors
}

/// `repo_root`: the nearest ancestor containing `.git`.
#[must_use]
pub fn repo_root(start: &Path) -> Option<PathBuf> {
    ancestry(start)
        .into_iter()
        .find(|ancestor| ancestor.join(".git").exists())
}

/// `Path.resolve()` (non-strict `os.path.realpath`): absolute, with symlinks resolved
/// as far as the path exists and "." and ".." collapsed.
#[must_use]
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    let mut rest: VecDeque<OsString> = split(&absolute);
    let mut result = PathBuf::from("/");
    let mut followed = 0_u32;
    while let Some(name) = rest.pop_front() {
        if name == "." {
            continue;
        }
        if name == ".." {
            let _popped = result.pop();
            continue;
        }
        let candidate = result.join(&name);
        let is_link = symlink_metadata(&candidate).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link || followed > 40_u32 {
            result = candidate;
            continue;
        }
        followed = followed.strict_add(1);
        match read_link(&candidate) {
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
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
        .map(|part| OsStr::from_bytes(part).to_os_string())
        .collect()
}

/// `PurePath.relative_to(other).as_posix()`, or None where Python raises `ValueError`.
/// Both paths are compared part by part after pathlib's normalisation.
#[must_use]
pub fn relative_to(path: &Path, other: &Path) -> Option<String> {
    if anchor(path) != anchor(other) {
        return None;
    }
    let parts = parts_of(path);
    let rest = parts.strip_prefix(parts_of(other).as_slice())?;
    Some(joined(b"", rest).to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env::temp_dir;
    use std::fs::{create_dir_all, remove_dir_all, write};
    use std::process;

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
        let shown = |spelling: &str| {
            ancestry(Path::new(spelling))
                .iter()
                .map(|ancestor| ancestor.display().to_string())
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
        let base = temp_dir().join(format!("noprim-paths-{}", process::id()));
        let nested = base.join("x/y");
        create_dir_all(&nested).unwrap();
        assert_ne!(repo_root(&nested), Some(base.clone()));
        write(base.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(repo_root(&nested), Some(base.clone()));
        remove_dir_all(&base).unwrap();
    }
}
