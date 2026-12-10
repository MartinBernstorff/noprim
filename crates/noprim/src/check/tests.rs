//! Port of `noprim_io/test_check.py`, plus the walk-order and error-text guarantees
//! the Python suite leaves implicit.
use super::run as check_paths;
use crate::model::{CheckReport, SuppressionReason, Violation};
use crate::settings::{LoadedSettings, Settings};
use core::slice;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::env::temp_dir;
use std::fs::{
    Permissions, create_dir_all, read, read_dir, remove_dir_all, set_permissions,
    write as write_file,
};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process;

/// A fresh directory, resolved so it reads the same however it is reached, and
/// removed on drop.
#[derive(Debug)]
pub struct TempDir(pub PathBuf);

impl Default for TempDir {
    fn default() -> Self {
        Self::new()
    }
}

impl TempDir {
    /// A directory under the system temporary directory.
    #[must_use]
    pub fn new() -> Self {
        Self::under(&temp_dir())
    }

    /// A directory under `parent`, which may be relative.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created.
    #[must_use]
    pub fn under(parent: &Path) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "noprim-g-{}-{}",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let created = parent.join(name);
        create_dir_all(&created).unwrap();
        Self(if parent.is_absolute() {
            created.canonicalize().unwrap()
        } else {
            created
        })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a directory a test made unreadable may refuse to go.
        remove_dir_all(&self.0).unwrap_or_default();
    }
}

/// Writes `text` to `path`.
///
/// # Panics
///
/// When the file cannot be written.
pub fn write(path: &Path, text: &str) {
    write_file(path, text).unwrap();
}

fn leaves(report: &CheckReport) -> Vec<String> {
    report
        .violations
        .iter()
        .map(|violation: &Violation| violation.qualname.leaf().0)
        .collect()
}

fn sorted_leaves(report: &CheckReport) -> Vec<String> {
    let mut leaves = leaves(report);
    leaves.sort();
    leaves
}

fn excluding(root: &Path, patterns: &[&str]) -> LoadedSettings {
    let mut document = serde_json::Map::new();
    let _previous: Option<serde_json::Value> =
        document.insert("exclude".into(), serde_json::json!(patterns));
    LoadedSettings {
        settings: Settings::validate(&document).unwrap(),
        anchor: Some(root.to_path_buf()),
    }
}

fn check(paths: &[PathBuf]) -> CheckReport {
    check_paths(paths, &LoadedSettings::empty()).unwrap()
}

fn checked(report: &CheckReport) -> Vec<String> {
    report
        .checked
        .iter()
        .map(|file| file.0.display().to_string())
        .collect()
}

#[test]
fn checks_an_explicitly_named_file() {
    let tmp = TempDir::new();
    let target = tmp.path().join("bad.py");
    write(&target, "def greet(name: str) -> None: ...\n");

    assert_eq!(leaves(&check(&[target])), ["name"]);
}

#[test]
fn walks_a_directory_recursively() {
    let tmp = TempDir::new();
    create_dir_all(tmp.path().join("pkg")).unwrap();
    write(
        &tmp.path().join("pkg/deep.py"),
        "def f(a: int) -> None: ...\n",
    );
    write(&tmp.path().join("top.py"), "def g(b: str) -> None: ...\n");
    write(
        &tmp.path().join("notes.txt"),
        "def h(c: str) -> None: ...\n",
    );

    assert_eq!(sorted_leaves(&check(slice::from_ref(&tmp.0))), ["a", "b"]);
}

#[test]
fn skips_gitignored_files_when_walking() {
    let tmp = TempDir::new();
    write(&tmp.path().join(".gitignore"), ".venv/\ngenerated.py\n");
    create_dir_all(tmp.path().join(".venv")).unwrap();
    write(
        &tmp.path().join(".venv/vendored.py"),
        "def f(a: int) -> None: ...\n",
    );
    write(
        &tmp.path().join("generated.py"),
        "def g(b: int) -> None: ...\n",
    );
    write(&tmp.path().join("kept.py"), "def h(c: int) -> None: ...\n");

    assert_eq!(leaves(&check(slice::from_ref(&tmp.0))), ["c"]);
}

#[test]
fn lints_a_gitignored_file_when_named_explicitly() {
    let tmp = TempDir::new();
    write(&tmp.path().join(".gitignore"), "generated.py\n");
    let target = tmp.path().join("generated.py");
    write(&target, "def g(b: int) -> None: ...\n");

    assert_eq!(leaves(&check(&[target])), ["b"]);
}

