# A test harness rather than shipped code: its paths, argv and flags are the
# subprocess API's own primitives, and wrapping each would only obscure the diffing.
# noprim: ignore-file
"""Differential parity harness: the Python noprim CLI against a candidate binary.

Every scenario materialises a file tree into two fresh temp dirs, runs the
reference in one and the candidate in the other with identical argv, env and cwd,
and compares exit code, stdout, stderr and the resulting file tree byte for byte.
Normalised: the elapsed time in the summary line, the temp dir path, and the order
in which *files* appear in JSON arrays, in --statistics' leading error lines and in
the SyntaxWarnings on stderr -- the reference processes files in hash-random order
(see _canonical_order and _sorted_warnings).

    uv run python parity/run.py --candidate target/release/noprim
    uv run python parity/run.py --candidate ... -k baseline/ -k 'cli/help/*'
    uv run python parity/run.py --candidate ... --corpus [DIR]
    uv run python parity/run.py --show -k rules/select   # reference output only
    uv run python parity/run.py --list

Scenarios are `[[scenario]]` tables in scenarios/*.toml; shared trees are in
fixtures.toml, whose header documents the tree keys. A scenario has a `name`, an
optional `fixture`, tree keys, `env` / `unset_env` / `cwd`, and exactly one of:
  argv  = [...]                            one invocation
  cases = { case = [...] | {argv, ...} }   one scenario per case, named name/case
  [[scenario.steps]]                       invocations run in order in one tree;
                                           a step may add files and `remove` paths
`{root}` in argv or env is the absolute work dir. Both sides run with stdin from
/dev/null, pipes for stdout/stderr, and an env of PATH, HOME, TMPDIR and a UTF-8
locale plus the scenario's own. The candidate is invoked through a symlink named
`noprim` when its own name differs, since Click prints its argv[0] in usage text.
"""

import argparse
import base64
import difflib
import fnmatch
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
SCENARIOS = HERE / "scenarios"
FIXTURES = HERE / "fixtures.toml"
DEFAULT_REFERENCE = REPO / "parity" / "reference" / "noprim"
DEFAULT_CORPUS = REPO / ".venv" / "lib" / "python3.13" / "site-packages"

# pretty_duration in noprim_cli.render: whole milliseconds below a second, else
# seconds to two decimals. Anything else is left alone so it shows up in the diff.
ELAPSED = re.compile(r"(Checked \d+ files? in )(?:\d+ms|\d+\.\d{2}s)( - )")
ROOT_TOKEN = "<ROOT>"
ELAPSED_TOKEN = "<ELAPSED>"


class ScenarioError(Exception):
    pass


# --------------------------------------------------------------------------- model


@dataclass(frozen=True)
class Tree:
    files: dict[str, bytes] = field(default_factory=dict)
    symlinks: dict[str, str] = field(default_factory=dict)
    dirs: tuple[str, ...] = ()
    modes: dict[str, int] = field(default_factory=dict)

    def merged(self, other: "Tree") -> "Tree":
        return Tree(
            files={**self.files, **other.files},
            symlinks={**self.symlinks, **other.symlinks},
            dirs=self.dirs + other.dirs,
            modes={**self.modes, **other.modes},
        )

    def materialise(self, root: Path) -> None:
        for directory in self.dirs:
            (root / directory).mkdir(parents=True, exist_ok=True)
        for name, content in self.files.items():
            target = root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            if target.is_symlink() or target.is_file():
                target.unlink()
            target.write_bytes(content)
        for name, pointee in self.symlinks.items():
            link = root / name
            link.parent.mkdir(parents=True, exist_ok=True)
            if link.is_symlink() or link.exists():
                link.unlink()
            link.symlink_to(pointee)
        for name, mode in self.modes.items():
            (root / name).chmod(mode)


@dataclass(frozen=True)
class Step:
    argv: tuple[str, ...]
    cwd: str = ""
    env: dict[str, str] = field(default_factory=dict)
    unset_env: tuple[str, ...] = ()
    before: Tree = field(default_factory=Tree)
    remove: tuple[str, ...] = ()


@dataclass(frozen=True)
class Scenario:
    name: str
    source: str
    tree: Tree
    steps: tuple[Step, ...]
    description: str = ""


