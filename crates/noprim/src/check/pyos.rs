//! What CPython 3.13's `pathlib`, `os.path` and pydantic would do or print, for the
//! handful of operations `check` and `baseline` perform: error strings byte for byte,
//! and the lexical path arithmetic (`absolute`, `parent`, `parents`, `resolve`,
//! `relpath`) whose results end up printed or compared.
use crate::paths::pure_path;
use std::io;
use std::path::{Component, Path, PathBuf};

/// `str(path)`.
pub(crate) fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `repr(text)` for a `str`.
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_ascii() => out.push(c),
            c if !is_printable(c) => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `str.isprintable()` for a non-ASCII character: false for the categories CPython
/// escapes (Cc, Cf, Co, Cs, Zl, Zp, Zs and noncharacters). Unassigned code points
/// (Cn) are not tracked beyond the noncharacters.
fn is_printable(c: char) -> bool {
    let code = c as u32;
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
            | 0xf0000..=0x10ffff
    ) || (code & 0xfffe) == 0xfffe;
    !escaped
}

/// `str(OSError)` for an error raised by an `os` call on `path`:
/// `[Errno 13] Permission denied: 'path'`.
pub(crate) fn os_error(error: &io::Error, path: &Path) -> String {
    match error.raw_os_error() {
        Some(code) => {
            let described = io::Error::from_raw_os_error(code).to_string();
            let suffix = format!(" (os error {code})");
            let strerror = described.strip_suffix(&suffix).unwrap_or(&described);
            format!("[Errno {code}] {strerror}: {}", py_repr(&display(path)))
        }
        None => error.to_string(),
    }
}

/// `str(ValidationError)` for `ExistingDirectory(path)` when `path` is not a directory.
pub(crate) fn not_a_directory(path: &Path) -> String {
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
        return repr.to_string();
    }
    let mut head = 25;
    while !repr.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = repr.len() - 24;
    while !repr.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}...{}", &repr[..head], &repr[tail..])
}

/// `ExistingDirectory(path)`, as a check: Err is what main.py would print.
pub(crate) fn existing_directory(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        Ok(())
    } else {
        Err(not_a_directory(path))
    }
}

pub(crate) fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

/// `Path.absolute()`: lexical, so `..` survives.
pub(crate) fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    pure_path(&cwd().join(path))
}

/// `Path.parent`: `.` for a bare relative name, the path itself for `/` and `.`.
pub(crate) fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        None => path.to_path_buf(),
        Some(up) if up.as_os_str().is_empty() => {
            if path == Path::new(".") || path.as_os_str().is_empty() {
                path.to_path_buf()
            } else {
                PathBuf::from(".")
            }
        }
        Some(up) => up.to_path_buf(),
    }
}

/// `Path.parents`, as a list.
pub(crate) fn parents(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        let up = parent(&current);
        if up == current {
            return out;
        }
        out.push(up.clone());
        current = up;
    }
}

/// `Path.name`: the last component as spelled, `..` included.
pub(crate) fn name(path: &Path) -> String {
    match path.components().next_back() {
        Some(Component::Normal(part)) => part.to_string_lossy().into_owned(),
        Some(Component::ParentDir) => "..".to_string(),
        _ => String::new(),
    }
}

/// `Path.suffix == ".py"`.
pub(crate) fn is_python_source(path: &Path) -> bool {
    let name = name(path);
    match name.rfind('.') {
        Some(index) => index > 0 && index < name.len() - 1 && &name[index..] == ".py",
        None => false,
    }
}

/// `Path.as_posix()` of a relative path: `.` when empty.
pub(crate) fn as_posix(relative: &Path) -> String {
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_string()),
            Component::RootDir => Some(String::new()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_string()
    } else if parts == [""] {
        "/".to_string()
    } else {
        parts.join("/")
    }
}

