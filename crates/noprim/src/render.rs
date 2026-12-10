//! OWNER: agent E. Port of `noprim_cli.render`.
//!
//! `render(outcome, elapsed, options)` turns a run into a [`Rendered`] — stdout lines,
//! stderr lines and an exit code — and nothing else prints. Wording, pluralisation,
//! sort order and exit codes all live here.
use crate::baseline::{Layout, Written};
use crate::model::{BaselineOutcome, CheckReport, FileError, Violation};
use crate::rules::message as rule_message;
use indexmap::IndexMap;
use serde_json::{Map, Value};

/// Seconds, as `perf_counter` differences are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Duration(pub f64);

/// `--output-format`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    /// One line per diagnostic.
    Text,
    /// One JSON document.
    Json,
}

impl OutputFormat {
    /// Every format, in the order `--help` lists them.
    pub const ALL: [Self; 2] = [Self::Text, Self::Json];

    /// The spelling `--output-format` takes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

/// What `--group-by` counts violations along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAxis {
    /// The rule code.
    Rule,
    /// The annotation text.
    Type,
    /// The annotated symbol's own name.
    Name,
    /// The file.
    Path,
}

impl GroupAxis {
    /// Declaration order, which is also the order of keys in a JSON group.
    pub const ALL: [Self; 4] = [Self::Rule, Self::Type, Self::Name, Self::Path];

    /// The spelling `--group-by` takes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Type => "type",
            Self::Name => "name",
            Self::Path => "path",
        }
    }

    /// The axis `value` spells, if any.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|axis| axis.as_str() == value)
    }
}

/// The axes `--statistics` groups by, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupAxes(pub Vec<GroupAxis>);

impl GroupAxes {
    /// `--group-by rule`, the default.
    #[must_use]
    pub fn default_axes() -> Self {
        Self(vec![GroupAxis::Rule])
    }
}

/// How a run is reported: the flags that shape the output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `--quiet`: no summary on stderr.
    pub quiet: bool,
    /// `--output-format`.
    pub output_format: OutputFormat,
    /// `--statistics`: counts instead of one line per violation.
    pub statistics: bool,
    /// `--group-by`.
    pub group_by: GroupAxes,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quiet: false,
            output_format: OutputFormat::Text,
            statistics: false,
            group_by: GroupAxes::default_axes(),
        }
    }
}

/// What `--write-baseline` recorded, for the summary line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenBaseline {
    /// `str(path)` of the baseline path, as Python prints it.
    pub path: String,
    /// The layout written.
    pub layout: Layout,
    /// Violations recorded.
    pub written: usize,
    /// Documents written.
    pub files: usize,
    /// Documents deleted.
    pub deleted: usize,
}

/// A finished run: what was found, and what the baseline made of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutcome {
    /// What the check found.
    pub report: CheckReport,
    /// Baseline entries that no longer match.
    pub stale: usize,
    /// Set when the run wrote a baseline rather than reporting.
    pub written: Option<WrittenBaseline>,
}

/// Everything a run prints, and how it exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    /// Lines for stdout.
    pub stdout: Vec<String>,
    /// Lines for stderr.
    pub stderr: Vec<String>,
    /// The process exit code.
    pub exit_code: i32,
}

/// `naturaldelta`-like duration: `round(seconds * 1000)` milliseconds under a second,
/// `f"{ms / 1000:.2f}s"` from there.
#[must_use]
#[expect(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Python's float arithmetic and round(), which the printed duration must match bit for bit"
)]
pub fn pretty_duration(duration: Duration) -> String {
    // Python's `round()` on a float: ties go to even.
    let milliseconds = (duration.0 * 1000.0).round_ties_even() as i64;
    let seconds = milliseconds.div_euclid(1000);
    let remainder = milliseconds.rem_euclid(1000);
    if seconds == 0 {
        return format!("{remainder}ms");
    }
    format!("{}s", format_fixed_2(milliseconds as f64 / 1000.0))
}

/// `f"{value:.2f}"`: rounds the exact binary value half-to-even, as `CPython` does.
fn format_fixed_2(value: f64) -> String {
    // Rust's `{:.2}` rounds the exact decimal expansion of the f64, ties to even,
    // which is CPython's behaviour too.
    format!("{value:.2}")
}

fn plural(count: usize, noun: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{suffix}")
}

fn found(report: &CheckReport) -> String {
    let suppressed = report
        .suppressed
        .iter()
        .filter(|entry| entry.reason.requested())
        .count();
    let mut clauses = vec![if report.violations.is_empty() {
        "no violations".to_owned()
    } else {
        format!("found {}", plural(report.violations.len(), "violation"))
    }];
    if suppressed > 0 {
        clauses.push(format!("{suppressed} suppressed"));
    }
    if !report.errors.is_empty() {
        clauses.push(plural(report.errors.len(), "error"));
    }
    clauses.join(", ")
}

