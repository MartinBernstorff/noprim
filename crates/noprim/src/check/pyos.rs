//! What `CPython` 3.13 would do or print for the path operations `check` performs.
//!
//! Covers the handful of `pathlib`, `os.path` and pydantic operations `check` and
//! `baseline` perform: error strings byte for byte, and the lexical path arithmetic
//! (`absolute`, `parent`, `parents`, `resolve`, `relpath`) whose results end up printed
//! or compared.
use crate::paths::pure_path;
use core::fmt::Write as _;
use core::mem;
use std::collections::BTreeMap;
use std::env::current_dir;
use std::fs::{create_dir, read_link, symlink_metadata, write as write_file};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Component, Path, PathBuf};

/// `str(path)`.
#[must_use]
pub fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `repr(text)` for a `str`.
#[must_use]
pub fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push(quote);
    for character in text.chars() {
        push_escaped(&mut out, character, quote);
    }
    out.push(quote);
    out
}

/// One character of `repr`'s body, escaped the way `repr` escapes it.
fn push_escaped(out: &mut String, character: char, quote: char) {
    let code = u32::from(character);
    match character {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        _ if character == quote => {
            out.push('\\');
            out.push(character);
        }
        _ if code < 0x20 || code == 0x7f => write!(out, "\\x{code:02x}").unwrap_or_default(),
        _ if character.is_ascii() || is_printable(character) => out.push(character),
        _ if code <= 0xff => write!(out, "\\x{code:02x}").unwrap_or_default(),
        _ if code <= 0xffff => write!(out, "\\u{code:04x}").unwrap_or_default(),
        _ => write!(out, "\\U{code:08x}").unwrap_or_default(),
    }
}

/// `str.isprintable()` for a non-ASCII character: false for the categories `CPython`
/// escapes (Cc, Cf, Co, Cs, Zl, Zp, Zs and noncharacters). Unassigned code points
/// (Cn) are not tracked beyond the noncharacters.
fn is_printable(character: char) -> bool {
    let code = u32::from(character);
    let escaped = matches!(
        code,
        0x80..=0xa0
            | 0xad
            | 0x600..=0x605
            | 0x61c
            | 0x6dd
            | 0x70f
            | 0x890..=0x891
            | 0x8e2
            | 0x1680
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x2064
            | 0x2066..=0x206f
            | 0x3000
            | 0xe000..=0xf8ff
            | 0xfdd0..=0xfdef
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0x110bd
            | 0x110cd
            | 0x13430..=0x1343f
            | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a
            | 0xe0001
            | 0xe0020..=0xe007f
            | 0xf0000..=0x0010_ffff
    ) || (code & 0xfffe) == 0xfffe;
    !escaped
}

/// `str(OSError)` for an error raised by an `os` call on `path`:
/// `[Errno 13] Permission denied: 'path'`.
#[must_use]
pub fn os_error(error: &IoError, path: &Path) -> String {
    error.raw_os_error().map_or_else(
        || error.to_string(),
        |code| {
            let described = IoError::from_raw_os_error(code).to_string();
            let suffix = format!(" (os error {code})");
            let strerror = described.strip_suffix(&suffix).unwrap_or(&described);
            format!("[Errno {code}] {strerror}: {}", py_repr(&display(path)))
        },
    )
}

/// `str(ValidationError)` for `ExistingDirectory(path)` when `path` is not a directory.
#[must_use]
pub fn not_a_directory(path: &Path) -> String {
    let shown = display(path);
    let input = truncated(&format!("PosixPath({})", py_repr(&shown)));
    format!(
        "1 validation error for ExistingDirectory\n  Value error, not a directory: {shown} \
         [type=value_error, input_value={input}, input_type=PosixPath]\n    \
         For further information visit https://errors.pydantic.dev/2.13/v/value_error"
    )
}

