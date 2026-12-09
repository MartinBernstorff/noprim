//! What the process learns from its surroundings: environment variables, which streams
//! are terminals and how wide they are. Snapshotted once so the CLI is testable.
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub vars: HashMap<String, String>,
    /// isatty of stdin, stdout, stderr.
    pub tty: [bool; 3],
    /// `os.get_terminal_size(fd)` of stdin, stdout, stderr: (columns, lines).
    pub sizes: [Option<(usize, usize)>; 3],
}

#[cfg(unix)]
fn terminal_size(fd: i32) -> Option<(usize, usize)> {
    // SAFETY: TIOCGWINSZ fills a winsize we own; failure leaves it untouched.
    unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        if libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) == 0 {
            Some((size.ws_col as usize, size.ws_row as usize))
        } else {
            None
        }
    }
}

#[cfg(not(unix))]
fn terminal_size(_fd: i32) -> Option<(usize, usize)> {
    None
}

fn isatty(fd: i32) -> bool {
    // SAFETY: isatty only inspects the descriptor.
    unsafe { libc::isatty(fd) == 1 }
}

/// `os.access(path, os.R_OK)`.
pub fn readable(path: &str) -> bool {
    let Ok(c_path) = std::ffi::CString::new(path) else {
        return false;
    };
    // SAFETY: c_path is a valid NUL-terminated string.
    unsafe { libc::access(c_path.as_ptr(), libc::R_OK) == 0 }
}

impl Environment {
    pub fn from_process() -> Environment {
        Environment {
            vars: std::env::vars_os()
                .filter_map(|(k, v)| {
                    Some((k.into_string().ok()?, v.to_string_lossy().into_owned()))
                })
                .collect(),
            tty: [isatty(0), isatty(1), isatty(2)],
            sizes: [terminal_size(0), terminal_size(1), terminal_size(2)],
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// Set and non-empty, as `if getenv(...)` reads it.
    fn truthy(&self, name: &str) -> bool {
        self.get(name).is_some_and(|v| !v.is_empty())
    }

    /// `rich_utils._get_rich_console(stderr)`: Typer's settings applied to rich's
    /// own detection.
    pub fn rich_console(&self, stderr: bool) -> super::rich::Console {
        let max_width = self
            .get("TERMINAL_WIDTH")
            .filter(|v| !v.is_empty())
            .and_then(py_int);
        let mut force_terminal = None;
        if self.truthy("GITHUB_ACTIONS") || self.truthy("FORCE_COLOR") || self.truthy("PY_COLORS") {
            force_terminal = Some(true);
        }
        if self.truthy("_TYPER_FORCE_DISABLE_TERMINAL") {
            force_terminal = Some(false);
        }
        let is_terminal = match force_terminal {
            Some(forced) => forced,
            None => match (self.get("TTY_COMPATIBLE"), self.get("FORCE_COLOR")) {
                (Some("0"), _) => false,
                (Some("1"), _) => true,
                (_, Some(force)) => !force.is_empty(),
                _ => self.tty[if stderr { 2 } else { 1 }],
            },
        };
        let digits = |name: &str| {
            self.get(name)
                .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
                .and_then(|v| v.parse::<i64>().ok())
        };
        let fixed_width = max_width.or_else(|| digits("COLUMNS"));
        let fixed_height = digits("LINES");
        let term = self.get("TERM").unwrap_or("").to_lowercase();
        let dumb = is_terminal && (term == "dumb" || term == "unknown");
        let width = if let (Some(w), Some(_)) = (fixed_width, fixed_height) {
            w
        } else if dumb {
            80
        } else {
            let mut width = self.sizes.iter().flatten().next().map(|(c, _)| *c as i64);
            if let Some(columns) = digits("COLUMNS") {
                width = Some(columns);
            }
            let width = match width {
                Some(0) | None => 80,
                Some(w) => w,
            };
            fixed_width.unwrap_or(width)
        };
        super::rich::Console {
            width: width.max(0) as usize,
            color: is_terminal && !dumb,
            no_color: self.truthy("NO_COLOR"),
        }
    }

    /// click's `HelpFormatter` width: `max(min(terminal columns, 80) - 2, 50)`.
    pub fn usage_width(&self) -> usize {
        let columns = self.get("COLUMNS").and_then(py_int).unwrap_or(0);
        let lines = self.get("LINES").and_then(py_int).unwrap_or(0);
        let mut columns = columns;
        if columns <= 0 || lines <= 0 {
            let size = self.sizes[1].unwrap_or((80, 24));
            if columns <= 0 {
                columns = if size.0 == 0 { 80 } else { size.0 as i64 };
            }
        }
        (columns.min(80) - 2).max(50) as usize
    }

    /// `TYPER_USE_RICH`, read the way `parse_boolean_env_var` reads it.
    pub fn use_rich(&self) -> bool {
        !matches!(
            self.get("TYPER_USE_RICH").map(str::to_lowercase).as_deref(),
            Some("n" | "no" | "f" | "false" | "off" | "0")
        )
    }

    /// click's `should_strip_ansi`: echo strips escapes from anything not a terminal.
    pub fn strips_ansi(&self, stderr: bool) -> bool {
        !self.tty[if stderr { 2 } else { 1 }]
    }
}

/// Python's `int(str)` for the spellings environment variables use.
fn py_int(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let cleaned: String = digits.chars().filter(|c| *c != '_').collect();
    if !cleaned.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<i64>().ok().map(|n| n * sign)
}

/// click's `_ansi_re` removal.
pub fn strip_ansi(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\x1b' && chars.get(index + 1) == Some(&'[') {
            let mut end = index + 2;
            while end < chars.len()
                && (chars[end] == ';' || chars[end] == '?' || chars[end].is_ascii_digit())
            {
                end += 1;
            }
            if end < chars.len() && chars[end].is_ascii_alphabetic() {
                index = end + 1;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}