/// One line of text output, with what it sorts by.
struct Diagnostic {
    filename: String,
    line: u32,
    column: u32,
    text: String,
}

fn rendered(diagnostic: &Diagnostic) -> String {
    format!(
        "{}:{}:{}: {}",
        diagnostic.filename, diagnostic.line, diagnostic.column, diagnostic.text
    )
}

fn error_diagnostic(error: &FileError) -> Diagnostic {
    Diagnostic {
        filename: error.filename.0.clone(),
        line: error.line,
        column: error.column,
        text: error.message.clone(),
    }
}

/// How a violation is worded.
type Message = dyn Fn(&Violation) -> String;

fn diagnostics(report: &CheckReport, message: &Message) -> Vec<String> {
    let mut located: Vec<Diagnostic> = report
        .violations
        .iter()
        .map(|violation| Diagnostic {
            filename: violation.filename.0.clone(),
            line: violation.line,
            column: violation.column,
            text: format!("{} {}", violation.code.0, message(violation)),
        })
        .chain(report.errors.iter().map(error_diagnostic))
        .collect();
    // Stable, like `sorted`.
    located.sort_by(|left, right| {
        (&left.filename, left.line, left.column).cmp(&(&right.filename, right.line, right.column))
    });
    located.iter().map(rendered).collect()
}

/// A JSON object with these keys, in this order.
fn object<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        let _replaced = map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

fn json_error(error: &FileError) -> Value {
    object([
        ("path", Value::from(error.filename.0.clone())),
        ("line", Value::from(error.line)),
        ("column", Value::from(error.column)),
        ("message", Value::from(error.message.clone())),
    ])
}

fn json_errors(report: &CheckReport) -> Value {
    Value::Array(report.errors.iter().map(json_error).collect())
}

fn json_violation(violation: &Violation) -> Value {
    object([
        ("path", Value::from(violation.filename.0.clone())),
        ("line", Value::from(violation.line)),
        ("column", Value::from(violation.column)),
        ("code", Value::from(violation.code.0.clone())),
        ("surface", Value::from(violation.surface.as_str())),
        ("name", Value::from(violation.qualname.leaf().0)),
        ("qualname", Value::from(violation.qualname.0.clone())),
        ("annotation", Value::from(violation.annotation.0.clone())),
    ])
}

fn json_report(report: &CheckReport) -> Value {
    object([
        (
            "violations",
            Value::Array(report.violations.iter().map(json_violation).collect()),
        ),
        ("errors", json_errors(report)),
    ])
}

/// `model_dump_json(indent=2)`: pydantic-core and `serde_json`'s pretty printer (the
/// alternate `Display`) format identically.
fn document(payload: &Value) -> Vec<String> {
    vec![format!("{payload:#}")]
}

struct Group {
    values: Vec<String>,
    count: usize,
}

fn axis_value(violation: &Violation, axis: GroupAxis) -> String {
    match axis {
        GroupAxis::Rule => violation.code.0.clone(),
        GroupAxis::Type => violation.annotation.0.clone(),
        GroupAxis::Name => violation.qualname.leaf().0,
        GroupAxis::Path => violation.filename.0.clone(),
    }
}

fn groups(report: &CheckReport, axes: &GroupAxes) -> Vec<Group> {
    let mut grouped: IndexMap<String, Group> = IndexMap::new();
    for violation in &report.violations {
        let values: Vec<String> = axes
            .0
            .iter()
            .map(|axis| axis_value(violation, *axis))
            .collect();
        let key = values.join("\x00");
        let group = grouped.entry(key).or_insert(Group { values, count: 0 });
        group.count = group.count.strict_add(1);
    }
    let mut groups: Vec<Group> = grouped.into_values().collect();
    groups.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.values.cmp(&right.values))
    });
    groups
}

fn statistics_lines(groups: &[Group]) -> Vec<String> {
    let width = groups
        .iter()
        .map(|group| group.count.to_string().len())
        .max()
        .unwrap_or(0);
    groups
        .iter()
        .map(|group| {
            let mut parts = vec![format!("{:>width$}", group.count)];
            parts.extend(group.values.iter().cloned());
            parts.join("  ")
        })
        .collect()
}

fn json_group(group: &Group, axes: &GroupAxes) -> Value {
    let mut map = Map::new();
    let _replaced = map.insert("count".into(), Value::from(group.count));
    // Keys come out in JsonGroup's declaration order, whatever order the axes are in.
    for axis in GroupAxis::ALL {
        let value = axes
            .0
            .iter()
            .position(|given| *given == axis)
            .and_then(|index| group.values.get(index));
        if let Some(text) = value {
            let _absent = map.insert(axis.as_str().into(), Value::from(text.clone()));
        }
    }
    Value::Object(map)
}