/// pydantic-core shortens an input repr over 50 bytes to its first 25 and last 24
/// bytes, each rounded inwards to a character boundary.
fn truncated(repr: &str) -> String {
    if repr.len() <= 50 {
        return repr.to_owned();
    }
    // The characters that end at or before byte 25.
    let mut head_end = 0_usize;
    let head: String = repr
        .chars()
        .take_while(|character| {
            head_end = head_end.strict_add(character.len_utf8());
            head_end <= 25
        })
        .collect();
    // The characters that start at or after byte `len - 24`.
    let tail_start = repr.len().strict_sub(24);
    let tail: String = repr
        .char_indices()
        .filter(|&(index, _)| index >= tail_start)
        .map(|(_, character)| character)
        .collect();
    format!("{head}...{tail}")
}

/// `ExistingDirectory(path)`, as a check.
///
/// # Errors
///
/// What main.py would print when `path` is not a directory.
pub fn existing_directory(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        Ok(())
    } else {
        Err(not_a_directory(path))
    }
}

/// `Path.cwd()`, or `/` when the working directory is gone.
#[must_use]
pub fn cwd() -> PathBuf {
    current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

/// `Path.absolute()`: lexical, so `..` survives.
#[must_use]
pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    pure_path(&cwd().join(path))
}

/// `Path.parent`: `.` for a bare relative name, the path itself for `/` and `.`.
#[must_use]
pub fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        None => path.to_path_buf(),
        Some(upper) if upper.as_os_str().is_empty() => {
            if path == Path::new(".") || path.as_os_str().is_empty() {
                path.to_path_buf()
            } else {
                PathBuf::from(".")
            }
        }
        Some(upper) => upper.to_path_buf(),
    }
}

/// `Path.parents`, as a list.
#[must_use]
pub fn parents(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        let upper = parent(&current);
        if upper == current {
            return out;
        }
        out.push(upper.clone());
        current = upper;
    }
}

/// `Path.name`: the last component as spelled, `..` included.
#[must_use]
pub fn name(path: &Path) -> String {
    match path.components().next_back() {
        Some(Component::Normal(part)) => part.to_string_lossy().into_owned(),
        Some(Component::ParentDir) => "..".to_owned(),
        Some(Component::Prefix(_) | Component::RootDir | Component::CurDir) | None => String::new(),
    }
}

/// `Path.suffix == ".py"`: a name ending in `.py` with something before the dot.
#[must_use]
pub fn is_python_source(path: &Path) -> bool {
    let name = name(path);
    name.rsplit_once('.')
        .is_some_and(|(stem, extension)| !stem.is_empty() && extension == "py")
}

/// `Path.as_posix()` of a relative path: `.` when empty.
#[must_use]
pub fn as_posix(relative: &Path) -> String {
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_owned()),
            Component::RootDir => Some(String::new()),
            Component::Prefix(_) | Component::CurDir => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_owned()
    } else if parts == [""] {
        "/".to_owned()
    } else {
        parts.join("/")
    }
}

/// A part of a path still to visit in [`resolve`].
enum Part {
    /// A component to walk into.
    Name(String),
    /// The end of a symlink's target, after which the link itself is resolved.
    Resolved(String),
}

/// The state of `os.path.realpath`'s walk.
struct Realpath {
    /// The path resolved so far.
    resolved: String,
    /// A stack of the parts still to visit, last first.
    rest: Vec<Part>,
    /// Links already met: what they resolved to, or `None` while being resolved.
    seen: BTreeMap<String, Option<String>>,
}

impl Realpath {
    /// Queues the `/`-separated parts of `spelled`, first on top.
    fn push_parts(&mut self, spelled: &str) {
        self.rest.extend(
            spelled
                .split('/')
                .rev()
                .map(|part| Part::Name(part.to_owned())),
        );
    }

    /// Visits every queued part and returns the resolved path.
    fn run(mut self) -> String {
        while let Some(part) = self.rest.pop() {
            match part {
                Part::Resolved(link) => {
                    let _previous: Option<Option<String>> =
                        self.seen.insert(link, Some(self.resolved.clone()));
                }
                Part::Name(component) => self.visit(&component),
            }
        }
        self.resolved
    }

