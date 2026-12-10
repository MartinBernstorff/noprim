//! What the process learns from its surroundings: environment variables, which streams
//! are terminals and how wide they are. Snapshotted once so the CLI is testable.
use super::rich::Console;
use std::collections::BTreeMap;
use std::env;
use std::io::{IsTerminal as _, stderr, stdin, stdout};
#[cfg(unix)]
use std::os::fd::AsFd;

use rustix::fs::{Access, access};

/// A snapshot of the process's environment, taken once so the CLI can be tested.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    /// The environment variables whose names are valid UTF-8.
    pub vars: BTreeMap<String, String>,
    /// isatty of stdin, stdout, stderr.
    pub tty: [bool; 3],
    /// `os.get_terminal_size(fd)` of stdin, stdout, stderr: (columns, lines).
    pub sizes: [Option<(u16, u16)>; 3],
}

/// `os.get_terminal_size(fd)`: the `TIOCGWINSZ` of `stream`, or `None` when it is
/// not a terminal.
#[cfg(unix)]
fn terminal_size<S>(stream: S) -> Option<(u16, u16)>
where
    S: AsFd,
{
    use rustix::termios::tcgetwinsize;
    let size = tcgetwinsize(stream).ok()?;
    Some((size.ws_col, size.ws_row))
}

/// No terminal sizes off Unix.
#[cfg(not(unix))]
const fn terminal_size<S>(_stream: S) -> Option<(u16, u16)> {
    None
}

/// `os.access(path, os.R_OK)`.
#[must_use]
pub fn readable(path: &str) -> bool {
    access(path, Access::READ_OK).is_ok()
}

