//! OWNER: agent E. Port of `noprim_cli.main`: the Typer app as it behaves through
//! Typer 0.27's vendored click, including the rich-formatted help and errors.
//!
//! Parsing is click's `_OptionParser`, processing order is click's
//! `iter_params_for_processing`, and every line printed goes through the same rich
//! layout Typer uses (see `cli::rich`), so help, usage errors and their framing match
//! the Python CLI byte for byte.
pub mod completion;
pub mod env;
pub mod python;
pub mod rich;

use crate::baseline::{self, Failure, Layout as BaselineLayout};
use crate::check::run as check_paths;
use crate::model::{Baseline, BaselineOutcome, CheckReport};
use crate::parse::configure_warnings;
use crate::paths::pure_path;
use crate::render::{
    self, Duration, GroupAxes, GroupAxis, Options as RenderOptions, OutputFormat, Rendered,
    RunOutcome,
};
use crate::settings::{LoadedSettings, Settings, load_settings};
use core::fmt::Write as _;
use core::mem::take;
use env::Environment;
use rich::{Column, Panel, Renderable, Style, Table, Text};
use serde_json::{Map, Value};
use std::env::{current_dir, var_os};
use std::ffi::OsString;
use std::fs::metadata;
use std::io::{Error as IoError, ErrorKind as IoErrorKind, Write as _, stderr, stdout};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const GROUP_HELP: &str = "Find function parameters annotated with primitive types.";

/// A settings field as the help reads it: (name, description, repeatable).
pub type Field = (&'static str, &'static str, bool);

/// `Settings::fields`, consulted only when help is rendered.
pub type Fields = dyn Fn() -> Vec<Field>;

/// What a run printed and how it exits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// Everything printed to stdout.
    pub stdout: String,
    /// Everything printed to stderr.
    pub stderr: String,
    /// The exit code.
    pub code: i32,
}

/// Runs the CLI, flushing everything it printed, and returns the exit code.
#[must_use]
pub fn run(os_args: Vec<OsString>) -> ExitCode {
    // The interpreter applies PYTHONWARNINGS at startup, complaining about bad options
    // before anything else runs.
    let pythonwarnings = var_os("PYTHONWARNINGS").map(|value| value.to_string_lossy().into_owned());
    for complaint in configure_warnings(pythonwarnings.as_deref()) {
        // Unbuffered, like the interpreter's own warning output; a stderr that cannot
        // be written to is reported by the final write below.
        let _unwritten: Result<(), IoError> = writeln!(stderr(), "{complaint}");
    }
    let env = Environment::from_process();
    let args: Vec<String> = os_args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let output = match invoke(&args, &env, &Settings::fields) {
        Flow::Exit(output) => output,
        Flow::Check(call) => execute(&call, &env),
    };
    let output_written = stdout()
        .write_all(output.stdout.as_bytes())
        .and_then(|()| stdout().flush());
    let errors_written = stderr()
        .write_all(output.stderr.as_bytes())
        .and_then(|()| stderr().flush());
    let code = match (output_written, errors_written) {
        (Err(error), _) | (_, Err(error)) if error.kind() == IoErrorKind::BrokenPipe => 1_i32,
        _ => output.code,
    };
    // Every code the CLI produces is 0, 1 or 2, so none is out of range.
    u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
}

// ------------------------------------------------------------------------ parameters

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `list[str]`: `multiple=True`, `<str>`.
    Strings,
    /// A bool flag; `secondary` holds the off switch if there is one.
    Flag,
    Choice(&'static [&'static str]),
    Path,
}

#[derive(Clone, Copy, Debug)]
struct Opt {
    dest: &'static str,
    opts: &'static [&'static str],
    secondary: &'static [&'static str],
    kind: Kind,
    help: Option<&'static str>,
    /// Help taken from the settings field of the same name.
    from_settings: bool,
    default_help: Option<&'static str>,
}

const fn config(dest: &'static str, opt: &'static [&'static str], kind: Kind) -> Opt {
    Opt {
        dest,
        opts: opt,
        secondary: &[],
        kind,
        help: None,
        from_settings: true,
        default_help: None,
    }
}

const fn plain(
    dest: &'static str,
    opts: &'static [&'static str],
    kind: Kind,
    help: &'static str,
) -> Opt {
    Opt {
        dest,
        opts,
        secondary: &[],
        kind,
        help: Some(help),
        from_settings: false,
        default_help: None,
    }
}

const PRESETS: &[&str] = &["core", "all"];
const LAYOUTS: &[&str] = &["split", "single"];
const FORMATS: &[&str] = &["text", "json"];

const HELP: Opt = plain(
    "help",
    &["--help"],
    Kind::Flag,
    "Show this message and exit.",
);

const CHECK_OPTIONS: [Opt; 21] = [
    config("allow", &["--allow"], Kind::Strings),
    config("deny", &["--deny"], Kind::Strings),
    config("ignore_names", &["--ignore-names"], Kind::Strings),
    config(
        "ignore_param_names",
        &["--ignore-param-names"],
        Kind::Strings,
    ),
    config(
        "ignore_attribute_names",
        &["--ignore-attribute-names"],
        Kind::Strings,
    ),
    config(
        "ignore_inner_classes",
        &["--ignore-inner-classes"],
        Kind::Strings,
    ),
    Opt {
        dest: "exempt_typer_args",
        opts: &["--exempt-typer-args"],
        secondary: &["--no-exempt-typer-args"],
        kind: Kind::Flag,
        help: None,
        from_settings: true,
        default_help: None,
    },
    config(
        "extend_root_models",
        &["--extend-root-models"],
        Kind::Strings,
    ),
    config("exclude", &["--exclude"], Kind::Strings),
    config("preset", &["--preset"], Kind::Choice(PRESETS)),
    config("select", &["--select"], Kind::Strings),
    config("extend_select", &["--extend-select"], Kind::Strings),
    config("ignore", &["--ignore"], Kind::Strings),
    plain(
        "baseline",
        &["--baseline"],
        Kind::Path,
        "Suppress violations recorded at this path, writing it if absent.",
    ),
    plain(
        "baseline_layout",
        &["--baseline-layout"],
        Kind::Choice(LAYOUTS),
        "Record one file per source file, or one shared file.",
    ),
    plain(
        "refresh",
        &["--write-baseline"],
        Kind::Flag,
        "Rewrite an existing baseline.",
    ),
    plain(
        "quiet",
        &["--quiet", "-q"],
        Kind::Flag,
        "Suppress the summary.",
    ),
    plain(
        "statistics",
        &["--statistics"],
        Kind::Flag,
        "Print counts instead of one line each.",
    ),
    plain(
        "group_by",
        &["--group-by"],
        Kind::Strings,
        "Axes to count --statistics along: rule, type, name or path. Comma-separated, repeatable.",
    ),
    Opt {
        dest: "output_format",
        opts: &["--output-format"],
        secondary: &[],
        kind: Kind::Choice(FORMATS),
        help: Some("How to print what was found."),
        from_settings: false,
        default_help: Some("text"),
    },
    HELP,
];