#[test]
fn exclude_globs_match_root_relative_paths() {
    for (glob, expected) in [
        ("migrations/*", vec!["kept"]),
        ("**/old.py", vec!["kept"]),
        ("*.py", vec![]),
        ("/kept.py", vec!["migrated"]),
    ] {
        let tmp = TempDir::new();
        create_dir_all(tmp.path().join("migrations")).unwrap();
        write(
            &tmp.path().join("migrations/old.py"),
            "def f(migrated: int) -> None: ...\n",
        );
        write(
            &tmp.path().join("kept.py"),
            "def g(kept: int) -> None: ...\n",
        );

        let report = check_paths(slice::from_ref(&tmp.0), &excluding(tmp.path(), &[glob])).unwrap();

        assert_eq!(sorted_leaves(&report), expected, "{glob}");
    }
}

#[test]
fn accepts_repeated_exclude_globs() {
    let tmp = TempDir::new();
    write(&tmp.path().join("a.py"), "def f(a: int) -> None: ...\n");
    write(&tmp.path().join("b.py"), "def g(b: int) -> None: ...\n");
    write(&tmp.path().join("c.py"), "def h(c: int) -> None: ...\n");

    let report = check_paths(
        slice::from_ref(&tmp.0),
        &excluding(tmp.path(), &["a.py", "b.py"]),
    )
    .unwrap();

    assert_eq!(leaves(&report), ["c"]);
}

#[test]
fn skips_stub_files() {
    let tmp = TempDir::new();
    let stub = tmp.path().join("shim.pyi");
    write(&stub, "def f(a: int) -> None: ...\n");

    assert!(check(slice::from_ref(&tmp.0)).violations.is_empty());
    let named = check(&[stub]);
    assert!(named.violations.is_empty());
    assert!(named.checked.is_empty());
}

#[test]
fn does_not_follow_symlinked_directories() {
    let tmp = TempDir::new();
    let outside = tmp.path().join("outside");
    create_dir_all(&outside).unwrap();
    write(&outside.join("linked.py"), "def f(a: int) -> None: ...\n");
    let root = tmp.path().join("root");
    create_dir_all(&root).unwrap();
    symlink(&outside, root.join("link")).unwrap();

    assert!(check(&[root]).violations.is_empty());
}

#[test]
fn reads_an_explicitly_named_symlinked_file() {
    let tmp = TempDir::new();
    let real = tmp.path().join("real.py");
    write(&real, "def f(a: int) -> None: ...\n");
    let link = tmp.path().join("link.py");
    symlink(&real, &link).unwrap();

    assert_eq!(leaves(&check(&[link])), ["a"]);
}

#[test]
fn includes_symlinked_files_when_walking_but_not_dangling_ones() {
    let tmp = TempDir::new();
    let real = tmp.path().join("real.txt");
    write(&real, "def f(a: int) -> None: ...\n");
    symlink(&real, tmp.path().join("link.py")).unwrap();
    symlink(tmp.path().join("missing"), tmp.path().join("dangling.py")).unwrap();

    let report = check(slice::from_ref(&tmp.0));

    assert_eq!(
        checked(&report),
        [tmp.path().join("link.py").display().to_string()]
    );
}

#[test]
fn undecodable_file_is_reported_as_an_error_without_stopping_the_run() {
    let tmp = TempDir::new();
    write_file(
        tmp.path().join("binary.py"),
        b"\xfe\xff\x00def f(a: int): ...",
    )
    .unwrap();
    write(
        &tmp.path().join("readable.py"),
        "def g(b: int) -> None: ...\n",
    );

    let report = check(slice::from_ref(&tmp.0));

    assert_eq!(leaves(&report), ["b"]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].filename.0.ends_with("/binary.py"));
    assert_eq!((report.errors[0].line, report.errors[0].column), (1, 1));
    assert!(report.errors[0].message.starts_with("decode error: "));
}

fn make_repo(directory: &Path) {
    create_dir_all(directory.join(".git")).unwrap();
    create_dir_all(directory.join("src")).unwrap();
}

#[test]
fn respects_a_gitignore_above_the_walked_directory() {
    let tmp = TempDir::new();
    make_repo(tmp.path());
    write(&tmp.path().join(".gitignore"), "generated.py\n");
    write(
        &tmp.path().join("src/generated.py"),
        "def f(a: int) -> None: ...\n",
    );
    write(
        &tmp.path().join("src/kept.py"),
        "def g(b: int) -> None: ...\n",
    );

    assert_eq!(leaves(&check(&[tmp.path().join("src")])), ["b"]);
}