/// `os.path.realpath(path, strict=False)`, which `Path.resolve()` is.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let spelled = path.to_string_lossy().into_owned();
    let mut resolved = if spelled.starts_with('/') {
        "/".to_string()
    } else {
        display(&cwd())
    };
    // A stack of the parts still to visit, last first. `None` marks the end of a
    // symlink's target, after which the link itself is recorded as resolved.
    enum Part {
        Name(String),
        Resolved(String),
    }
    let mut rest: Vec<Part> = spelled
        .split('/')
        .rev()
        .map(|part| Part::Name(part.to_string()))
        .collect();
    let mut seen: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    while let Some(part) = rest.pop() {
        let name = match part {
            Part::Resolved(link) => {
                seen.insert(link, Some(resolved.clone()));
                continue;
            }
            Part::Name(name) => name,
        };
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            let cut = resolved.rfind('/').unwrap_or(0);
            resolved.truncate(cut);
            if resolved.is_empty() {
                resolved.push('/');
            }
            continue;
        }
        let candidate = if resolved == "/" {
            format!("/{name}")
        } else {
            format!("{resolved}/{name}")
        };
        let metadata = match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) => metadata,
            Err(_) => {
                resolved = candidate;
                continue;
            }
        };
        if !metadata.file_type().is_symlink() {
            resolved = candidate;
            continue;
        }
        if let Some(known) = seen.get(&candidate) {
            match known {
                Some(target) => resolved = target.clone(),
                // A symlink loop: left unresolved.
                None => resolved = candidate,
            }
            continue;
        }
        let target = match std::fs::read_link(&candidate) {
            Ok(target) => target.to_string_lossy().into_owned(),
            Err(_) => {
                resolved = candidate;
                continue;
            }
        };
        seen.insert(candidate.clone(), None);
        if target.starts_with('/') {
            resolved = "/".to_string();
        }
        rest.push(Part::Resolved(candidate));
        rest.extend(
            target
                .split('/')
                .rev()
                .map(|part| Part::Name(part.to_string())),
        );
    }
    PathBuf::from(resolved)
}

/// `os.path.relpath(path, start)` for two absolute, normalised paths, as posix.
pub(crate) fn relpath(path: &Path, start: &Path) -> String {
    let split = |p: &Path| -> Vec<String> {
        display(p)
            .split('/')
            .filter(|part| !part.is_empty())
            .map(String::from)
            .collect()
    };
    let path_parts = split(path);
    let start_parts = split(start);
    let common = path_parts
        .iter()
        .zip(start_parts.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<String> = vec!["..".to_string(); start_parts.len() - common];
    parts.extend(path_parts[common..].iter().cloned());
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// `Path.mkdir(parents=True, exist_ok=True)`.
pub(crate) fn mkdir_parents(path: &Path) -> Result<(), String> {
    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let up = parent(path);
            if up == path {
                return Err(os_error(&error, path));
            }
            mkdir_parents(&up)?;
            match std::fs::create_dir(path) {
                Ok(()) => Ok(()),
                Err(error) if path.is_dir() => {
                    let _ = error;
                    Ok(())
                }
                Err(error) => Err(os_error(&error, path)),
            }
        }
        Err(error) => {
            if path.is_dir() {
                Ok(())
            } else {
                Err(os_error(&error, path))
            }
        }
    }
}

/// `Path.write_text(text)`.
pub(crate) fn write_text(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| os_error(&error, path))
}

/// `str.splitlines()`.
pub(crate) fn splitlines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => {
                lines.push(std::mem::take(&mut current));
            }
            c => current.push(c),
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
        assert_eq!(py_repr("a\nb\x7f\u{a0}é"), "'a\\nb\\x7f\\xa0é'");
        assert_eq!(py_repr("a\\b"), "'a\\\\b'");
    }

    #[test]
    fn os_error_reads_like_python() {
        let error = io::Error::from_raw_os_error(13);
        assert_eq!(
            os_error(&error, Path::new("a'b")),
            "[Errno 13] Permission denied: \"a'b\""
        );
        let error = io::Error::from_raw_os_error(2);
        assert_eq!(
            os_error(&error, Path::new("gone")),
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
        assert!(not_a_directory(Path::new(&long))
            .contains("input_value=PosixPath('xxxxxxxxxxxxxx...xxxxxxxxxxxxxxxxxxxxxx'),"));
        let short = "x".repeat(37);
        assert!(not_a_directory(Path::new(&short))
            .contains(&format!("input_value=PosixPath('{short}'),")));
        let wide = format!("/tmp/{}", "é".repeat(30));
        assert!(not_a_directory(Path::new(&wide))
            .contains("input_value=PosixPath('/tmp/éééé...ééééééééééé'),"));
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