const GROUP_OPTIONS: [Opt; 3] = [
    plain(
        "install_completion",
        &["--install-completion"],
        Kind::Flag,
        "Install completion for the current shell.",
    ),
    plain(
        "show_completion",
        &["--show-completion"],
        Kind::Flag,
        "Show completion for the current shell, to copy it or customize the installation.",
    ),
    HELP,
];

const PATHS_HELP: &str = "Files or directories to check.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Group,
    Check,
}

/// The click context: which command, under which program name.
#[derive(Clone, Debug)]
struct Ctx {
    command: Command,
    prog: String,
}

impl Ctx {
    fn command_path(&self) -> String {
        match self.command {
            Command::Group => self.prog.clone(),
            Command::Check => format!("{} check", self.prog),
        }
    }

    const fn usage_pieces(&self) -> &'static str {
        match self.command {
            Command::Group => "[OPTIONS] COMMAND [ARGS]...",
            Command::Check => "[OPTIONS] [paths]...",
        }
    }

    /// `ctx.get_usage()`: click's `HelpFormatter.write_usage`, newline stripped.
    fn usage(&self, env: &Environment) -> String {
        let width = env.usage_width();
        let prefix = format!("Usage: {} ", self.command_path());
        let prefix_len = prefix.chars().count();
        if width >= prefix_len.strict_add(20) {
            python::wrap_text(self.usage_pieces(), width, &prefix, &" ".repeat(prefix_len))
        } else {
            let indent = " ".repeat(7 + 4);
            format!(
                "{prefix}\n{}",
                python::wrap_text(self.usage_pieces(), width, &indent, &indent)
            )
        }
    }

    const fn options(&self) -> &'static [Opt] {
        match self.command {
            Command::Group => &GROUP_OPTIONS,
            Command::Check => &CHECK_OPTIONS,
        }
    }
}

// ------------------------------------------------------------------------ errors

#[derive(Clone, Debug, PartialEq, Eq)]
enum ErrorKind {
    Usage,
    NoSuchOption(Vec<String>),
    /// `BadParameter`, with the parameter hint if click attached one.
    BadParameter(Option<String>),
}

#[derive(Clone, Debug)]
struct UsageError {
    message: String,
    kind: ErrorKind,
    ctx: Option<Ctx>,
}

impl UsageError {
    fn new(message: String, ctx: Option<&Ctx>) -> Self {
        Self {
            message,
            kind: ErrorKind::Usage,
            ctx: ctx.cloned(),
        }
    }

    fn bad_parameter(message: String, hint: Option<String>, ctx: &Ctx) -> Self {
        Self {
            message,
            kind: ErrorKind::BadParameter(hint),
            ctx: Some(ctx.clone()),
        }
    }

    fn format_message(&self) -> String {
        match &self.kind {
            ErrorKind::Usage => self.message.clone(),
            ErrorKind::NoSuchOption(possibilities) if possibilities.is_empty() => {
                self.message.clone()
            }
            ErrorKind::NoSuchOption(possibilities) => {
                let mut sorted = possibilities.clone();
                sorted.sort();
                format!("{} (Possible options: {})", self.message, sorted.join(", "))
            }
            ErrorKind::BadParameter(Some(hint)) => {
                format!("Invalid value for {hint}: {}", self.message)
            }
            ErrorKind::BadParameter(None) => format!("Invalid value: {}", self.message),
        }
    }

    /// `rich_utils.rich_format_error` (or click's `UsageError.show` without rich),
    /// then `sys.exit(2)`.
    fn output(&self, env: &Environment) -> Output {
        if !env.use_rich() {
            let mut stderr = String::new();
            if let Some(ctx) = &self.ctx {
                let hint = format!("Try '{} --help' for help.\n", ctx.command_path());
                stderr.push_str(&echo(env, &format!("{}\n{hint}", ctx.usage(env)), true));
            }
            stderr.push_str(&echo(
                env,
                &format!("Error: {}", self.format_message()),
                true,
            ));
            return Output {
                stdout: String::new(),
                stderr,
                code: 2,
            };
        }
        let console = env.rich_console(true);
        let mut stderr = String::new();
        if let Some(ctx) = &self.ctx {
            let usage = rich::option_highlighter(&Text::new(&ctx.usage(env), None));
            stderr.push_str(&console.print(&Renderable::Text(usage), rich::get_style("bold")));
            let hint = format!(
                "Try [blue]'{} --help'[/] for help.",
                rich::escape(&ctx.command_path())
            );
            stderr.push_str(&console.print_markup(&hint, rich::get_style("dim")));
        }
        let message = rich::option_highlighter(&Text::new(&self.format_message(), None));
        let panel = Panel {
            renderable: Box::new(Renderable::Text(message)),
            title: "Error".into(),
            border_style: rich::get_style("red"),
        };
        stderr.push_str(&console.print(&Renderable::Panel(panel), None));
        Output {
            stdout: String::new(),
            stderr,
            code: 2,
        }
    }
}

// ------------------------------------------------------------------------ parser

#[derive(Clone, Debug, PartialEq, Eq)]
enum Parsed {
    Flag(bool),
    Value(String),
    Values(Vec<String>),
}