@dataclass(frozen=True)
class Invocation:
    exit_code: int
    stdout: str
    stderr: str
    tree: str


@dataclass
class StepResult:
    label: str
    reference: Invocation
    candidate: Invocation

    def diff(self, limit: int) -> list[str]:
        out: list[str] = []
        ref, cand = self.reference, self.candidate
        if ref.exit_code != cand.exit_code:
            out.append(
                f"  exit code: reference {ref.exit_code}, candidate {cand.exit_code}"
            )
        for channel in ("stdout", "stderr", "tree"):
            expected, actual = getattr(ref, channel), getattr(cand, channel)
            if expected != actual:
                out.extend(_unified(channel, expected, actual, limit))
        return out


@dataclass
class Outcome:
    scenario: Scenario
    steps: list[StepResult]
    error: str | None = None

    def failures(self, limit: int) -> list[str]:
        if self.error is not None:
            return [f"  harness error: {self.error}"]
        lines: list[str] = []
        for result in self.steps:
            diff = result.diff(limit)
            if diff:
                lines.append(f"  -- {result.label}")
                lines.extend(diff)
        return lines


def _unified(channel: str, expected: str, actual: str, limit: int) -> list[str]:
    diff = list(
        difflib.unified_diff(
            expected.splitlines(),
            actual.splitlines(),
            fromfile=f"reference/{channel}",
            tofile=f"candidate/{channel}",
            lineterm="",
        )
    )
    if not diff:
        # Same lines, different line endings or trailing newline.
        diff = [
            f"--- reference/{channel}",
            f"+++ candidate/{channel}",
            f"-{expected!r}",
            f"+{actual!r}",
        ]
    if len(diff) > limit:
        diff = [*diff[:limit], f"... {len(diff) - limit} more diff lines"]
    return [f"    {line}" for line in diff]


# --------------------------------------------------------------------------- loading


def _encoded_files(table: dict[str, object], where: str) -> dict[str, bytes]:
    for key in ("files", "raw", "base64"):
        for name, content in table.get(key, {}).items():
            if not isinstance(content, str):
                raise ScenarioError(f"{where}: {key}.{name} must be a string")
    files: dict[str, bytes] = {}
    for name, content in table.get("files", {}).items():
        files[name] = str(content).encode("utf-8")
    # One byte per code point, so "ÿ" is the byte 0xff: invalid UTF-8 stays
    # spellable in TOML.
    for name, content in table.get("raw", {}).items():
        files[name] = str(content).encode("latin-1")
    for name, content in table.get("base64", {}).items():
        files[name] = base64.b64decode(str(content))
    for name in table.get("crlf", []):
        if name not in files:
            raise ScenarioError(f"{where}: crlf names {name}, which is not a file")
        files[name] = files[name].replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
    return files


def _tree(table: dict[str, object], where: str) -> Tree:
    git = table.get("git", False)
    git_dirs: list[str]
    if git is True:
        git_dirs = [""]
    elif git is False:
        git_dirs = []
    else:
        git_dirs = list(git)
    dirs = tuple([*table.get("dirs", []), *(str(Path(d) / ".git") for d in git_dirs)])
    modes = {name: int(str(mode), 8) for name, mode in table.get("modes", {}).items()}
    return Tree(
        files=_encoded_files(table, where),
        symlinks=dict(table.get("symlinks", {})),
        dirs=dirs,
        modes=modes,
    )


def _fixture_tree(
    names: object, fixtures: dict[str, dict[str, object]], where: str
) -> Tree:
    listed = [names] if isinstance(names, str) else list(names or [])
    tree = Tree()
    for name in listed:
        if name not in fixtures:
            raise ScenarioError(f"{where}: unknown fixture {name}")
        tree = tree.merged(_tree(fixtures[name], f"fixture {name}"))
    return tree


TREE_KEYS = {"files", "raw", "base64", "crlf", "symlinks", "dirs", "git", "modes"}
STEP_KEYS = {"argv", "cwd", "env", "unset_env", "remove", *TREE_KEYS}
SCENARIO_KEYS = {
    "name",
    "description",
    "fixture",
    "steps",
    "cases",
    *STEP_KEYS - {"remove"},
}


