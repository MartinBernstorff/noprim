//! OWNER: agent E. Port of `noprim_cli.main`: the Typer app as it behaves through
//! Typer 0.27's vendored click, including the rich-formatted help and errors.
//!
//! Parsing is click's `_OptionParser`, processing order is click's
//! `iter_params_for_processing`, and every line printed goes through the same rich
//! layout Typer uses (see `cli::rich`), so help, usage errors and their framing match
//! the Python CLI byte for byte.
pub mod completion;
pub mod env;
pub mod py;
pub mod rich;

use crate::baseline::{self, BaselineLayout, Failure};
use crate::model::{Baseline, CheckReport};
use crate::render::{
    self, Duration, GroupAxes, GroupAxis, OutputFormat, RenderOptions, Rendered, RunOutcome,
};
use crate::settings::{LoadedSettings, Settings};
use env::Environment;
use rich::{Column, Panel, Renderable, Style, Table, Text};
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const GROUP_HELP: &str = "Find function parameters annotated with primitive types.";

/// A settings field as the help reads it: (name, description, repeatable).
pub type Field = (&'static str, &'static str, bool);

/// `Settings::fields`, consulted only when help is rendered.
pub type Fields<'f> = &'f dyn Fn() -> Vec<Field>;

/// What a run printed and how it exits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// Runs the CLI and returns the exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    // The interpreter applies PYTHONWARNINGS at startup, complaining about bad options
    // before anything else runs.
    let pythonwarnings =
        std::env::var_os("PYTHONWARNINGS").map(|v| v.to_string_lossy().into_owned());
    for complaint in crate::parse::configure_warnings(pythonwarnings.as_deref()) {
        eprintln!("{complaint}");
    }
    let env = Environment::from_process();
    let args: Vec<String> = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let output = match invoke(&args, &env, &Settings::fields) {
        Flow::Exit(output) => output,
        Flow::Check(call) => execute(&call, &env),
    };
    use std::io::Write;
    let stdout = std::io::stdout()
        .write_all(output.stdout.as_bytes())
        .and_then(|_| std::io::stdout().flush());
    let stderr = std::io::stderr()
        .write_all(output.stderr.as_bytes())
        .and_then(|_| std::io::stderr().flush());
    match (stdout, stderr) {
        (Err(e), _) | (_, Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => 1,
        _ => output.code,
    }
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

    fn usage_pieces(&self) -> &'static str {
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
        if width >= prefix_len + 20 {
            py::wrap_text(self.usage_pieces(), width, &prefix, &" ".repeat(prefix_len))
        } else {
            let indent = " ".repeat(7 + 4);
            format!(
                "{prefix}\n{}",
                py::wrap_text(self.usage_pieces(), width, &indent, &indent)
            )
        }
    }

    fn options(&self) -> &'static [Opt] {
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
    fn new(message: String, ctx: Option<&Ctx>) -> UsageError {
        UsageError {
            message,
            kind: ErrorKind::Usage,
            ctx: ctx.cloned(),
        }
    }

    fn bad_parameter(message: String, hint: Option<String>, ctx: &Ctx) -> UsageError {
        UsageError {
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
        self.values.iter().find(|(d, _)| *d == dest).map(|(_, v)| v)
    }

    fn set(&mut self, dest: &'static str, value: Parsed) {
        match self.values.iter_mut().find(|(d, _)| *d == dest) {
            Some(slot) => slot.1 = value,
            None => self.values.push((dest, value)),
        }
        self.order.push(dest);
    }

    fn append(&mut self, dest: &'static str, value: String) {
        match self.values.iter_mut().find(|(d, _)| *d == dest) {
            Some((_, Parsed::Values(values))) => values.push(value),
            _ => self.values.push((dest, Parsed::Values(vec![value]))),
        }
        self.order.push(dest);
    }
}

/// `_split_opt`: (prefix, rest).
fn split_opt(opt: &str) -> (&str, &str) {
    let Some(first) = opt.chars().next() else {
        return ("", opt);
    };
    if first.is_alphanumeric() {
        return ("", opt);
    }
    let width = first.len_utf8();
    if opt[width..].starts_with(first) {
        (&opt[..2 * width], &opt[2 * width..])
    } else {
        (&opt[..width], &opt[width..])
    }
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

struct Parser<'c> {
    ctx: &'c Ctx,
    names: Vec<Registered>,
    interspersed: bool,
}