#[derive(Default)]
struct State {
    values: Vec<(&'static str, Parsed)>,
    order: Vec<&'static str>,
    largs: Vec<String>,
    rargs: Vec<String>,
}

impl State {
    fn get(&self, dest: &str) -> Option<&Parsed> {
        self.values
            .iter()
            .find(|(name, _)| *name == dest)
            .map(|(_, parsed)| parsed)
    }

    fn set(&mut self, dest: &'static str, value: Parsed) {
        match self.values.iter_mut().find(|(name, _)| *name == dest) {
            Some(slot) => slot.1 = value,
            None => self.values.push((dest, value)),
        }
        self.order.push(dest);
    }

    fn append(&mut self, dest: &'static str, value: String) {
        match self.values.iter_mut().find(|(name, _)| *name == dest) {
            Some((_, Parsed::Values(values))) => values.push(value),
            _ => self.values.push((dest, Parsed::Values(vec![value]))),
        }
        self.order.push(dest);
    }
}

/// `_split_opt`: (prefix, rest).
fn split_opt(opt: &str) -> (&str, &str) {
    let mut chars = opt.chars();
    let Some(first) = chars.next() else {
        return ("", opt);
    };
    if first.is_alphanumeric() {
        return ("", opt);
    }
    let width = first.len_utf8();
    let prefix_len = if chars.as_str().starts_with(first) {
        width.strict_mul(2)
    } else {
        width
    };
    // Both candidate lengths end on a character boundary.
    opt.split_at_checked(prefix_len).unwrap_or(("", opt))
}

fn is_short(opt: &str) -> bool {
    let (prefix, rest) = split_opt(opt);
    prefix.chars().count() == 1 && rest.chars().count() == 1
}

/// One option name as the parser registers it: the name, its parameter, and the
/// constant a flag stores (`True` for opts, `False` for secondary opts).
struct Registered {
    name: &'static str,
    opt: &'static Opt,
    constant: bool,
}

struct Parser<'ctx> {
    ctx: &'ctx Ctx,
    names: Vec<Registered>,
    interspersed: bool,
}

impl<'ctx> Parser<'ctx> {
    fn new(ctx: &'ctx Ctx) -> Self {
        let mut names = Vec::new();
        for opt in ctx.options() {
            for name in opt.opts {
                names.push(Registered {
                    name,
                    opt,
                    constant: true,
                });
            }
            for name in opt.secondary {
                names.push(Registered {
                    name,
                    opt,
                    constant: false,
                });
            }
        }
        Parser {
            ctx,
            names,
            interspersed: ctx.command == Command::Check,
        }
    }

    fn long(&self, name: &str) -> Option<&Registered> {
        self.names
            .iter()
            .find(|registered| !is_short(registered.name) && registered.name == name)
    }

    fn short(&self, name: &str) -> Option<&Registered> {
        self.names
            .iter()
            .find(|registered| is_short(registered.name) && registered.name == name)
    }

    fn parse(&self, args: &[String]) -> Result<State, UsageError> {
        self.parse_in_place(&mut args.to_vec())
    }

    /// click's `parse_args` consumes the very list it is given, and Typer's command
    /// resolution reads that list afterwards, so the consumption is observable.
    fn parse_in_place(&self, args: &mut Vec<String>) -> Result<State, UsageError> {
        let mut state = State {
            rargs: take(args),
            ..State::default()
        };
        let result = self.process_args(&mut state);
        args.clone_from(&state.rargs);
        result.map(|()| state)
    }

    fn process_args(&self, state: &mut State) -> Result<(), UsageError> {
        while !state.rargs.is_empty() {
            let arg = state.rargs.remove(0);
            if arg == "--" {
                break;
            } else if arg.starts_with('-') && arg.chars().count() > 1 {
                self.process_opts(&arg, state)?;
            } else if self.interspersed {
                state.largs.push(arg);
            } else {
                state.rargs.insert(0, arg);
                break;
            }
        }
        Ok(())
    }

    fn process(registered: &Registered, given: Option<String>, state: &mut State) {
        let opt = registered.opt;
        match (opt.kind, given) {
            (Kind::Flag, _) => state.set(opt.dest, Parsed::Flag(registered.constant)),
            (Kind::Strings, Some(value)) => state.append(opt.dest, value),
            (_, Some(value)) => state.set(opt.dest, Parsed::Value(value)),
            (_, None) => {}
        }
    }

    fn value_from_state(name: &str, state: &mut State) -> Result<String, UsageError> {
        if state.rargs.is_empty() {
            return Err(UsageError::new(
                format!("Option {} requires an argument.", python::repr(name)),
                None,
            ));
        }
        Ok(state.rargs.remove(0))
    }

    fn match_long(
        &self,
        opt: &str,
        explicit: Option<String>,
        state: &mut State,
    ) -> Result<(), UsageError> {
        let Some(registered) = self.long(opt) else {
            let candidates: Vec<String> = self
                .names
                .iter()
                .filter(|registered| !is_short(registered.name))
                .map(|registered| registered.name.to_owned())
                .collect();
            let possibilities = python::get_close_matches(opt, &candidates);
            return Err(UsageError {
                message: format!("No such option: {opt}"),
                kind: ErrorKind::NoSuchOption(possibilities),
                ctx: Some(self.ctx.clone()),
            });
        };
        let value = if registered.opt.kind != Kind::Flag {
            if let Some(attached) = explicit {
                state.rargs.insert(0, attached);
            }
            Some(Self::value_from_state(opt, state)?)
        } else if explicit.is_some() {
            return Err(UsageError::new(
                format!("Option {} does not take a value.", python::repr(opt)),
                None,
            ));
        } else {
            None
        };
        Self::process(registered, value, state);
        Ok(())
    }