def _known_keys(table: dict[str, object], allowed: set[str], where: str) -> None:
    unknown = sorted(set(table) - allowed)
    if unknown:
        raise ScenarioError(f"{where}: unknown keys {', '.join(unknown)}")


def _argv(value: object, where: str) -> tuple[str, ...]:
    if not isinstance(value, list) or not all(isinstance(a, str) for a in value):
        raise ScenarioError(f"{where}: argv must be a list of strings")
    return tuple(value)


def _step(table: dict[str, object], defaults: dict[str, object], where: str) -> Step:
    _known_keys(table, STEP_KEYS, where)
    env = {**defaults.get("env", {}), **table.get("env", {})}
    return Step(
        argv=_argv(table["argv"], where),
        cwd=str(table.get("cwd", defaults.get("cwd", ""))),
        env={k: str(v) for k, v in env.items()},
        unset_env=tuple([*defaults.get("unset_env", []), *table.get("unset_env", [])]),
        before=_tree(table, where),
        remove=tuple(table.get("remove", [])),
    )


def _scenarios_in(
    path: Path, fixtures: dict[str, dict[str, object]]
) -> Iterator[Scenario]:
    document = tomllib.loads(path.read_text())
    source = path.relative_to(HERE).as_posix()
    for entry in document.get("scenario", []):
        name = entry.get("name")
        if not name:
            raise ScenarioError(f"{source}: a scenario without a name")
        where = f"{source}: {name}"
        _known_keys(entry, SCENARIO_KEYS, where)
        tree = _fixture_tree(entry.get("fixture"), fixtures, where).merged(
            _tree(entry, where)
        )
        defaults = {
            "env": entry.get("env", {}),
            "unset_env": entry.get("unset_env", []),
            "cwd": entry.get("cwd", ""),
        }
        description = str(entry.get("description", ""))
        shapes = [k for k in ("argv", "steps", "cases") if k in entry]
        if len(shapes) != 1:
            raise ScenarioError(f"{where}: needs exactly one of argv, steps, cases")
        if "cases" in entry:
            # A case is an argv, or a step table (argv, env, cwd, files, ...).
            for case, spec in entry["cases"].items():
                step_table = spec if isinstance(spec, dict) else {"argv": spec}
                yield Scenario(
                    name=f"{name}/{case}",
                    source=source,
                    tree=tree,
                    steps=(_step(step_table, defaults, f"{where}/{case}"),),
                    description=description,
                )
            continue
        if "argv" in entry:
            steps = (_step({"argv": entry["argv"]}, defaults, where),)
        else:
            steps = tuple(
                _step(step, defaults, f"{where} step {index}")
                for index, step in enumerate(entry["steps"], start=1)
            )
        yield Scenario(
            name=name,
            source=source,
            tree=tree,
            steps=steps,
            description=description,
        )


def load_scenarios() -> list[Scenario]:
    fixtures = tomllib.loads(FIXTURES.read_text()).get("fixture", {})
    scenarios = [
        scenario
        for path in sorted(SCENARIOS.glob("*.toml"))
        for scenario in _scenarios_in(path, fixtures)
    ]
    seen: set[str] = set()
    for scenario in scenarios:
        if scenario.name in seen:
            raise ScenarioError(f"duplicate scenario name {scenario.name}")
        seen.add(scenario.name)
    return scenarios


def selected(scenarios: list[Scenario], filters: list[str]) -> list[Scenario]:
    if not filters:
        return scenarios

    def keep(scenario: Scenario) -> bool:
        return any(
            fnmatch.fnmatchcase(scenario.name, f)
            if any(c in f for c in "*?[")
            else f in scenario.name
            for f in filters
        )

    return [s for s in scenarios if keep(s)]


# --------------------------------------------------------------------------- running


@dataclass(frozen=True)
class Program:
    command: tuple[str, ...]
    timeout: float

    @classmethod
    def of(cls, spelled: str, bin_dir: Path, timeout: float) -> "Program":
        words = shlex.split(spelled)
        if not words:
            raise ScenarioError("empty command")
        executable = Path(words[0]).expanduser()
        if executable.is_file():
            executable = executable.resolve()
            # Click names itself after argv[0], so both sides must be invoked as
            # `noprim` for help and usage text to be comparable.
            if executable.name != "noprim":
                bin_dir.mkdir(parents=True, exist_ok=True)
                link = bin_dir / "noprim"
                link.symlink_to(executable)
                executable = link
            words[0] = str(executable)
        return cls(command=tuple(words), timeout=timeout)