impl<'c> Parser<'c> {
    fn new(ctx: &'c Ctx) -> Parser<'c> {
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
            .find(|r| !is_short(r.name) && r.name == name)
    }

    fn short(&self, name: &str) -> Option<&Registered> {
        self.names
            .iter()
            .find(|r| is_short(r.name) && r.name == name)
    }

    fn parse(&self, args: &[String]) -> Result<State, UsageError> {
        self.parse_in_place(&mut args.to_vec())
    }

    /// click's `parse_args` consumes the very list it is given, and Typer's command
    /// resolution reads that list afterwards, so the consumption is observable.
    fn parse_in_place(&self, args: &mut Vec<String>) -> Result<State, UsageError> {
        let mut state = State {
            rargs: std::mem::take(args),
            ..State::default()
        };
        let result = self.process_args(&mut state);
        args.clone_from(&state.rargs);
        result.map(|_| state)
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

    fn process(&self, registered: &Registered, value: Option<String>, state: &mut State) {
        let opt = registered.opt;
        match (opt.kind, value) {
            (Kind::Flag, _) => state.set(opt.dest, Parsed::Flag(registered.constant)),
            (Kind::Strings, Some(value)) => state.append(opt.dest, value),
            (_, Some(value)) => state.set(opt.dest, Parsed::Value(value)),
            (_, None) => {}
        }
    }

    fn value_from_state(name: &str, state: &mut State) -> Result<String, UsageError> {
        if state.rargs.is_empty() {
            return Err(UsageError::new(
                format!("Option {} requires an argument.", py::repr(name)),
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
                .filter(|r| !is_short(r.name))
                .map(|r| r.name.to_string())
                .collect();
            let possibilities = py::get_close_matches(opt, &candidates);
            return Err(UsageError {
                message: format!("No such option: {opt}"),
                kind: ErrorKind::NoSuchOption(possibilities),
                ctx: Some(self.ctx.clone()),
            });
        };
        let value = if registered.opt.kind != Kind::Flag {
            if let Some(explicit) = explicit {
                state.rargs.insert(0, explicit);
            }
            Some(Self::value_from_state(opt, state)?)
        } else if explicit.is_some() {
            return Err(UsageError::new(
                format!("Option {} does not take a value.", py::repr(opt)),
                None,
            ));
        } else {
            None
        };
        self.process(registered, value, state);
        Ok(())
    }

    fn match_short(&self, arg: &str, state: &mut State) -> Result<(), UsageError> {
        let chars: Vec<char> = arg.chars().collect();
        let prefix = chars[0];
        for (index, ch) in chars.iter().enumerate().skip(1) {
            let opt = format!("{prefix}{ch}");
            let Some(registered) = self.short(&opt) else {
                return Err(UsageError {
                    message: format!("No such option: {opt}"),
                    kind: ErrorKind::NoSuchOption(Vec::new()),
                    ctx: Some(self.ctx.clone()),
                });
            };
            if registered.opt.kind != Kind::Flag {
                let rest: String = chars[index + 1..].iter().collect();
                let stop = !rest.is_empty();
                if stop {
                    state.rargs.insert(0, rest);
                }
                let value = Self::value_from_state(&opt, state)?;
                self.process(registered, Some(value), state);
                if stop {
                    break;
                }
            } else {
                self.process(registered, None, state);
            }
        }
        Ok(())
    }

    fn process_opts(&self, arg: &str, state: &mut State) -> Result<(), UsageError> {
        let (long_opt, explicit) = match arg.split_once('=') {
            Some((opt, value)) => (opt, Some(value.to_string())),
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

fn option_help(opt: &Opt, fields: Fields) -> String {
    if opt.from_settings {
        let (_, description, repeatable) = fields()
            .into_iter()
            .find(|(name, _, _)| *name == opt.dest)
            .unwrap_or((opt.dest, "", false));
        if repeatable {
            return format!("{description} Repeatable.");
        }
        return description.to_string();
    }
    opt.help.unwrap_or("").to_string()
}

/// `_make_rich_text(text=..., markup_mode="rich")`.
fn rich_text(text: &str, style: Option<Style>) -> Text {
    rich::option_highlighter(&rich::from_markup(&py::cleandoc(text), style))
}

/// `_get_parameter_help`.
fn parameter_help(help: &str, default: Option<&str>) -> Renderable {
    let mut items = Vec::new();
    if !help.is_empty() {
        let paragraphs: Vec<String> = help
            .split("\n\n")
            .map(|p| {
                if p.starts_with('\u{8}') {
                    format!("{}\n", p.trim_matches(['\u{8}', '\n']))
                } else {
                    p.replace('\n', " ").trim().to_string()
                }
            })
            .collect();
        items.push(Renderable::Text(rich_text(
            paragraphs.join("\n").trim(),
            None,
        )));
    }
    if let Some(default) = default {
        items.push(Renderable::Text(Text::new(
            &format!("[default: {default}]"),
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

fn option_row(opt: &Opt, fields: Fields) -> Vec<Renderable> {
    let long: Vec<&str> = opt
        .opts
        .iter()
        .copied()
        .filter(|o| o.contains("--"))
        .collect();
    let short: Vec<&str> = opt
        .opts
        .iter()
        .copied()
        .filter(|o| !o.contains("--"))
        .collect();
    let negative: Vec<&str> = opt
        .secondary
        .iter()
        .copied()
        .filter(|o| o.contains("--"))
        .collect();
    let negative_short: Vec<&str> = opt
        .secondary
        .iter()
        .copied()
        .filter(|o| !o.contains("--"))
        .collect();
    let metavar = match opt.kind {
        Kind::Strings => "<str>".to_string(),
        Kind::Path => "<path>".to_string(),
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
fn help_flow(ctx: &Ctx, env: &Environment, fields: Fields) -> Flow {
    if env.use_rich() {
        exit(help_output(ctx, env, fields) + "\n", String::new(), 0)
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
fn no_args_flow(ctx: &Ctx, env: &Environment, fields: Fields) -> Flow {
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
    sorted.sort_by_key(|o| split_opt(o).0.chars().count());
    sorted.join(", ")
}

/// click's `HelpFormatter.write_dl` at the given indent.
fn write_dl(rows: &[(String, String)], width: usize, indent: usize) -> String {
    let mut out = String::new();
    let first_width = rows
        .iter()
        .map(|(f, _)| f.chars().count())
        .max()
        .unwrap_or(0);
    let first_col = first_width.min(30) + 2;
    for (first, second) in rows {
        out.push_str(&format!("{}{first}", " ".repeat(indent)));
        if second.is_empty() {
            out.push('\n');
            continue;
        }
        if first.chars().count() <= first_col - 2 {
            out.push_str(&" ".repeat(first_col - first.chars().count()));
        } else {
            out.push('\n');
            out.push_str(&" ".repeat(first_col + indent));
        }
        let text_width = (width as isize - first_col as isize - 2).max(10) as usize;
        let wrapped = py::wrap_paragraphs(second, text_width, "", "");
        let mut lines = wrapped.lines();
        match lines.next() {
            Some(line) => {
                out.push_str(&format!("{line}\n"));
                for line in lines {
                    out.push_str(&format!("{}{line}\n", " ".repeat(first_col + indent)));
                }
            }
            None => out.push('\n'),
        }
    }
    out
}

/// click's `Command.get_help` as Typer formats it with rich disabled.
fn plain_help(ctx: &Ctx, env: &Environment, fields: Fields) -> String {
    let width = env.usage_width();
    let mut out = format!("{}\n", ctx.usage(env));
    if ctx.command == Command::Group {
        out.push('\n');
        out.push_str(&py::wrap_paragraphs(
            &py::cleandoc(GROUP_HELP),
            width,
            "  ",
            "  ",
        ));
        out.push('\n');
    }
    let section = |out: &mut String, name: &str, rows: Vec<(String, String)>| {
        out.push_str(&format!("\n{name}:\n"));
        out.push_str(&write_dl(&rows, width, 2));
    };
    if ctx.command == Command::Check {
        section(
            &mut out,
            "Arguments",
            vec![("paths...".into(), PATHS_HELP.into())],
        );
    }
    let rows = ctx
        .options()
        .iter()
        .map(|opt| {
            let write = |names: &[&str]| {
                let joined = join_options(names);
                match opt.kind {
                    Kind::Flag => joined,
                    Kind::Strings => format!("{joined} <str>"),
                    Kind::Path => format!("{joined} <path>"),
                    Kind::Choice(choices) => format!("{joined} <{}>", choices.join("|")),
                }
            };
            let mut names = write(opt.opts);
            if !opt.secondary.is_empty() {
                names = format!("{names} / {}", write(opt.secondary));
            }
            let mut help = option_help(opt, fields);
            if let Some(default) = opt.default_help {
                help = format!("{help}  [default: {default}]");
            }
            (names, help)
        })
        .collect();
    section(&mut out, "Options", rows);
    if ctx.command == Command::Group {
        section(&mut out, "Commands", vec![("check".into(), String::new())]);
    }
    out.trim_end_matches('\n').to_string()
}

/// `rich_utils.rich_format_help`, printed to stdout.
fn help_output(ctx: &Ctx, env: &Environment, fields: Fields) -> String {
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
        out.push_str(&console.print(&options_panel("Arguments", vec![row]), None));
    }
    let rows = ctx
        .options()
        .iter()
        .map(|o| option_row(o, fields))
        .collect();
    out.push_str(&console.print(&options_panel("Options", rows), None));
    if ctx.command == Command::Group {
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
        let panel = Panel {
            renderable: Box::new(Renderable::Table(table)),
            title: "Commands".into(),
            border_style: rich::get_style("dim"),
        };
        out.push_str(&console.print(&Renderable::Panel(panel), None));
    }
    out
}

// ------------------------------------------------------------------------ invocation

/// The `check` callback's arguments, converted and ready to run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckCall {
    pub prog: String,
    pub paths: Option<Vec<String>>,
    /// Config flags by settings field name, in parameter order; only those given.
    pub overrides: Vec<(&'static str, Value)>,
    pub baseline: Option<String>,
    pub baseline_layout: Option<BaselineLayout>,
    pub refresh: bool,
    pub quiet: bool,
    pub statistics: bool,
    pub group_by: Option<Vec<String>>,
    pub output_format: Option<OutputFormat>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    Exit(Output),
    Check(CheckCall),
}

fn exit(stdout: String, stderr: String, code: i32) -> Flow {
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
            .position(|n| *n == name)
            .unwrap_or(usize::MAX)
    };
    order.sort_by_key(|name| (*name != eager, index(name)));
    order
}

fn prog_name(args: &[String]) -> String {
    let argv0 = args.first().map(String::as_str).unwrap_or("noprim");
    argv0.rsplit('/').next().unwrap_or(argv0).to_string()
}

/// Parses and dispatches, as Typer's `_main` does, up to the `check` callback.
pub fn invoke(args: &[String], env: &Environment, fields: Fields) -> Flow {
    let ctx = Ctx {
        command: Command::Group,
        prog: prog_name(args),
    };
    let args = &args[args.len().min(1)..];
    if args.is_empty() {
        // NoArgsIsHelpError: the help prints while the error is built, then exit 2.
        return no_args_flow(&ctx, env, fields);
    }
    match group(&ctx, args, env, fields) {
        Ok(flow) => flow,
        Err(error) => Flow::Exit(error.output(env)),
    }
}

fn group(
    ctx: &Ctx,
    args: &[String],
    env: &Environment,
    fields: Fields,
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
                Ok(state) => match group_options(ctx, &state, env, fields) {
                    Some(flow) => return Ok(flow),
                    None => None,
                },
                Err(error) => Some(error),
            },
        }
        .unwrap_or_else(|| {
            UsageError::new(format!("No such command {}.", py::repr(name)), Some(ctx))
        });
        let matches = match remaining.first() {
            Some(typo) => py::get_close_matches(typo, &["check".to_string()]),
            None => Vec::new(),
        };
        if !matches.is_empty() {
            let suggestions: Vec<String> = matches.iter().map(|m| py::repr(m)).collect();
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
    check(&check_ctx, &rest[1..], env, fields)
}

fn group_options(ctx: &Ctx, state: &State, env: &Environment, fields: Fields) -> Option<Flow> {
    let declared = ["install_completion", "show_completion", "help"];
    for name in processing_order(&declared, &state.order, "help") {
        if state.get(name) != Some(&Parsed::Flag(true)) {
            continue;
        }
        match name {
            "help" => return Some(help_flow(ctx, env, fields)),
            "show_completion" => {
                let shell = completion::detect_shell(env.get("SHELL")).unwrap_or_default();
                return Some(match completion::completion_script(&ctx.prog, &shell) {
                    Ok(script) => exit(echo(env, &script, false), String::new(), 0),
                    Err(message) => exit(String::new(), echo(env, &message, true), 1),
                });
            }
            _ => {
                let shell = completion::detect_shell(env.get("SHELL"));
                return Some(match completion::install(&ctx.prog, shell) {
                    Ok(Ok((shell, path))) => {
                        let installed = format!(
                            "\x1b[32m{shell} completion installed in {}\x1b[0m",
                            path.display()
                        );
                        let stdout = echo(env, &installed, false)
                            + &echo(
                                env,
                                "Completion will take effect once you restart the terminal",
                                false,
                            );
                        exit(stdout, String::new(), 0)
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
    fields: Fields,
) -> Result<Flow, UsageError> {
    let mut state = Parser::new(ctx).parse(args)?;
    let positional: Vec<String> = std::mem::take(&mut state.largs)
        .into_iter()
        .chain(std::mem::take(&mut state.rargs))
        .collect();
    state.order.push("paths");
    let mut declared: Vec<&'static str> = vec!["paths"];
    declared.extend(CHECK_OPTIONS.iter().map(|o| o.dest));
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
        let opt = CHECK_OPTIONS.iter().find(|o| o.dest == name).unwrap();
        let hint = opt
            .opts
            .iter()
            .map(|o| format!("'{o}'"))
            .collect::<Vec<_>>()
            .join(" / ");
        let value = state.get(name).cloned();
        match (opt.kind, value) {
            (_, None) => {}
            (Kind::Choice(choices), Some(Parsed::Value(value))) => {
                if !choices.contains(&value.as_str()) {
                    let expected: Vec<String> = choices.iter().map(|c| py::repr(c)).collect();
                    let message = format!(
                        "{} is not one of {}.",
                        py::repr(&value),
                        expected.join(", ")
                    );
                    return Err(UsageError::bad_parameter(message, Some(hint), ctx));
                }
                match name {
                    "preset" => call.overrides.push((name, Value::from(value))),
                    "baseline_layout" => {
                        call.baseline_layout = Some(if value == "split" {
                            BaselineLayout::Split
                        } else {
                            BaselineLayout::Single
                        })
                    }
                    _ => {
                        call.output_format =
                            OutputFormat::ALL.into_iter().find(|f| f.as_str() == value)
                    }
                }
            }
            (Kind::Path, Some(Parsed::Value(value))) => {
                convert_path(&value, &hint, ctx)?;
                call.baseline = Some(value);
            }
            (Kind::Strings, Some(Parsed::Values(values))) => {
                if name == "group_by" {
                    call.group_by = Some(values);
                } else {
                    call.overrides.push((name, Value::from(values)));
                }
            }
            (Kind::Flag, Some(Parsed::Flag(flag))) => match name {
                "refresh" => call.refresh = flag,
                "quiet" => call.quiet = flag,
                "statistics" => call.statistics = flag,
                _ => call.overrides.push((name, Value::from(flag))),
            },
            _ => {}
        }
    }
    // Overrides go in parameter order, whatever order they were processed in.
    call.overrides
        .sort_by_key(|(name, _)| CHECK_OPTIONS.iter().position(|o| o.dest == *name));
    Ok(Flow::Check(call))
}

/// `TyperPath.convert` with `readable=True`: only an existing, unreadable path fails.
fn convert_path(value: &str, hint: &str, ctx: &Ctx) -> Result<(), UsageError> {
    if std::fs::metadata(value).is_ok() && !env::readable(value) {
        let message = format!("Path {} is not readable.", py::repr(value));
        return Err(UsageError::bad_parameter(
            message,
            Some(hint.to_string()),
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
        Failure::Baseline(e) => e.message.clone(),
        Failure::Other(message) => message.clone(),
    };
    Stop::Output(Output {
        stdout: String::new(),
        stderr: echo(env, &format!("error: {message}"), true),
        code: 2,
    })
}

fn emit(env: &Environment, rendered: Rendered) -> Output {
    Output {
        stdout: rendered
            .stdout
            .iter()
            .map(|l| echo(env, l, false))
            .collect(),
        stderr: rendered.stderr.iter().map(|l| echo(env, l, true)).collect(),
        code: rendered.exit_code,
    }
}

fn axes(names: &[String]) -> Result<GroupAxes, String> {
    let mut axes = Vec::new();
    for name in names
        .iter()
        .flat_map(|s| s.split(','))
        .map(|n| n.trim_matches(rich::py_isspace))
        .filter(|n| !n.is_empty())
    {
        let Some(axis) = GroupAxis::parse(name) else {
            let expected: Vec<&str> = GroupAxis::ALL.iter().map(|a| a.as_str()).collect();
            return Err(format!(
                "--group-by got an unknown axis: {name}; expected one of {}",
                expected.join(", ")
            ));
        };
        axes.push(axis);
    }
    if axes.is_empty() {
        return Err("--group-by needs at least one axis".into());
    }
    if let Some(repeated) = axes
        .iter()
        .find(|a| axes.iter().filter(|b| b == a).count() > 1)
    {
        return Err(format!(
            "--group-by got the same axis twice: {}",
            repeated.as_str()
        ));
    }
    Ok(GroupAxes(axes))
}

/// The settings `check` runs with: discovered from the cwd, then the flags on top.
fn settings(call: &CheckCall, cwd: &Path) -> Result<LoadedSettings, String> {
    let loaded = crate::settings::load_settings(cwd).map_err(|e| e.0)?;
    if call.overrides.is_empty() {
        return Ok(loaded);
    }
    let overrides: serde_json::Map<String, serde_json::Value> = call
        .overrides
        .iter()
        .map(|(name, value)| ((*name).to_string(), value.clone()))
        .collect();
    let settings = loaded.settings.overridden(&overrides).map_err(|e| e.0)?;
    Ok(LoadedSettings { settings, ..loaded })
}

/// The body of `check()` in main.py.
pub fn execute(call: &CheckCall, env: &Environment) -> Output {
    match execute_inner(call, env) {
        Ok(output) => output,
        Err(Stop::Output(output)) => output,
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
    let cwd = std::env::current_dir().map_err(|e| bad(call, e.to_string()))?;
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

    let targets: Vec<PathBuf> = match &call.paths {
        Some(paths) => paths
            .iter()
            .map(|p| crate::paths::pure_path(Path::new(p)))
            .collect(),
        None => vec![cwd.clone()],
    };
    let missing: Vec<&PathBuf> = targets
        .iter()
        .filter(|p| std::fs::metadata(p).is_err())
        .collect();
    if !missing.is_empty() {
        let stderr = missing
            .iter()
            .map(|p| {
                echo(
                    env,
                    &format!("error: {}: no such file or directory", p.display()),
                    true,
                )
            })
            .collect();
        return Err(Stop::Output(Output {
            stdout: String::new(),
            stderr,
            code: 2,
        }));
    }

    let started = std::time::Instant::now();
    let report = crate::check::check_paths(&targets, &settings)
        .map_err(|e| fail(env, &Failure::Other(e)))?;
    let elapsed = Duration(started.elapsed().as_secs_f64());

    let Some(baseline_spelling) = &call.baseline else {
        return Ok(emit(
            env,
            render::render(
                &RunOutcome {
                    report,
                    stale: 0,
                    written: None,
                },
                elapsed,
                &options,
            ),
        ));
    };
    let path = crate::paths::pure_path(Path::new(baseline_spelling));
    let layout = call.baseline_layout.unwrap_or(BaselineLayout::Split);
    let outcome = against_baseline(&report, &targets, &path, layout, call.refresh)
        .map_err(|e| fail(env, &e))?;

    if call.refresh || !baseline::baseline_exists(&path, layout).map_err(|e| fail(env, &e))? {
        let write = baseline::write_baseline(&path, &outcome.regenerated, layout, &outcome.touched)
            .map_err(|e| fail(env, &e))?;
        let written = render::baseline_written(
            &report,
            &outcome,
            &write,
            path.display().to_string(),
            layout,
        );
        return Ok(emit(env, render::render(&written, elapsed, &options)));
    }
    Ok(emit(
        env,
        render::render(
            &render::baseline_applied(&report, &outcome),
            elapsed,
            &options,
        ),
    ))
}

fn existing_baseline(
    path: &Path,
    layout: BaselineLayout,
    refresh: bool,
) -> Result<Baseline, Failure> {
    if !baseline::baseline_exists(path, layout)? {
        return Ok(Baseline::new());
    }
    match baseline::read_baseline(path, layout) {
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
) -> Result<crate::model::BaselineOutcome, Failure> {
    let existing = existing_baseline(path, layout, refresh)?;
    let keyed = baseline::keyed_violations(&report.violations, path)?;
    let prunable = baseline::prunable_files(report, targets, &existing, path)?;
    Ok(baseline::apply_baseline(&keyed, &existing, &prunable))
}

#[cfg(test)]
mod tests;