    fn match_short(&self, arg: &str, state: &mut State) -> Result<(), UsageError> {
        let mut remaining = arg.chars();
        let Some(prefix) = remaining.next() else {
            return Ok(());
        };
        loop {
            let Some(letter) = remaining.next() else {
                return Ok(());
            };
            let opt = format!("{prefix}{letter}");
            let Some(registered) = self.short(&opt) else {
                return Err(UsageError {
                    message: format!("No such option: {opt}"),
                    kind: ErrorKind::NoSuchOption(Vec::new()),
                    ctx: Some(self.ctx.clone()),
                });
            };
            if registered.opt.kind == Kind::Flag {
                Self::process(registered, None, state);
                continue;
            }
            // The rest of the word is this option's value.
            let attached = remaining.as_str();
            let stop = !attached.is_empty();
            if stop {
                state.rargs.insert(0, attached.to_owned());
            }
            let value = Self::value_from_state(&opt, state)?;
            Self::process(registered, Some(value), state);
            if stop {
                return Ok(());
            }
        }
    }

    fn process_opts(&self, arg: &str, state: &mut State) -> Result<(), UsageError> {
        let (long_opt, explicit) = match arg.split_once('=') {
            Some((opt, value)) => (opt, Some(value.to_owned())),
            None => (arg, None),
        };
        match self.match_long(long_opt, explicit, state) {
            Err(error) if matches!(error.kind, ErrorKind::NoSuchOption(_)) => {
                let head: String = arg.chars().take(2).collect();
                if head != "--" && head != "-" {
                    return self.match_short(arg, state);
                }
                Err(error)
            }
            other => other,
        }
    }
}

// ------------------------------------------------------------------------ help

fn option_help(opt: &Opt, fields: &Fields) -> String {
    if opt.from_settings {
        let (_, description, repeatable) = fields()
            .into_iter()
            .find(|(name, _, _)| *name == opt.dest)
            .unwrap_or((opt.dest, "", false));
        if repeatable {
            return format!("{description} Repeatable.");
        }
        return description.to_owned();
    }
    opt.help.unwrap_or("").to_owned()
}

/// `_make_rich_text(text=..., markup_mode="rich")`.
fn rich_text(text: &str, style: Option<Style>) -> Text {
    rich::option_highlighter(&rich::from_markup(&python::cleandoc(text), style))
}

/// `_get_parameter_help`.
fn parameter_help(help: &str, default: Option<&str>) -> Renderable {
    let mut items = Vec::new();
    if !help.is_empty() {
        let paragraphs: Vec<String> = help
            .split("\n\n")
            .map(|paragraph| {
                if paragraph.starts_with('\u{8}') {
                    format!("{}\n", paragraph.trim_matches(['\u{8}', '\n']))
                } else {
                    paragraph.replace('\n', " ").trim().to_owned()
                }
            })
            .collect();
        items.push(Renderable::Text(rich_text(
            paragraphs.join("\n").trim(),
            None,
        )));
    }
    if let Some(shown) = default {
        items.push(Renderable::Text(Text::new(
            &format!("[default: {shown}]"),
            rich::get_style("dim"),
        )));
    }
    Renderable::Columns(items)
}

fn options_panel(name: &str, rows: Vec<Vec<Renderable>>) -> Renderable {
    let mut table = Table::new(true);
    for row in rows {
        table.add_row(row.into_iter().map(Some).collect());
    }
    Renderable::Panel(Panel {
        renderable: Box::new(Renderable::Table(table)),
        title: name.into(),
        border_style: rich::get_style("dim"),
    })
}

fn option_row(opt: &Opt, fields: &Fields) -> Vec<Renderable> {
    let long: Vec<&str> = opt
        .opts
        .iter()
        .copied()
        .filter(|name| name.contains("--"))
        .collect();
    let short: Vec<&str> = opt
        .opts
        .iter()
        .copied()
        .filter(|name| !name.contains("--"))
        .collect();
    let negative: Vec<&str> = opt
        .secondary
        .iter()
        .copied()
        .filter(|name| name.contains("--"))
        .collect();
    let negative_short: Vec<&str> = opt
        .secondary
        .iter()
        .copied()
        .filter(|name| !name.contains("--"))
        .collect();
    let metavar = match opt.kind {
        Kind::Strings => "<str>".to_owned(),
        Kind::Path => "<path>".to_owned(),
        Kind::Choice(choices) => format!("<{}>", choices.join("|")),
        Kind::Flag => String::new(),
    };
    let mut types = Text::new("", rich::get_style("bold yellow"));
    types.overflow = Some(rich::Overflow::Fold);
    types.append_str(&metavar, None);
    vec![
        Renderable::Text(rich::option_highlighter(&Text::new(&long.join(","), None))),
        Renderable::Text(rich::option_highlighter(&Text::new(&short.join(","), None))),
        Renderable::Text(rich::negative_highlighter(&Text::new(
            &negative.join(","),
            None,
        ))),
        Renderable::Text(rich::negative_highlighter(&Text::new(
            &negative_short.join(","),
            None,
        ))),
        Renderable::Text(rich::types_highlighter(&types)),
        parameter_help(&option_help(opt, fields), opt.default_help),
    ]
}

/// `--help`: the help page and click's extra blank `echo`, exit 0.
fn help_flow(ctx: &Ctx, env: &Environment, fields: &Fields) -> Flow {
    if env.use_rich() {
        exit(
            format!("{}\n", help_output(ctx, env, fields)),
            String::new(),
            0,
        )
    } else {
        exit(
            echo(env, &plain_help(ctx, env, fields), false),
            String::new(),
            0,
        )
    }
}

/// `no_args_is_help`: rich prints the page while the error is built; plain click
/// echoes it to stderr. Either way, exit 2.
fn no_args_flow(ctx: &Ctx, env: &Environment, fields: &Fields) -> Flow {
    if env.use_rich() {
        exit(help_output(ctx, env, fields), String::new(), 2)
    } else {
        exit(
            String::new(),
            echo(env, &plain_help(ctx, env, fields), true),
            2,
        )
    }
}

/// click's `join_options`: shortest prefix first.
fn join_options(opts: &[&str]) -> String {
    let mut sorted: Vec<&str> = opts.to_vec();
    sorted.sort_by_key(|name| split_opt(name).0.chars().count());
    sorted.join(", ")
}