def _environment(step: Step, root: Path) -> dict[str, str]:
    inherited = {
        key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR") if key in os.environ
    }
    base = {**inherited, "LANG": "en_US.UTF-8", "LC_ALL": "en_US.UTF-8"}
    env = {**base, **{k: v.replace("{root}", str(root)) for k, v in step.env.items()}}
    for key in step.unset_env:
        env.pop(key, None)
    return env


def _root_spellings(root: Path) -> list[str]:
    spellings = {str(root), os.path.realpath(root)}
    if str(root).startswith("/private/"):
        spellings.add(str(root).removeprefix("/private"))
    return sorted(spellings, key=len, reverse=True)


def _normalised(text: str, root: Path) -> str:
    for spelling in _root_spellings(root):
        text = text.replace(spelling, ROOT_TOKEN)
    return ELAPSED.sub(rf"\g<1>{ELAPSED_TOKEN}\g<2>", text)


# The reference deduplicates the files it is about to check through a set
# (iterpy's Arr.unique), so the order files are *processed* in is hash-random from
# run to run. Text diagnostics are sorted afterwards and statistics groups have a
# total order, but two outputs keep processing order: the JSON `violations` and
# `errors` arrays, and the per-file error lines --statistics prints first. Those
# are stably re-sorted by path, which leaves the order within a file -- the walk
# order, which is deterministic -- and every byte of every entry untouched. Output
# that is not shaped like the reference's is left alone, so it still diffs.
ERROR_LINE = re.compile(r"^(?P<path>.*):\d+:\d+: (?:syntax|decode) error: ")
JSON_PATH = re.compile(r'^      "path": (?P<path>".*"),?$')


def _sorted_error_lines(lines: list[str]) -> list[str]:
    run = 0
    while run < len(lines) and ERROR_LINE.match(lines[run]):
        run += 1
    head = sorted(lines[:run], key=lambda line: ERROR_LINE.match(line)["path"])
    return [*head, *lines[run:]]


def _sorted_json_arrays(lines: list[str]) -> list[str]:
    out: list[str] = []
    index = 0
    while index < len(lines):
        line = lines[index]
        out.append(line)
        index += 1
        if line not in ('  "violations": [', '  "errors": ['):
            continue
        chunks: list[list[str]] = []
        while index < len(lines) and lines[index] == "    {":
            end = index
            while end < len(lines) and lines[end] not in ("    }", "    },"):
                end += 1
            if end == len(lines):
                return lines
            chunks.append([*lines[index:end], "    }"])
            index = end + 1
        paths = [
            next((m["path"] for line in c if (m := JSON_PATH.match(line))), None)
            for c in chunks
        ]
        if None in paths:
            return lines
        ordered = [
            c
            for _, c in sorted(
                zip(paths, chunks, strict=True), key=lambda pair: pair[0]
            )
        ]
        for number, chunk in enumerate(ordered):
            out.extend(chunk[:-1])
            out.append("    }," if number < len(ordered) - 1 else "    }")
    return out


def _canonical_order(text: str) -> str:
    lines = text.split("\n")
    return "\n".join(_sorted_json_arrays(_sorted_error_lines(lines)))


# SyntaxWarnings print as ast.parse raises them, so on stderr they follow the same
# hash-random file order: each is a header line plus an optional indented source
# line. Runs of them are regrouped by file, in path order, each file's own warnings
# keeping their order.
WARNING_LINE = re.compile(r"^(?P<path>.*):\d+: [A-Za-z]*Warning: ")


def _sorted_warnings(text: str) -> str:
    lines = text.split("\n")
    out: list[str] = []
    index = 0
    while index < len(lines):
        if not WARNING_LINE.match(lines[index]):
            out.append(lines[index])
            index += 1
            continue
        blocks: list[tuple[str, list[str]]] = []
        while index < len(lines) and (found := WARNING_LINE.match(lines[index])):
            end = index + 1
            if end < len(lines) and lines[end].startswith("  "):
                end += 1
            blocks.append((found["path"], lines[index:end]))
            index = end
        for _, block in sorted(blocks, key=lambda pair: pair[0]):
            out.extend(block)
    return "\n".join(out)