    /// Steps into one component.
    fn visit(&mut self, component: &str) {
        if component.is_empty() || component == "." {
            return;
        }
        if component == ".." {
            let cut = self.resolved.rfind('/').unwrap_or(0);
            self.resolved.truncate(cut);
            if self.resolved.is_empty() {
                self.resolved.push('/');
            }
            return;
        }
        let candidate = if self.resolved == "/" {
            format!("/{component}")
        } else {
            format!("{}/{component}", self.resolved)
        };
        self.follow(candidate);
    }

    /// Records `candidate`, or queues its target when it is a symlink.
    fn follow(&mut self, candidate: String) {
        let is_link =
            symlink_metadata(&candidate).is_ok_and(|metadata| metadata.file_type().is_symlink());
        if !is_link {
            self.resolved = candidate;
            return;
        }
        if let Some(known) = self.seen.get(&candidate) {
            // `None` is a symlink loop: left unresolved.
            self.resolved = known.clone().unwrap_or(candidate);
            return;
        }
        let Ok(link_target) = read_link(&candidate) else {
            self.resolved = candidate;
            return;
        };
        let target = link_target.to_string_lossy().into_owned();
        let _previous: Option<Option<String>> = self.seen.insert(candidate.clone(), None);
        if target.starts_with('/') {
            "/".clone_into(&mut self.resolved);
        }
        self.rest.push(Part::Resolved(candidate));
        self.push_parts(&target);
    }
}

/// `os.path.realpath(path, strict=False)`, which `Path.resolve()` is.
#[must_use]
pub fn resolve(path: &Path) -> PathBuf {
    let spelled = path.to_string_lossy().into_owned();
    let resolved = if spelled.starts_with('/') {
        "/".to_owned()
    } else {
        display(&cwd())
    };
    let mut walk = Realpath {
        resolved,
        rest: Vec::new(),
        seen: BTreeMap::new(),
    };
    walk.push_parts(&spelled);
    PathBuf::from(walk.run())
}

/// The non-empty `/`-separated parts of `path`.
fn path_parts(path: &Path) -> Vec<String> {
    display(path)
        .split('/')
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect()
}