fn stale_error(count: usize) -> String {
    let subject = if count == 1 {
        format!("{count} baseline entry no longer matches")
    } else {
        format!("{count} baseline entries no longer match")
    };
    format!("error: {subject}; rerun with --write-baseline to prune")
}

fn summary_line(report: &CheckReport, elapsed: Duration, summary: &str) -> String {
    format!(
        "Checked {} in {} - {}",
        plural(report.checked.len(), "file"),
        pretty_duration(elapsed),
        summary
    )
}

fn wrote(written: &WrittenBaseline) -> String {
    let violations = plural(written.written, "violation");
    if written.layout == Layout::Single {
        return format!("wrote {violations} to {}", written.path);
    }
    let pruned = if written.deleted > 0 {
        format!(", deleted {}", plural(written.deleted, "file"))
    } else {
        String::new()
    };
    format!(
        "wrote {violations} to {} under {}{pruned}",
        plural(written.files, "file"),
        written.path
    )
}

fn summary(outcome: &RunOutcome) -> String {
    outcome
        .written
        .as_ref()
        .map_or_else(|| found(&outcome.report), wrote)
}

fn notices(outcome: &RunOutcome, elapsed: Duration, options: &Options) -> Vec<String> {
    if options.quiet {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if outcome.stale > 0 {
        lines.push(stale_error(outcome.stale));
    }
    lines.push(summary_line(&outcome.report, elapsed, &summary(outcome)));
    lines
}

fn statistics(report: &CheckReport, options: &Options) -> Vec<String> {
    let groups = groups(report, &options.group_by);
    if options.output_format == OutputFormat::Json {
        return document(&object([
            (
                "statistics",
                Value::Array(
                    groups
                        .iter()
                        .map(|group| json_group(group, &options.group_by))
                        .collect(),
                ),
            ),
            ("errors", json_errors(report)),
        ]));
    }
    // A count cannot express a file that would not parse, so those keep their line.
    let mut lines: Vec<String> = report
        .errors
        .iter()
        .map(|error| rendered(&error_diagnostic(error)))
        .collect();
    lines.extend(statistics_lines(&groups));
    lines
}

fn body(report: &CheckReport, options: &Options, message: &Message) -> Vec<String> {
    if options.statistics {
        return statistics(report, options);
    }
    if options.output_format == OutputFormat::Json {
        return document(&json_report(report));
    }
    diagnostics(report, message)
}

/// Everything a run prints, and its exit code.
#[must_use]
pub fn render(outcome: &RunOutcome, elapsed: Duration, options: &Options) -> Rendered {
    with_message(outcome, elapsed, options, &rule_message)
}

/// `render`, with the rule wording injected so the formatting is testable alone.
#[must_use]
pub fn with_message(
    outcome: &RunOutcome,
    elapsed: Duration,
    options: &Options,
    message: &Message,
) -> Rendered {
    // Writing a baseline records the violations rather than reporting them, so only
    // the errors remain worth printing.
    let reportable;
    let report = if outcome.written.is_none() {
        &outcome.report
    } else {
        reportable = CheckReport {
            violations: Vec::new(),
            ..outcome.report.clone()
        };
        &reportable
    };
    let found = report
        .violations
        .len()
        .strict_add(report.errors.len())
        .strict_add(outcome.stale);
    Rendered {
        stdout: body(report, options, message),
        stderr: notices(outcome, elapsed, options),
        exit_code: i32::from(found > 0),
    }
}

/// The outcome of a run that wrote a baseline.
#[must_use]
pub fn baseline_written(
    report: &CheckReport,
    outcome: &BaselineOutcome,
    write: Written,
    path: String,
    layout: Layout,
) -> RunOutcome {
    RunOutcome {
        report: report.clone(),
        stale: 0,
        written: Some(WrittenBaseline {
            path,
            layout,
            written: outcome.regenerated.len(),
            files: write.written,
            deleted: write.deleted,
        }),
    }
}

/// The outcome of a run checked against a baseline.
#[must_use]
pub fn baseline_applied(report: &CheckReport, outcome: &BaselineOutcome) -> RunOutcome {
    let mut suppressed = report.suppressed.clone();
    suppressed.extend(outcome.suppressed.iter().cloned());
    RunOutcome {
        report: CheckReport {
            violations: outcome.reported.clone(),
            suppressed,
            ..report.clone()
        },
        stale: outcome.stale.len(),
        written: None,
    }
}

#[cfg(test)]
mod tests;