impl Environment {
    /// Reads the variables, terminal flags and terminal sizes of this process.
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            vars: env::vars_os()
                .filter_map(|(name, value)| {
                    Some((
                        name.into_string().ok()?,
                        value.to_string_lossy().into_owned(),
                    ))
                })
                .collect(),
            tty: [
                stdin().is_terminal(),
                stdout().is_terminal(),
                stderr().is_terminal(),
            ],
            sizes: [
                terminal_size(stdin()),
                terminal_size(stdout()),
                terminal_size(stderr()),
            ],
        }
    }

    /// The value of the variable `name`, if it is set.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// Set and non-empty, as `if getenv(...)` reads it.
    fn truthy(&self, name: &str) -> bool {
        self.get(name).is_some_and(|value| !value.is_empty())
    }

    /// Whether stderr (or else stdout) is a terminal.
    const fn is_tty(&self, stderr: bool) -> bool {
        let [_, stdout_tty, stderr_tty] = self.tty;
        if stderr { stderr_tty } else { stdout_tty }
    }

    /// A variable that is set to nothing but ASCII digits, as an integer.
    fn digits(&self, name: &str) -> Option<i64> {
        self.get(name)
            .filter(|value| {
                !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())
            })?
            .parse::<i64>()
            .ok()
    }

    /// rich's own terminal detection, with Typer's overrides applied first.
    fn is_terminal(&self, stderr: bool) -> bool {
        let force_terminal = if self.truthy("_TYPER_FORCE_DISABLE_TERMINAL") {
            Some(false)
        } else if self.truthy("GITHUB_ACTIONS")
            || self.truthy("FORCE_COLOR")
            || self.truthy("PY_COLORS")
        {
            Some(true)
        } else {
            None
        };
        force_terminal.unwrap_or_else(|| {
            match (self.get("TTY_COMPATIBLE"), self.get("FORCE_COLOR")) {
                (Some("0"), _) => false,
                (Some("1"), _) => true,
                (_, Some(force)) => !force.is_empty(),
                _ => self.is_tty(stderr),
            }
        })
    }

    /// `rich_utils._get_rich_console(stderr)`: Typer's settings applied to rich's
    /// own detection.
    #[must_use]
    pub fn rich_console(&self, stderr: bool) -> Console {
        let max_width = self
            .get("TERMINAL_WIDTH")
            .filter(|value| !value.is_empty())
            .and_then(py_int);
        let is_terminal = self.is_terminal(stderr);
        let fixed_width = max_width.or_else(|| self.digits("COLUMNS"));
        let fixed_height = self.digits("LINES");
        let term = self.get("TERM").unwrap_or("").to_lowercase();
        let dumb = is_terminal && (term == "dumb" || term == "unknown");
        let width = match (fixed_width, fixed_height) {
            (Some(fixed), Some(_)) => fixed,
            _ if dumb => 80,
            _ => fixed_width.unwrap_or_else(|| self.measured_width()),
        };
        Console {
            // A negative width clamps to zero.
            width: usize::try_from(width).unwrap_or(0),
            color: is_terminal && !dumb,
            no_color: self.truthy("NO_COLOR"),
        }
    }

    /// rich's width when nothing fixes it: `COLUMNS`, else the first terminal's
    /// columns, with 0 or nothing meaning 80.
    fn measured_width(&self) -> i64 {
        self.digits("COLUMNS")
            .or_else(|| {
                self.sizes
                    .iter()
                    .flatten()
                    .next()
                    .map(|&(columns, _)| i64::from(columns))
            })
            .filter(|&width| width != 0)
            .unwrap_or(80)
    }

    /// click's `HelpFormatter` width: `max(min(terminal columns, 80) - 2, 50)`.
    #[must_use]
    pub fn usage_width(&self) -> usize {
        let mut columns = self.get("COLUMNS").and_then(py_int).unwrap_or(0);
        if columns <= 0 {
            // click asks the terminal only when COLUMNS or LINES is unusable, and
            // COLUMNS being unusable is the only case that reads the answer.
            let [_, stdout_size, _] = self.sizes;
            columns = match stdout_size.unwrap_or((80, 24)) {
                (0, _) => 80,
                (size_columns, _) => i64::from(size_columns),
            };
        }
        // `columns` is positive here, so the conversion cannot fail.
        usize::try_from(columns.min(80)).map_or(50, |width| width.saturating_sub(2).max(50))
    }

    /// `TYPER_USE_RICH`, read the way `parse_boolean_env_var` reads it.
    #[must_use]
    pub fn use_rich(&self) -> bool {
        !matches!(
            self.get("TYPER_USE_RICH").map(str::to_lowercase).as_deref(),
            Some("n" | "no" | "f" | "false" | "off" | "0")
        )
    }

    /// click's `should_strip_ansi`: echo strips escapes from anything not a terminal.
    #[must_use]
    pub const fn strips_ansi(&self, stderr: bool) -> bool {
        !self.is_tty(stderr)
    }
}

/// Python's `int(str)` for the spellings environment variables use.
fn py_int(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    let (sign, digits) = trimmed.strip_prefix('-').map_or_else(
        || (1_i64, trimmed.strip_prefix('+').unwrap_or(trimmed)),
        |rest| (-1_i64, rest),
    );
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let cleaned: String = digits
        .chars()
        .filter(|character| *character != '_')
        .collect();
    if !cleaned.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    // A parsed run of digits is non-negative, so negating it cannot overflow.
    cleaned
        .parse::<i64>()
        .ok()
        .map(|number| number.strict_mul(sign))
}

/// What follows one ANSI CSI escape at the start of `text` (`ESC [`, then digits,
/// `;` or `?`, then a letter), or `None` when `text` does not start with one.
fn after_escape(text: &str) -> Option<&str> {
    let params = text.strip_prefix("\x1b[")?;
    let terminator = params.trim_start_matches(|character: char| {
        character == ';' || character == '?' || character.is_ascii_digit()
    });
    let mut chars = terminator.chars();
    let letter = chars.next()?;
    letter.is_ascii_alphabetic().then_some(chars.as_str())
}

/// click's `_ansi_re` removal.
#[must_use]
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        if let Some(after) = after_escape(rest) {
            rest = after;
            continue;
        }
        let mut chars = rest.chars();
        let Some(character) = chars.next() else {
            return out;
        };
        out.push(character);
        rest = chars.as_str();
    }
}