#[test]
fn ignores_a_gitignore_above_the_repo_root() {
    let tmp = TempDir::new();
    write(&tmp.path().join(".gitignore"), "*.py\n");
    create_dir_all(tmp.path().join("repo")).unwrap();
    make_repo(&tmp.path().join("repo"));
    write(
        &tmp.path().join("repo/src/kept.py"),
        "def g(b: int) -> None: ...\n",
    );

    assert_eq!(leaves(&check(&[tmp.path().join("repo/src")])), ["b"]);
}

#[test]
fn exclude_globs_are_relative_to_the_repo_root() {
    let tmp = TempDir::new();
    make_repo(tmp.path());
    write(
        &tmp.path().join("src/old.py"),
        "def f(a: int) -> None: ...\n",
    );
    write(
        &tmp.path().join("src/kept.py"),
        "def g(b: int) -> None: ...\n",
    );

    let report = check_paths(
        &[tmp.path().join("src")],
        &excluding(tmp.path(), &["/src/old.py"]),
    )
    .unwrap();

    assert_eq!(leaves(&report), ["b"]);
}

#[test]
fn exclude_globs_without_a_config_anchor_at_the_repo_root() {
    let tmp = TempDir::new();
    make_repo(tmp.path());
    write(
        &tmp.path().join("src/old.py"),
        "def f(a: int) -> None: ...\n",
    );
    write(
        &tmp.path().join("src/kept.py"),
        "def g(b: int) -> None: ...\n",
    );
    let mut loaded = excluding(tmp.path(), &["/src/old.py"]);
    loaded.anchor = None;

    let report = check_paths(&[tmp.path().join("src")], &loaded).unwrap();

    assert_eq!(leaves(&report), ["b"]);
}

#[test]
fn a_directory_pattern_matches_a_symlinked_directory_too() {
    // `is_dir()` follows the link, so the entry is matched with its trailing "/".
    let tmp = TempDir::new();
    let outside = tmp.path().join("outside");
    create_dir_all(&outside).unwrap();
    let root = tmp.path().join("root");
    create_dir_all(&root).unwrap();
    symlink(&outside, root.join("vendor.py")).unwrap();
    write(&root.join("kept.py"), "def g(b: int) -> None: ...\n");
    write(&root.join(".gitignore"), "*.py/\n");

    let report = check(slice::from_ref(&root));

    assert_eq!(
        checked(&report),
        [root.join("kept.py").display().to_string()]
    );
}

#[test]
fn unparseable_file_is_reported_as_an_error_without_stopping_the_run() {
    let tmp = TempDir::new();
    write(
        &tmp.path().join("broken.py"),
        "x = 1\ndef f(a: int -> None:\n",
    );
    write(
        &tmp.path().join("readable.py"),
        "def g(b: int) -> None: ...\n",
    );

    let report = check(slice::from_ref(&tmp.0));

    assert_eq!(leaves(&report), ["b"]);
    let filenames: Vec<&str> = report
        .errors
        .iter()
        .map(|error| error.filename.0.as_str())
        .collect();
    assert_eq!(
        filenames,
        [tmp.path().join("broken.py").display().to_string()]
    );
    assert_eq!(report.errors[0].line, 2);
    assert!(report.errors[0].message.starts_with("syntax error: "));
}

#[test]
fn an_ignored_file_is_still_checked_and_its_violations_counted() {
    let tmp = TempDir::new();
    write(
        &tmp.path().join("opted_out.py"),
        "# noprim: ignore-file\ndef f(a: int) -> str: ...\n",
    );

    let report = check(slice::from_ref(&tmp.0));

    assert!(report.violations.is_empty());
    assert_eq!(
        checked(&report),
        [tmp.path().join("opted_out.py").display().to_string()]
    );
    let reasons: Vec<SuppressionReason> = report
        .suppressed
        .iter()
        .map(|suppressed| suppressed.reason)
        .collect();
    assert_eq!(
        reasons,
        [
            SuppressionReason::FileComment,
            SuppressionReason::FileComment
        ]
    );
}

#[test]
fn an_ignored_file_can_name_the_codes_it_opts_out_of() {
    let tmp = TempDir::new();
    write(
        &tmp.path().join("opted_out.py"),
        "# noprim: ignore-file[NOPRIM002]\ndef f(a: int) -> str: ...\n",
    );

    let report = check(slice::from_ref(&tmp.0));

    let codes: Vec<&str> = report
        .violations
        .iter()
        .map(|violation| violation.code.0.as_str())
        .collect();
    assert_eq!(codes, ["NOPRIM001"]);
    let suppressed: Vec<&str> = report
        .suppressed
        .iter()
        .map(|suppressed| suppressed.violation.code.0.as_str())
        .collect();
    assert_eq!(suppressed, ["NOPRIM002"]);
}