/// `os.path.relpath(path, start)` for two absolute, normalised paths, as posix.
#[must_use]
pub fn relpath(path: &Path, start: &Path) -> String {
    let target_parts = path_parts(path);
    let start_parts = path_parts(start);
    let common = target_parts
        .iter()
        .zip(start_parts.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<String> = vec!["..".to_owned(); start_parts.len().strict_sub(common)];
    parts.extend(target_parts.into_iter().skip(common));
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

/// `Path.mkdir(parents=True, exist_ok=True)`.
///
/// # Errors
///
/// `str(OSError)` for the directory that could not be created.
#[expect(
    clippy::create_dir,
    reason = "pathlib creates one level at a time, and the error names the level that failed"
)]
pub fn mkdir_parents(path: &Path) -> Result<(), String> {
    let Err(error) = create_dir(path) else {
        return Ok(());
    };
    if error.kind() != ErrorKind::NotFound {
        return if path.is_dir() {
            Ok(())
        } else {
            Err(os_error(&error, path))
        };
    }
    let parent_dir = parent(path);
    if parent_dir == path {
        return Err(os_error(&error, path));
    }
    mkdir_parents(&parent_dir)?;
    match create_dir(path) {
        Err(retry_error) if !path.is_dir() => Err(os_error(&retry_error, path)),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// `Path.write_text(text)`.
///
/// # Errors
///
/// `str(OSError)` when the file cannot be written.
pub fn write_text(path: &Path, text: &str) -> Result<(), String> {
    write_file(path, text).map_err(|error| os_error(&error, path))
}

/// `str.splitlines()`.
#[must_use]
pub fn splitlines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                let _newline: Option<char> = chars.next_if_eq(&'\n');
                lines.push(mem::take(&mut current));
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => {
                lines.push(mem::take(&mut current));
            }
            _ => current.push(character),
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_picks_quotes_like_python() {
        assert_eq!(py_repr("a"), "'a'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr("a\nb\x7f\u{a0}\u{e9}"), "'a\\nb\\x7f\\xa0\u{e9}'");
        assert_eq!(py_repr("a\\b"), "'a\\\\b'");
    }

    #[test]
    fn os_error_reads_like_python() {
        let error = IoError::from_raw_os_error(13);
        assert_eq!(
            os_error(&error, Path::new("a'b")),
            "[Errno 13] Permission denied: \"a'b\""
        );
        let missing = IoError::from_raw_os_error(2);
        assert_eq!(
            os_error(&missing, Path::new("gone")),
            "[Errno 2] No such file or directory: 'gone'"
        );
    }

    // Golden strings from pydantic 2.13.4 under CPython 3.13.
    #[test]
    fn validation_error_reads_like_pydantic() {
        assert_eq!(
            not_a_directory(Path::new("gone")),
            "1 validation error for ExistingDirectory\n  Value error, not a directory: gone [type=value_error, input_value=PosixPath('gone'), input_type=PosixPath]\n    For further information visit https://errors.pydantic.dev/2.13/v/value_error"
        );
        let long = "x".repeat(38);
        assert!(
            not_a_directory(Path::new(&long))
                .contains("input_value=PosixPath('xxxxxxxxxxxxxx...xxxxxxxxxxxxxxxxxxxxxx'),")
        );
        let short = "x".repeat(37);
        assert!(
            not_a_directory(Path::new(&short))
                .contains(&format!("input_value=PosixPath('{short}'),"))
        );
        let wide = format!("/tmp/{}", "\u{e9}".repeat(30));
        assert!(not_a_directory(Path::new(&wide)).contains(&format!(
            "input_value=PosixPath('/tmp/{}...{}'),",
            "\u{e9}".repeat(4),
            "\u{e9}".repeat(11)
        )));
        let emoji = "\u{1f600}".repeat(30);
        assert!(not_a_directory(Path::new(&emoji)).contains(&format!(
            "input_value=PosixPath('{}...{}'),",
            "\u{1f600}".repeat(3),
            "\u{1f600}".repeat(5)
        )));
    }

    #[test]
    fn suffix_follows_pathlib() {
        assert!(is_python_source(Path::new("a.py")));
        assert!(is_python_source(Path::new("..py")));
        assert!(!is_python_source(Path::new(".py")));
        assert!(!is_python_source(Path::new("a.pyi")));
        assert!(!is_python_source(Path::new("a.py.")));
    }

    #[test]
    fn relpath_walks_up() {
        assert_eq!(relpath(Path::new("/a/b/c.py"), Path::new("/a")), "b/c.py");
        assert_eq!(
            relpath(Path::new("/x/c.py"), Path::new("/a/b")),
            "../../x/c.py"
        );
        assert_eq!(relpath(Path::new("/a"), Path::new("/a")), ".");
    }

    #[test]
    fn parents_follow_pathlib() {
        assert_eq!(
            parents(Path::new("a/b")),
            vec![PathBuf::from("a"), PathBuf::from(".")]
        );
        assert_eq!(parents(Path::new(".")), Vec::<PathBuf>::new());
        assert_eq!(parents(Path::new("/a")), vec![PathBuf::from("/")]);
    }

    #[test]
    fn splitlines_follows_str() {
        assert_eq!(
            splitlines("a\nb\r\nc\rd\x0ce"),
            vec!["a", "b", "c", "d", "e"]
        );
        assert_eq!(splitlines("a\n\n"), vec!["a", ""]);
        assert_eq!(splitlines(""), Vec::<String>::new());
    }
}