def _decoded(raw: bytes) -> str:
    return raw.decode("utf-8", errors="backslashreplace")


def _snapshot(root: Path) -> str:
    lines: list[str] = []
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        dirnames.sort()
        base = Path(dirpath)
        relative_dir = base.relative_to(root).as_posix()
        if relative_dir != ".":
            lines.append(f"{relative_dir}/")
        for name in sorted(
            [*filenames, *(d for d in dirnames if (base / d).is_symlink())]
        ):
            entry = base / name
            relative = entry.relative_to(root).as_posix()
            if entry.is_symlink():
                lines.append(f"{relative} -> {entry.readlink()}")
                continue
            try:
                content = entry.read_bytes()
            except OSError as error:
                lines.append(f"{relative} (unreadable: {error.strerror})")
                continue
            lines.append(f"{relative} ({len(content)} bytes)")
            lines.extend(f"  | {line}" for line in _decoded(content).splitlines())
        dirnames[:] = [d for d in dirnames if not (base / d).is_symlink()]
    return _normalised("\n".join(lines) + "\n", root)


def _restore_permissions(root: Path) -> None:
    for dirpath, dirnames, filenames in os.walk(root):
        for name in [*dirnames, *filenames]:
            entry = Path(dirpath) / name
            if not entry.is_symlink():
                entry.chmod(0o755 if entry.is_dir() else 0o644)


def _remove(root: Path, names: tuple[str, ...]) -> None:
    for name in names:
        target = root / name
        if target.is_symlink() or target.is_file():
            target.unlink()
        elif target.is_dir():
            shutil.rmtree(target)


def _invoke(program: Program, step: Step, root: Path) -> Invocation:
    argv = [a.replace("{root}", str(root)) for a in step.argv]
    try:
        completed = subprocess.run(
            [*program.command, *argv],
            cwd=root / step.cwd,
            env=_environment(step, root),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=program.timeout,
            check=False,
        )
        exit_code, stdout, stderr = (
            completed.returncode,
            completed.stdout,
            completed.stderr,
        )
    except subprocess.TimeoutExpired as expired:
        exit_code = -999
        stdout = expired.stdout or b""
        stderr = (expired.stderr or b"") + b"\n<harness: timed out>"
    except OSError as error:
        exit_code, stdout, stderr = -998, b"", f"<harness: {error}>".encode()
    # Modes a scenario set (an unreadable file) would hide content from the
    # snapshot; restore them only for the snapshot's sake after the run.
    _restore_permissions(root)
    return Invocation(
        exit_code=exit_code,
        stdout=_canonical_order(_normalised(_decoded(stdout), root)),
        stderr=_sorted_warnings(_normalised(_decoded(stderr), root)),
        tree=_snapshot(root),
    )


def _roots(workspace: Path, name: str) -> dict[str, Path]:
    # The side sits right below the workspace and both spellings are as long, so
    # the two work dirs differ in one early path component only, followed by a
    # long common tail. pydantic elides the middle of a long repr
    # (`PosixPath('/private/var/f...rity-work-tree/missing')`), which the root
    # substitution cannot reach; this keeps the elided text identical.
    return {
        "reference": workspace / "ref" / name / "parity-work-tree",
        "candidate": workspace / "cnd" / name / "parity-work-tree",
    }


@dataclass(frozen=True)
class Harness:
    reference: Program
    candidate: Program
    workspace: Path
    keep: bool

    def run(self, scenario: Scenario, index: int) -> Outcome:
        roots = _roots(self.workspace, f"{index:04d}")
        try:
            for root in roots.values():
                root.mkdir(parents=True)
                scenario.tree.materialise(root)
            results = []
            for number, step in enumerate(scenario.steps, start=1):
                invocations = {}
                for side, program in (
                    ("reference", self.reference),
                    ("candidate", self.candidate),
                ):
                    root = roots[side]
                    _remove(root, step.remove)
                    step.before.materialise(root)
                    invocations[side] = _invoke(program, step, root)
                label = f"step {number}: noprim {shlex.join(step.argv)}"
                if step.cwd:
                    label += f"  (cwd {step.cwd})"
                results.append(
                    StepResult(
                        label, invocations["reference"], invocations["candidate"]
                    )
                )
            return Outcome(scenario, results)
        except Exception as error:  # reported as a harness failure, not a crash
            return Outcome(scenario, [], error=f"{type(error).__name__}: {error}")
        finally:
            if not self.keep:
                for root in roots.values():
                    if root.exists():
                        _restore_permissions(root)
                    shutil.rmtree(root.parent, ignore_errors=True)


