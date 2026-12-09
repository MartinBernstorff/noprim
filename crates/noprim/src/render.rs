//! OWNER: agent E. Port of `noprim_cli.render`.
//!
//! `render(outcome, elapsed, options)` turns a run into a [`Rendered`] — stdout lines,
//! stderr lines and an exit code — and nothing else prints. Wording, pluralisation,
//! sort order and exit codes all live here.
use crate::baseline::{BaselineLayout, BaselineWrite};
use crate::model::{BaselineOutcome, CheckReport, FileError, Violation};
use serde_json::{Map, Value};

/// Seconds, as `perf_counter` differences are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Duration(pub f64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    pub const ALL: [OutputFormat; 2] = [OutputFormat::Text, OutputFormat::Json];

    pub fn as_str(self) -> &'static str {
        match self {
            OutputFormat::Text => "text",
            OutputFormat::Json => "json",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAxis {
    Rule,
    Type,
    Name,
    Path,
}

impl GroupAxis {
    /// Declaration order, which is also the order of keys in a JSON group.
    pub const ALL: [GroupAxis; 4] = [
        GroupAxis::Rule,
        GroupAxis::Type,
        GroupAxis::Name,
        GroupAxis::Path,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            GroupAxis::Rule => "rule",
            GroupAxis::Type => "type",
            GroupAxis::Name => "name",
            GroupAxis::Path => "path",
        }
    }

    pub fn parse(value: &str) -> Option<GroupAxis> {
        GroupAxis::ALL
            .into_iter()
            .find(|axis| axis.as_str() == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupAxes(pub Vec<GroupAxis>);

impl GroupAxes {
    pub fn default_axes() -> GroupAxes {
        GroupAxes(vec![GroupAxis::Rule])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderOptions {
    pub quiet: bool,
    pub output_format: OutputFormat,
    pub statistics: bool,
    pub group_by: GroupAxes,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            quiet: false,
            output_format: OutputFormat::Text,
            statistics: false,
            group_by: GroupAxes::default_axes(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenBaseline {
    /// `str(path)` of the baseline path, as Python prints it.
    pub path: String,
    pub layout: BaselineLayout,
    pub written: usize,
    pub files: usize,
    pub deleted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutcome {
    pub report: CheckReport,
    pub stale: usize,
    pub written: Option<WrittenBaseline>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub exit_code: i32,
}

/// Python's `round()` on a float: ties go to even.
fn round_half_even(value: f64) -> i64 {
    value.round_ties_even() as i64
}

pub fn pretty_duration(duration: Duration) -> String {
    let milliseconds = round_half_even(duration.0 * 1000.0);
    let seconds = milliseconds.div_euclid(1000);
    let remainder = milliseconds.rem_euclid(1000);
    if seconds == 0 {
        return format!("{remainder}ms");
    }
    format!("{}s", format_fixed_2(milliseconds as f64 / 1000.0))
}

/// `f"{value:.2f}"`: rounds the exact binary value half-to-even, as CPython does.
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
        .filter(|s| s.reason.requested())
        .count();
    let mut clauses = vec![if report.violations.is_empty() {
        "no violations".to_string()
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

struct Diagnostic<'a> {
    filename: &'a str,
    line: u32,
    column: u32,
    text: String,
}

impl Diagnostic<'_> {
    fn rendered(&self) -> String {
        format!(
            "{}:{}:{}: {}",
            self.filename, self.line, self.column, self.text
        )
    }
}

fn error_diagnostic(error: &FileError) -> Diagnostic<'_> {
    Diagnostic {
        filename: &error.filename.0,
        line: error.line,
        column: error.column,
        text: error.message.clone(),
    }
}

type Message<'m> = &'m dyn Fn(&Violation) -> String;

fn diagnostics(report: &CheckReport, message: Message) -> Vec<String> {
    let mut located: Vec<Diagnostic> = report
        .violations
        .iter()
        .map(|v| Diagnostic {
            filename: &v.filename.0,
            line: v.line,
            column: v.column,
            text: format!("{} {}", v.code.0, message(v)),
        })
        .chain(report.errors.iter().map(error_diagnostic))
        .collect();
    // Stable, like `sorted`.
    located.sort_by(|a, b| (a.filename, a.line, a.column).cmp(&(b.filename, b.line, b.column)));
    located.iter().map(Diagnostic::rendered).collect()
}

fn json_error(error: &FileError) -> Value {
    let mut object = Map::new();
    object.insert("path".into(), Value::from(error.filename.0.clone()));
    object.insert("line".into(), Value::from(error.line));
    object.insert("column".into(), Value::from(error.column));
    object.insert("message".into(), Value::from(error.message.clone()));
    Value::Object(object)
}

fn json_errors(report: &CheckReport) -> Value {
    Value::Array(report.errors.iter().map(json_error).collect())
}

fn json_report(report: &CheckReport) -> Value {
    let violations = report
        .violations
        .iter()
        .map(|v| {
            let mut object = Map::new();
            object.insert("path".into(), Value::from(v.filename.0.clone()));
            object.insert("line".into(), Value::from(v.line));
            object.insert("column".into(), Value::from(v.column));
            object.insert("code".into(), Value::from(v.code.0.clone()));
            object.insert("surface".into(), Value::from(v.surface.as_str()));
            object.insert("name".into(), Value::from(v.qualname.leaf().0));
            object.insert("qualname".into(), Value::from(v.qualname.0.clone()));
            object.insert("annotation".into(), Value::from(v.annotation.0.clone()));
            Value::Object(object)
        })
        .collect();
    let mut object = Map::new();
    object.insert("violations".into(), Value::Array(violations));
    object.insert("errors".into(), json_errors(report));
    Value::Object(object)
}

/// `model_dump_json(indent=2)`: pydantic-core and serde_json format identically.
fn document(payload: &Value) -> Vec<String> {
    vec![serde_json::to_string_pretty(payload).expect("JSON values always serialise")]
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
    let mut grouped: indexmap::IndexMap<String, Group> = indexmap::IndexMap::new();
    for violation in &report.violations {
        let values: Vec<String> = axes
            .0
            .iter()
            .map(|axis| axis_value(violation, *axis))
            .collect();
        let key = values.join("\x00");
        grouped
            .entry(key)
            .or_insert(Group { values, count: 0 })
            .count += 1;
    }
    let mut groups: Vec<Group> = grouped.into_values().collect();
    groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.values.cmp(&b.values)));
    groups
}

fn statistics_lines(groups: &[Group]) -> Vec<String> {
    let width = groups
        .iter()
        .map(|g| g.count.to_string().len())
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
    let mut object = Map::new();
    object.insert("count".into(), Value::from(group.count));
    // Keys come out in JsonGroup's declaration order, whatever order the axes are in.
    for axis in GroupAxis::ALL {
        if let Some(index) = axes.0.iter().position(|a| *a == axis) {
            object.insert(
                axis.as_str().into(),
                Value::from(group.values[index].clone()),
            );
        }
    }
    Value::Object(object)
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
    if written.layout == BaselineLayout::Single {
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
    match &outcome.written {
        None => found(&outcome.report),
        Some(written) => wrote(written),
    }
}

fn notices(outcome: &RunOutcome, elapsed: Duration, options: &RenderOptions) -> Vec<String> {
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

fn statistics(report: &CheckReport, options: &RenderOptions) -> Vec<String> {
    let groups = groups(report, &options.group_by);
    if options.output_format == OutputFormat::Json {
        let mut object = Map::new();
        object.insert(
            "statistics".into(),
            Value::Array(
                groups
                    .iter()
                    .map(|g| json_group(g, &options.group_by))
                    .collect(),
            ),
        );
        object.insert("errors".into(), json_errors(report));
        return document(&Value::Object(object));
    }
    // A count cannot express a file that would not parse, so those keep their line.
    let mut lines: Vec<String> = report
        .errors
        .iter()
        .map(|e| error_diagnostic(e).rendered())
        .collect();
    lines.extend(statistics_lines(&groups));
    lines
}

fn body(report: &CheckReport, options: &RenderOptions, message: Message) -> Vec<String> {
    if options.statistics {
        return statistics(report, options);
    }
    if options.output_format == OutputFormat::Json {
        return document(&json_report(report));
    }
    diagnostics(report, message)
}

pub fn render(outcome: &RunOutcome, elapsed: Duration, options: &RenderOptions) -> Rendered {
    render_with(outcome, elapsed, options, &crate::rules::message)
}

/// `render`, with the rule wording injected so the formatting is testable alone.
pub fn render_with(
    outcome: &RunOutcome,
    elapsed: Duration,
    options: &RenderOptions,
    message: Message,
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
    let found = report.violations.len() + report.errors.len() + outcome.stale;
    Rendered {
        stdout: body(report, options, message),
        stderr: notices(outcome, elapsed, options),
        exit_code: if found > 0 { 1 } else { 0 },
    }
}

pub fn baseline_written(
    report: &CheckReport,
    outcome: &BaselineOutcome,
    write: &BaselineWrite,
    path: String,
    layout: BaselineLayout,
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