/// click's `HelpFormatter.write_dl` at the given indent.
fn write_dl(rows: &[(String, String)], width: usize, indent: usize) -> String {
    let mut out = String::new();
    let first_width = rows
        .iter()
        .map(|(term, _)| term.chars().count())
        .max()
        .unwrap_or(0);
    let first_col = first_width.min(30).strict_add(2);
    let margin = " ".repeat(first_col.strict_add(indent));
    // `max(width - first_col - 2, 10)`.
    let text_width = width.saturating_sub(first_col).saturating_sub(2).max(10);
    for (first, second) in rows {
        write!(out, "{}{first}", " ".repeat(indent)).unwrap_or_default();
        if second.is_empty() {
            out.push('\n');
            continue;
        }
        let first_len = first.chars().count();
        if first_len <= first_col.strict_sub(2) {
            out.push_str(&" ".repeat(first_col.strict_sub(first_len)));
        } else {
            out.push('\n');
            out.push_str(&margin);
        }
        let wrapped = python::wrap_paragraphs(second, text_width, "", "");
        let mut lines = wrapped.lines();
        // No lines at all still ends the row.
        writeln!(out, "{}", lines.next().unwrap_or("")).unwrap_or_default();
        for line in lines {
            writeln!(out, "{margin}{line}").unwrap_or_default();
        }
    }
    out
}

/// One `HelpFormatter.section` of `write_dl` rows, two spaces in.
fn write_section(out: &mut String, name: &str, rows: &[(String, String)], width: usize) {
    write!(out, "\n{name}:\n").unwrap_or_default();
    out.push_str(&write_dl(rows, width, 2));
}