# --------------------------------------------------------------------------- corpus


def _corpus_copy_filter(directory: str, names: list[str]) -> set[str]:
    keep = {".gitignore", "noprim.toml", "pyproject.toml", ".git"}
    return {
        name
        for name in names
        if name == "__pycache__"
        or (
            not Path(directory, name).is_dir()
            and not name.endswith(".py")
            and name not in keep
        )
    }


def corpus_scenario(corpus: Path) -> Scenario:
    target = "corpus"
    steps = [
        ("check", target),
        ("check", "--output-format", "json", target),
        ("check", "--statistics", target),
        ("check", "--statistics", "--output-format", "json", target),
        ("check", "--statistics", "--group-by", "rule,type,name,path", target),
        (
            "check",
            "--statistics",
            "--group-by",
            "path,name",
            "--output-format",
            "json",
            target,
        ),
        ("check", "--extend-select", "NOPRIM007", "-q", target),
        ("check", "--baseline", ".noprim", target),
        ("check", "--baseline", ".noprim", target),
        ("check", "--baseline", "baseline.json", "--baseline-layout", "single", target),
        ("check", "--baseline", "baseline.json", "--baseline-layout", "single", target),
    ]
    return Scenario(
        name=f"corpus:{corpus}",
        source="--corpus",
        tree=Tree(),
        steps=tuple(Step(argv=argv) for argv in steps),
    )


def run_corpus(harness: Harness, corpus: Path) -> Outcome:
    scenario = corpus_scenario(corpus)
    roots = _roots(harness.workspace, "corpus")
    for root in roots.values():
        root.mkdir(parents=True)
        shutil.copytree(
            corpus, root / "corpus", symlinks=True, ignore=_corpus_copy_filter
        )
    results = []
    for number, step in enumerate(scenario.steps, start=1):
        # The two sides share nothing, so a corpus-sized step runs both at once.
        with ThreadPoolExecutor(max_workers=2) as pool:
            pending = pool.submit(_invoke, harness.reference, step, roots["reference"])
            candidate = _invoke(harness.candidate, step, roots["candidate"])
            reference = pending.result()
        results.append(
            StepResult(
                f"step {number}: noprim {shlex.join(step.argv)}", reference, candidate
            )
        )
        summary = (reference.stderr.strip().splitlines() or [""])[-1]
        print(
            f"  corpus step {number}/{len(scenario.steps)}"
            f" {'ok' if not results[-1].diff(1) else 'FAIL'}: {shlex.join(step.argv)}"
            f"  [reference exit {reference.exit_code}: {summary}]",
            flush=True,
        )
    if not harness.keep:
        for root in roots.values():
            shutil.rmtree(root.parent, ignore_errors=True)
    return Outcome(scenario, results)


# --------------------------------------------------------------------------- cli