#[test]
fn reports_the_files_it_walked() {
    let tmp = TempDir::new();
    write(&tmp.path().join("a.py"), "def f(a: int) -> None: ...\n");
    write(&tmp.path().join("b.py"), "def g() -> None: ...\n");

    let mut walked = checked(&check(slice::from_ref(&tmp.0)));
    walked.sort();

    assert_eq!(
        walked,
        [
            tmp.path().join("a.py").display().to_string(),
            tmp.path().join("b.py").display().to_string()
        ]
    );
}

#[test]
fn walks_a_directory_s_files_before_its_subdirectories() {
    let tmp = TempDir::new();
    for name in [
        "c.py",
        "a.py",
        "b/x.py",
        "b/a/y.py",
        "b/z.py",
        "B.py",
        "a-b.py",
        "a.py.d/q.py",
    ] {
        let path = tmp.path().join(name);
        create_dir_all(path.parent().unwrap()).unwrap();
        write(&path, "");
    }
    create_dir_all(tmp.path().join("dir.py")).unwrap();

    let names: Vec<String> = check(slice::from_ref(&tmp.0))
        .checked
        .iter()
        .map(|file| {
            file.0
                .strip_prefix(tmp.path())
                .unwrap()
                .display()
                .to_string()
        })
        .collect();

    assert_eq!(
        names,
        [
            "B.py",
            "a-b.py",
            "a.py",
            "c.py",
            "a.py.d/q.py",
            "b/x.py",
            "b/z.py",
            "b/a/y.py"
        ]
    );
}

#[test]
fn keeps_the_first_of_two_spellings_of_one_file_and_the_spelling_itself() {
    // Relative to the crate, which is where cargo runs tests. Named, not walked: the
    // repo's .gitignore ignores the target directory.
    let tmp = TempDir::under(Path::new("../../target"));
    let relative = tmp.path().to_path_buf();
    write(&relative.join("a.py"), "");
    write(&relative.join("b.py"), "");
    let spelled = PathBuf::from(format!("./{}//a.py", relative.display()));

    let report = check(&[spelled, relative.join("a.py"), relative.join("b.py")]);

    let shown = relative.display();
    assert!(shown.to_string().starts_with("../../target/"));
    assert_eq!(
        checked(&report),
        [format!("{shown}/a.py"), format!("{shown}/b.py")]
    );
}

#[test]
fn an_unreadable_file_fails_the_run_with_python_s_os_error() {
    let tmp = TempDir::new();
    let secret = tmp.path().join("secret.py");
    write(&secret, "");
    set_permissions(&secret, Permissions::from_mode(0o000)).unwrap();
    if read(&secret).is_ok() {
        return; // Running as root: nothing is unreadable.
    }

    let error = check_paths(slice::from_ref(&tmp.0), &LoadedSettings::empty()).unwrap_err();

    assert_eq!(
        error,
        format!("[Errno 13] Permission denied: '{}'", secret.display())
    );
}

#[test]
fn an_unlistable_directory_fails_the_run_on_its_gitignore_as_python_does() {
    let tmp = TempDir::new();
    let locked = tmp.path().join("locked");
    create_dir_all(&locked).unwrap();
    set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
    let listable = read_dir(&locked).is_ok();
    let result = check_paths(slice::from_ref(&tmp.0), &LoadedSettings::empty());
    set_permissions(&locked, Permissions::from_mode(0o755)).unwrap();
    if listable {
        return;
    }

    assert_eq!(
        result.unwrap_err(),
        // `Path.is_file()` on `locked/.gitignore` raises before `iterdir` is reached.
        format!(
            "[Errno 13] Permission denied: '{}'",
            locked.join(".gitignore").display()
        )
    );
}

#[test]
fn a_file_vanishing_before_it_is_read_fails_with_python_s_os_error() {
    // What `read_text` raises for a named file that is not there.
    let tmp = TempDir::new();
    let gone = tmp.path().join("gone.py");

    let error = check_paths(slice::from_ref(&gone), &LoadedSettings::empty()).unwrap_err();

    assert_eq!(
        error,
        format!("[Errno 2] No such file or directory: '{}'", gone.display())
    );
}