/// click's `Command.get_help` as Typer formats it with rich disabled.
fn plain_help(ctx: &Ctx, env: &Environment, fields: &Fields) -> String {
    let width = env.usage_width();
    let mut out = format!("{}\n", ctx.usage(env));
    if ctx.command == Command::Group {
        out.push('\n');
        out.push_str(&python::wrap_paragraphs(
            &python::cleandoc(GROUP_HELP),
            width,
            "  ",
            "  ",
        ));
        out.push('\n');
    }
    if ctx.command == Command::Check {
        write_section(
            &mut out,
            "Arguments",
            &[("paths...".into(), PATHS_HELP.into())],
            width,
        );
    }
    let rows: Vec<(String, String)> = ctx
        .options()
        .iter()
        .map(|opt| {
            let spell = |names: &[&str]| {
                let joined = join_options(names);
                match opt.kind {
                    Kind::Flag => joined,
                    Kind::Strings => format!("{joined} <str>"),
                    Kind::Path => format!("{joined} <path>"),
                    Kind::Choice(choices) => format!("{joined} <{}>", choices.join("|")),
                }
            };
            let mut names = spell(opt.opts);
            if !opt.secondary.is_empty() {
                names = format!("{names} / {}", spell(opt.secondary));
            }
            let mut help = option_help(opt, fields);
            if let Some(default) = opt.default_help {
                help = format!("{help}  [default: {default}]");
            }
            (names, help)
        })
        .collect();
    write_section(&mut out, "Options", &rows, width);
    if ctx.command == Command::Group {
        write_section(
            &mut out,
            "Commands",
            &[("check".into(), String::new())],
            width,
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// `rich_utils.rich_format_help`, printed to stdout.
fn help_output(ctx: &Ctx, env: &Environment, fields: &Fields) -> String {
    let console = env.rich_console(false);
    let mut out = String::new();
    let usage = rich::option_highlighter(&Text::new(&ctx.usage(env), None));
    out.push_str(&console.print(
        &Renderable::Padding(Box::new(Renderable::Text(usage)), (1, 1, 1, 1)),
        rich::get_style("bold"),
    ));
    if ctx.command == Command::Group {
        let help = Renderable::Group(vec![Renderable::Text(rich_text(GROUP_HELP, None))]);
        out.push_str(&console.print(
            &Renderable::Padding(
                Box::new(Renderable::AlignLeft(Box::new(help))),
                (0, 1, 1, 1),
            ),
            None,
        ));
    }
    if ctx.command == Command::Check {
        out.push_str(&console.print(&arguments_panel(), None));
    }
    let rows = ctx
        .options()
        .iter()
        .map(|opt| option_row(opt, fields))
        .collect();
    out.push_str(&console.print(&options_panel("Options", rows), None));
    if ctx.command == Command::Group {
        out.push_str(&console.print(&commands_panel(), None));
    }
    out
}

/// The `Arguments` panel of `check --help`: the one `paths` argument.
fn arguments_panel() -> Renderable {
    let mut types = Text::new("", rich::get_style("bold yellow"));
    types.overflow = Some(rich::Overflow::Fold);
    types.append_str("<path>", None);
    let row = vec![
        Renderable::Text(Text::new("", None)),
        Renderable::Text(rich::option_highlighter(&Text::new("paths", None))),
        Renderable::Text(Text::new("", None)),
        Renderable::Text(Text::new("", None)),
        Renderable::Text(rich::types_highlighter(&types)),
        parameter_help(PATHS_HELP, None),
    ];
    options_panel("Arguments", vec![row])
}

/// The `Commands` panel of the group's help: the one `check` command.
fn commands_panel() -> Renderable {
    let mut table = Table::new(true);
    table.columns.push(Column {
        width: Some(5),
        no_wrap: true,
        style: rich::get_style("bold cyan"),
        ..Column::new()
    });
    table.columns.push(Column {
        ratio: Some(10),
        ..Column::new()
    });
    table.add_row(vec![
        Some(Renderable::Text(Text::new("check", None))),
        Some(Renderable::Text(rich_text("", None))),
    ]);
    Renderable::Panel(Panel {
        renderable: Box::new(Renderable::Table(table)),
        title: "Commands".into(),
        border_style: rich::get_style("dim"),
    })
}

// ------------------------------------------------------------------------ invocation

/// The `check` callback's arguments, converted and ready to run.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the check command's parameter list: --write-baseline, --quiet and --statistics are independent flags"
)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckCall {
    /// The program name, for messages.
    pub prog: String,
    /// The `paths` argument, if any were given.
    pub paths: Option<Vec<String>>,
    /// Config flags by settings field name, in parameter order; only those given.
    pub overrides: Vec<(&'static str, Value)>,
    /// `--baseline`.
    pub baseline: Option<String>,
    /// `--baseline-layout`.
    pub baseline_layout: Option<BaselineLayout>,
    /// `--write-baseline`.
    pub refresh: bool,
    /// `--quiet`.
    pub quiet: bool,
    /// `--statistics`.
    pub statistics: bool,
    /// `--group-by`, as given.
    pub group_by: Option<Vec<String>>,
    /// `--output-format`.
    pub output_format: Option<OutputFormat>,
}

/// Where parsing leaves a run: finished, or ready to call `check`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The run is over: help, a usage error or a completion command.
    Exit(Output),
    /// The `check` callback runs with these arguments.
    Check(CheckCall),
}

const fn exit(stdout: String, stderr: String, code: i32) -> Flow {
    Flow::Exit(Output {
        stdout,
        stderr,
        code,
    })
}

fn echo(env: &Environment, text: &str, stderr: bool) -> String {
    let line = format!("{text}\n");
    if env.strips_ansi(stderr) {
        env::strip_ansi(&line)
    } else {
        line
    }
}

/// click's `iter_params_for_processing`: eager first, then by first appearance.
fn processing_order(
    declared: &[&'static str],
    invoked: &[&'static str],
    eager: &str,
) -> Vec<&'static str> {
    let mut order: Vec<&'static str> = declared.to_vec();
    let index = |name: &str| {
        invoked
            .iter()
            .position(|invoked_name| *invoked_name == name)
            .unwrap_or(usize::MAX)
    };
    order.sort_by_key(|name| (*name != eager, index(name)));
    order
}

fn prog_name(args: &[String]) -> String {
    let argv0 = args.first().map_or("noprim", String::as_str);
    argv0.rsplit('/').next().unwrap_or(argv0).to_owned()
}

/// Parses and dispatches, as Typer's `_main` does, up to the `check` callback.
pub fn invoke(args: &[String], env: &Environment, fields: &Fields) -> Flow {
    let ctx = Ctx {
        command: Command::Group,
        prog: prog_name(args),
    };
    let command_args = args.get(1..).unwrap_or_default();
    if command_args.is_empty() {
        // NoArgsIsHelpError: the help prints while the error is built, then exit 2.
        return no_args_flow(&ctx, env, fields);
    }
    match group(&ctx, command_args, env, fields) {
        Ok(flow) => flow,
        Err(error) => Flow::Exit(error.output(env)),
    }
}

fn group(
    ctx: &Ctx,
    args: &[String],
    env: &Environment,
    fields: &Fields,
) -> Result<Flow, UsageError> {
    let state = Parser::new(ctx).parse(args)?;
    if let Some(flow) = group_options(ctx, &state, env, fields) {
        return Ok(flow);
    }
    let rest: Vec<String> = state.largs.iter().chain(&state.rargs).cloned().collect();
    let Some(name) = rest.first() else {
        return Err(UsageError::new("Missing command.".into(), Some(ctx)));
    };
    if name != "check" {
        let mut remaining = rest.clone();
        let mut error = match split_opt(name).0 {
            "" => None,
            // `self.parse_args(ctx, args)`: options again, callbacks included.
            _ => match Parser::new(ctx).parse_in_place(&mut remaining) {
                Ok(reparsed) => match group_options(ctx, &reparsed, env, fields) {
                    Some(flow) => return Ok(flow),
                    None => None,
                },
                Err(error) => Some(error),
            },
        }
        .unwrap_or_else(|| {
            UsageError::new(
                format!("No such command {}.", python::repr(name)),
                Some(ctx),
            )
        });
        let matches = remaining.first().map_or_else(Vec::new, |typo| {
            python::get_close_matches(typo, &["check".to_owned()])
        });
        if !matches.is_empty() {
            let suggestions: Vec<String> =
                matches.iter().map(|found| python::repr(found)).collect();
            error.message = format!(
                "{}. Did you mean {}?",
                error.message.trim_end_matches('.'),
                suggestions.join(", ")
            );
        }
        return Err(error);
    }
    let check_ctx = Ctx {
        command: Command::Check,
        prog: ctx.prog.clone(),
    };
    check(&check_ctx, rest.get(1..).unwrap_or_default(), env, fields)
}

fn group_options(ctx: &Ctx, state: &State, env: &Environment, fields: &Fields) -> Option<Flow> {
    let declared = ["install_completion", "show_completion", "help"];
    for name in processing_order(&declared, &state.order, "help") {
        if state.get(name) != Some(&Parsed::Flag(true)) {
            continue;
        }
        match name {
            "help" => return Some(help_flow(ctx, env, fields)),
            "show_completion" => {
                let shell = completion::detect_shell(env.get("SHELL")).unwrap_or_default();
                return Some(match completion::script(&ctx.prog, &shell) {
                    Ok(script) => exit(echo(env, &script, false), String::new(), 0),
                    Err(message) => exit(String::new(), echo(env, &message, true), 1),
                });
            }
            _ => {
                let shell = completion::detect_shell(env.get("SHELL"));
                return Some(match completion::install(&ctx.prog, shell) {
                    Ok(Ok((installed_shell, path))) => {
                        let installed = format!(
                            "\x1b[32m{installed_shell} completion installed in {}\x1b[0m",
                            path.display()
                        );
                        let restart = "Completion will take effect once you restart the terminal";
                        let printed = format!(
                            "{}{}",
                            echo(env, &installed, false),
                            echo(env, restart, false)
                        );
                        exit(printed, String::new(), 0)
                    }
                    Ok(Err(message)) => exit(echo(env, &message, false), String::new(), 1),
                    Err(error) => exit(
                        String::new(),
                        echo(env, &format!("error: {error}"), true),
                        1,
                    ),
                });
            }
        }
    }
    None
}

fn check(
    ctx: &Ctx,
    args: &[String],
    env: &Environment,
    fields: &Fields,
) -> Result<Flow, UsageError> {
    let mut state = Parser::new(ctx).parse(args)?;
    let positional: Vec<String> = take(&mut state.largs)
        .into_iter()
        .chain(take(&mut state.rargs))
        .collect();
    state.order.push("paths");
    let mut declared: Vec<&'static str> = vec!["paths"];
    declared.extend(CHECK_OPTIONS.iter().map(|opt| opt.dest));
    let mut call = CheckCall {
        prog: ctx.prog.clone(),
        ..CheckCall::default()
    };
    for name in processing_order(&declared, &state.order, "help") {
        if name == "help" {
            if state.get("help") == Some(&Parsed::Flag(true)) {
                return Ok(help_flow(ctx, env, fields));
            }
            continue;
        }
        if name == "paths" {
            for path in &positional {
                convert_path(path, "'paths'", ctx)?;
            }
            call.paths = (!positional.is_empty()).then(|| positional.clone());
            continue;
        }
        // Every other declared name is a check option.
        let Some(opt) = CHECK_OPTIONS.iter().find(|opt| opt.dest == name) else {
            continue;
        };
        if let Some(parsed) = state.get(name).cloned() {
            convert_option(&mut call, opt, parsed, ctx)?;
        }
    }
    // Overrides go in parameter order, whatever order they were processed in.
    call.overrides
        .sort_by_key(|(name, _)| CHECK_OPTIONS.iter().position(|opt| opt.dest == *name));
    Ok(Flow::Check(call))
}

/// Converts one given option and stores it on `call`, as its click type would.
fn convert_option(
    call: &mut CheckCall,
    opt: &Opt,
    parsed: Parsed,
    ctx: &Ctx,
) -> Result<(), UsageError> {
    let name = opt.dest;
    let hint = opt
        .opts
        .iter()
        .map(|spelling| format!("'{spelling}'"))
        .collect::<Vec<_>>()
        .join(" / ");
    match (opt.kind, parsed) {
        (Kind::Choice(choices), Parsed::Value(value)) => {
            if !choices.contains(&value.as_str()) {
                let expected: Vec<String> =
                    choices.iter().map(|choice| python::repr(choice)).collect();
                let message = format!(
                    "{} is not one of {}.",
                    python::repr(&value),
                    expected.join(", ")
                );
                return Err(UsageError::bad_parameter(message, Some(hint), ctx));
            }
            store_choice(call, name, value);
        }
        (Kind::Path, Parsed::Value(value)) => {
            convert_path(&value, &hint, ctx)?;
            call.baseline = Some(value);
        }
        (Kind::Strings, Parsed::Values(values)) => {
            if name == "group_by" {
                call.group_by = Some(values);
            } else {
                call.overrides.push((name, Value::from(values)));
            }
        }
        (Kind::Flag, Parsed::Flag(flag)) => match name {
            "refresh" => call.refresh = flag,
            "quiet" => call.quiet = flag,
            "statistics" => call.statistics = flag,
            _ => call.overrides.push((name, Value::from(flag))),
        },
        _ => {}
    }
    Ok(())
}

/// Stores a valid choice: `--preset` as an override, the rest on `call` itself.
fn store_choice(call: &mut CheckCall, name: &'static str, value: String) {
    match name {
        "preset" => call.overrides.push((name, Value::from(value))),
        "baseline_layout" => {
            call.baseline_layout = Some(if value == "split" {
                BaselineLayout::Split
            } else {
                BaselineLayout::Single
            });
        }
        _ => {
            call.output_format = OutputFormat::ALL
                .into_iter()
                .find(|format| format.as_str() == value);
        }
    }
}

/// `TyperPath.convert` with `readable=True`: only an existing, unreadable path fails.
fn convert_path(value: &str, hint: &str, ctx: &Ctx) -> Result<(), UsageError> {
    if metadata(value).is_ok() && !env::readable(value) {
        let message = format!("Path {} is not readable.", python::repr(value));
        return Err(UsageError::bad_parameter(
            message,
            Some(hint.to_owned()),
            ctx,
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------------ the check command

/// Everything the callback can end in short of rendering a report.
enum Stop {
    Usage(UsageError),
    Output(Output),
}

/// `ConfigError` and the other `typer.BadParameter`s the callback raises.
fn bad(call: &CheckCall, message: String) -> Stop {
    let ctx = Ctx {
        command: Command::Check,
        prog: call.prog.clone(),
    };
    Stop::Usage(UsageError {
        message,
        kind: ErrorKind::BadParameter(None),
        ctx: Some(ctx),
    })
}

fn fail(env: &Environment, error: &Failure) -> Stop {
    let message = match error {
        Failure::Baseline(baseline_error) => baseline_error.message.clone(),
        Failure::Other(message) => message.clone(),
    };
    Stop::Output(Output {
        stdout: String::new(),
        stderr: echo(env, &format!("error: {message}"), true),
        code: 2,
    })
}

fn emit(env: &Environment, rendered: &Rendered) -> Output {
    Output {
        stdout: rendered
            .stdout
            .iter()
            .map(|line| echo(env, line, false))
            .collect(),
        stderr: rendered
            .stderr
            .iter()
            .map(|line| echo(env, line, true))
            .collect(),
        code: rendered.exit_code,
    }
}

fn axes(names: &[String]) -> Result<GroupAxes, String> {
    let mut chosen = Vec::new();
    for name in names
        .iter()
        .flat_map(|given| given.split(','))
        .map(|name| name.trim_matches(rich::py_isspace))
        .filter(|name| !name.is_empty())
    {
        let Some(axis) = GroupAxis::parse(name) else {
            let expected: Vec<&str> = GroupAxis::ALL
                .iter()
                .copied()
                .map(GroupAxis::as_str)
                .collect();
            return Err(format!(
                "--group-by got an unknown axis: {name}; expected one of {}",
                expected.join(", ")
            ));
        };
        chosen.push(axis);
    }
    if chosen.is_empty() {
        return Err("--group-by needs at least one axis".into());
    }
    if let Some(repeated) = chosen
        .iter()
        .find(|axis| chosen.iter().filter(|other| other == axis).count() > 1)
    {
        return Err(format!(
            "--group-by got the same axis twice: {}",
            repeated.as_str()
        ));
    }
    Ok(GroupAxes(chosen))
}

/// The settings `check` runs with: discovered from the cwd, then the flags on top.
fn settings(call: &CheckCall, cwd: &Path) -> Result<LoadedSettings, String> {
    let loaded = load_settings(cwd).map_err(|error| error.0)?;
    if call.overrides.is_empty() {
        return Ok(loaded);
    }
    let overrides: Map<String, Value> = call
        .overrides
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    let settings = loaded
        .settings
        .overridden(&overrides)
        .map_err(|error| error.0)?;
    Ok(LoadedSettings { settings, ..loaded })
}

/// The body of `check()` in main.py.
#[must_use]
pub fn execute(call: &CheckCall, env: &Environment) -> Output {
    match execute_inner(call, env) {
        Ok(output) | Err(Stop::Output(output)) => output,
        Err(Stop::Usage(error)) => error.output(env),
    }
}

/// The checks `check()` makes before it loads any settings.
fn precheck(call: &CheckCall) -> Result<(), Stop> {
    if call.refresh && call.baseline.is_none() {
        return Err(bad(
            call,
            "--write-baseline needs --baseline to say where to write".into(),
        ));
    }
    if call.baseline_layout.is_some() && call.baseline.is_none() {
        return Err(bad(
            call,
            "--baseline-layout needs --baseline to say where to write".into(),
        ));
    }
    if call.group_by.is_some() && !call.statistics {
        return Err(bad(
            call,
            "--group-by needs --statistics to have anything to group".into(),
        ));
    }
    Ok(())
}

fn execute_inner(call: &CheckCall, env: &Environment) -> Result<Output, Stop> {
    precheck(call)?;
    let cwd = current_dir().map_err(|error| bad(call, error.to_string()))?;
    let settings = settings(call, &cwd).map_err(|message| bad(call, message))?;
    let group_by = match &call.group_by {
        None => GroupAxes::default_axes(),
        Some(names) => axes(names).map_err(|message| bad(call, message))?,
    };
    let options = RenderOptions {
        quiet: call.quiet,
        output_format: call.output_format.unwrap_or(OutputFormat::Text),
        statistics: call.statistics,
        group_by,
    };
    let targets: Vec<PathBuf> = call.paths.as_ref().map_or_else(
        || vec![cwd],
        |paths| {
            paths
                .iter()
                .map(|path| pure_path(Path::new(path)))
                .collect()
        },
    );
    missing_targets(env, &targets)?;

    let started = Instant::now();
    let report =
        check_paths(&targets, &settings).map_err(|error| fail(env, &Failure::Other(error)))?;
    let finish = Finish {
        elapsed: Duration(started.elapsed().as_secs_f64()),
        options,
    };
    finish_run(call, env, &finish, report, &targets)
}

/// Fails the run when any target does not exist, naming each.
fn missing_targets(env: &Environment, targets: &[PathBuf]) -> Result<(), Stop> {
    let missing: Vec<&PathBuf> = targets
        .iter()
        .filter(|path| metadata(path).is_err())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let stderr = missing
        .iter()
        .map(|path| {
            echo(
                env,
                &format!("error: {}: no such file or directory", path.display()),
                true,
            )
        })
        .collect();
    Err(Stop::Output(Output {
        stdout: String::new(),
        stderr,
        code: 2,
    }))
}

/// How a finished run is rendered.
struct Finish {
    /// How long the check took.
    elapsed: Duration,
    /// What to print and how.
    options: RenderOptions,
}

impl Finish {
    /// Renders `outcome` and echoes it.
    fn emit(&self, env: &Environment, outcome: &RunOutcome) -> Output {
        emit(env, &render::render(outcome, self.elapsed, &self.options))
    }
}

/// The rest of `check()` once the paths are checked: print the report, or with
/// `--baseline` apply the baseline, writing it when it is absent or
/// `--write-baseline` asks.
fn finish_run(
    call: &CheckCall,
    env: &Environment,
    finish: &Finish,
    report: CheckReport,
    targets: &[PathBuf],
) -> Result<Output, Stop> {
    let Some(baseline_spelling) = &call.baseline else {
        return Ok(finish.emit(
            env,
            &RunOutcome {
                report,
                stale: 0,
                written: None,
            },
        ));
    };
    let path = pure_path(Path::new(baseline_spelling));
    let layout = call.baseline_layout.unwrap_or(BaselineLayout::Split);
    let outcome = against_baseline(&report, targets, &path, layout, call.refresh)
        .map_err(|error| fail(env, &error))?;

    if call.refresh || !baseline::exists(&path, layout).map_err(|error| fail(env, &error))? {
        let write = baseline::write(&path, &outcome.regenerated, layout, &outcome.touched)
            .map_err(|error| fail(env, &error))?;
        let written =
            render::baseline_written(&report, &outcome, write, path.display().to_string(), layout);
        return Ok(finish.emit(env, &written));
    }
    Ok(finish.emit(env, &render::baseline_applied(&report, &outcome)))
}

fn existing_baseline(
    path: &Path,
    layout: BaselineLayout,
    refresh: bool,
) -> Result<Baseline, Failure> {
    if !baseline::exists(path, layout)? {
        return Ok(Baseline::new());
    }
    match baseline::read(path, layout) {
        // --write-baseline is the remedy the error names, so it has to survive it.
        Err(Failure::Baseline(error)) if error.unsupported_version && refresh && error.outdated => {
            Ok(Baseline::new())
        }
        other => other,
    }
}

fn against_baseline(
    report: &CheckReport,
    targets: &[PathBuf],
    path: &Path,
    layout: BaselineLayout,
    refresh: bool,
) -> Result<BaselineOutcome, Failure> {
    let existing = existing_baseline(path, layout, refresh)?;
    let keyed = baseline::keyed_violations(&report.violations, path)?;
    let prunable = baseline::prunable_files(report, targets, &existing, path)?;
    Ok(baseline::apply(&keyed, &existing, &prunable))
}

#[cfg(test)]
mod tests;