def _workspace() -> Path:
    # A real path, so the spelling the CLI prints is the one we normalise.
    workspace = Path(tempfile.mkdtemp(prefix="noprim-parity-")).resolve()
    # Config discovery and .gitignore handling stop at the first .git above the
    # working directory; one above the temp dir would leak into every scenario.
    for ancestor in workspace.parents:
        if (ancestor / ".git").exists():
            raise ScenarioError(
                f"{ancestor} holds a .git, which would change discovery; set TMPDIR"
            )
    return workspace


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--candidate", help="the binary under test")
    parser.add_argument(
        "--reference",
        default=str(DEFAULT_REFERENCE),
        help="the reference command (shell-split); default: the Python CLI from source",
    )
    parser.add_argument(
        "-k",
        dest="filters",
        action="append",
        default=[],
        help="only scenarios whose name contains this (or matches it as a glob)."
        " Repeatable.",
    )
    parser.add_argument(
        "--corpus",
        nargs="?",
        const=str(DEFAULT_CORPUS),
        help="diff over a real directory instead of the scenarios"
        f" (default: {DEFAULT_CORPUS.relative_to(REPO)})",
    )
    parser.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument(
        "--max-diff-lines", type=int, default=120, help="per channel per step"
    )
    parser.add_argument("--keep", action="store_true", help="keep the temp dirs")
    parser.add_argument("--list", action="store_true", help="list scenarios and exit")
    parser.add_argument(
        "--show",
        action="store_true",
        help="print the reference's normalised output for the selected scenarios",
    )
    parser.add_argument(
        "--expect-fail",
        dest="expected_failures",
        action="append",
        default=[],
        help="a scenario known to differ (e.g. where the reference crashes); the run"
        " fails if it differs from this list in either direction. Repeatable.",
    )
    parser.add_argument("-v", "--verbose", action="store_true")
    return parser


def _show(outcome: Outcome) -> None:
    print(f"=== {outcome.scenario.name}")
    if outcome.error is not None:
        print(f"  harness error: {outcome.error}")
    for result in outcome.steps:
        ref = result.reference
        print(f"--- {result.label}  [exit {ref.exit_code}]")
        if ref.stdout:
            print("[stdout]")
            print(ref.stdout, end="" if ref.stdout.endswith("\n") else "\n")
        if ref.stderr:
            print("[stderr]")
            print(ref.stderr, end="" if ref.stderr.endswith("\n") else "\n")


def main() -> int:
    args = _parser().parse_args()
    try:
        scenarios = selected(load_scenarios(), args.filters)
    except (ScenarioError, tomllib.TOMLDecodeError, KeyError) as error:
        print(f"error loading scenarios: {error}", file=sys.stderr)
        return 2

    if args.list:
        for scenario in scenarios:
            print(scenario.name)
        print(f"{len(scenarios)} scenarios", file=sys.stderr)
        return 0

    if args.candidate is None and not args.show:
        print("error: --candidate is required", file=sys.stderr)
        return 2
    if not Path(shlex.split(args.reference)[0]).exists():
        print(
            f"error: reference {args.reference} does not exist; run `uv sync`",
            file=sys.stderr,
        )
        return 2

    workspace = _workspace()
    try:
        reference = Program.of(
            args.reference, workspace / "bin-reference", args.timeout
        )
        candidate = Program.of(
            args.candidate or args.reference, workspace / "bin-candidate", args.timeout
        )
        harness = Harness(reference, candidate, workspace, args.keep)

        if args.corpus is not None:
            corpus = Path(args.corpus).resolve()
            print(f"corpus: {corpus}")
            outcomes = [run_corpus(harness, corpus)]
        else:
            with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
                outcomes = list(pool.map(harness.run, scenarios, range(len(scenarios))))

        if args.show:
            for outcome in outcomes:
                _show(outcome)
            return 0

        failed = []
        for outcome in outcomes:
            lines = outcome.failures(args.max_diff_lines)
            if lines:
                failed.append(outcome.scenario.name)
                print(f"FAIL {outcome.scenario.name}  ({outcome.scenario.source})")
                print("\n".join(lines))
            elif args.verbose:
                print(f"ok   {outcome.scenario.name}")
        passed = len(outcomes) - len(failed)
        print()
        print(f"{passed} passed, {len(failed)} failed, {len(outcomes)} total")
        if failed:
            print("failed:")
            for name in failed:
                print(f"  {name}")
        if args.keep:
            print(f"temp dirs kept under {workspace}")
        expected = set(args.expected_failures)
        unexpected = sorted(set(failed) - expected)
        # Only the scenarios this run selected can have been expected to fail in it.
        ran = {outcome.scenario.name for outcome in outcomes}
        fixed = sorted((expected & ran) - set(failed))
        if fixed:
            print("expected to fail, but passed (drop the --expect-fail):")
            for name in fixed:
                print(f"  {name}")
        if expected & set(failed):
            print(f"{len(expected & set(failed))} expected failure(s)")
        return 1 if unexpected or fixed else 0
    finally:
        if not args.keep:
            shutil.rmtree(workspace, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
