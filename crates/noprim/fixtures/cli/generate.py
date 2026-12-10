"""Record the Python CLI's output for help and usage-error cases as golden fixtures.

Run from the repo root: `uv run python crates/noprim/fixtures/cli/generate.py`.
Every case stops before settings are loaded, so it needs no project on disk; stdin,
stdout and stderr are pipes, so nothing is a terminal.
"""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).parent
NOPRIM = Path(sys.executable).parent / "noprim"

HELP = [["--help"], ["check", "--help"], []]
WIDTHS = [{}, {"COLUMNS": "40"}, {"COLUMNS": "60"}, {"COLUMNS": "100"}, {"COLUMNS": "120"},
          {"COLUMNS": "200"}, {"COLUMNS": "30"}, {"COLUMNS": "20"}, {"COLUMNS": "10"},
          {"TERMINAL_WIDTH": "90"}, {"TERMINAL_WIDTH": "50", "COLUMNS": "120"},
          {"COLUMNS": "abc"}, {"COLUMNS": "60", "LINES": "10"}]
COLOR = [{"FORCE_COLOR": "1"}, {"FORCE_COLOR": "1", "NO_COLOR": "1"},
         {"FORCE_COLOR": "1", "TERM": "dumb"}, {"FORCE_COLOR": "1", "COLUMNS": "50"},
         {"GITHUB_ACTIONS": "true"}, {"FORCE_COLOR": "1", "COLORTERM": "truecolor"},
         {"FORCE_COLOR": "1", "TERM": "xterm-256color"}, {"TTY_COMPATIBLE": "1"},
         {"FORCE_COLOR": "1", "_TYPER_FORCE_DISABLE_TERMINAL": "1"}, {"FORCE_COLOR": ""}]

ERRORS = [
    ["check", "--bogus"], ["check", "--alow", "x"], ["check", "--pre", "core"], ["check", "--preset"],
    ["check", "--preset", "foo"], ["check", "--preset", "it's"], ["check", "--preset", 'a"b'],
    ["check", "--preset", "\t"], ["check", "--preset", "é"], ["check", "--preset="],
    ["check", "--output-format", "xml"], ["check", "--output-format", "JSON"],
    ["check", "--baseline-layout", "x"], ["check", "--preset=all", "--baseline-layout=x"],
    ["check", "--output-format", "xml", "--preset", "foo"], ["check", "--preset", "foo", "--output-format", "xml"],
    ["check", "--preset", "--help"], ["check", "--select"], ["check", "--group-by"],
    ["check", "--quiet=1"], ["check", "--exempt-typer-args=1"], ["check", "--help=1"],
    ["check", "-x"], ["check", "-qx"], ["check", "-q=1"], ["check", "-h"], ["check", "--"],
    ["check", "--bogus", "--help"], ["check", "--preset", "foo", "--help"], ["check", "--help", "extra"],
    ["check", "--write-baseline"], ["check", "--baseline-layout", "single"], ["check", "--group-by", "rule"],
    ["check", "--write-baseline", "--baseline-layout", "single"], ["check", "--no-exempt-typer-args=0"],
    ["check", "--exempt-typer", "x"], ["check", "--ignore-name", "x"], ["check", "--statistic"],
    ["check", "--output", "json"], ["check", "---x"], ["check", "--éclair"],
    ["check", "--group-by", "rule", "--write-baseline"],
    ["bogus"], ["chek"], ["Check"], ["--bogus"], ["-x"], ["--help", "check"], ["--", "--help"],
    ["--", "-"], ["--", "--chek"], ["--", "chek"], ["--"], ["-"], ["--install"], ["--show"],
    ["--help=1"], ["--install-completion=1"],
    ["check", "--preset", "foo " * 30],
    ["check", "--" + "x" * 100],
    ["check", "--preset", "a[bold]b[/bold] [blue]c"],
]

ODD = [
    ["check", "--preset", "日本語テキスト" * 8],
    ["check", "--preset", "a\tb\tc"],
    ["check", "--preset", "a\rb\x07c"],
    ["check", "--preset", "\x1b[31mred\x1b[0m"],
    ["check", "--preset", "x" * 200],
    ["check", "--preset", "word " * 40],
    ["check", "--preset", "--a-b -c <x|y> Usage: [z]"],
    ["check", "--preset", "\u200b\u00a0é\U0001f600"],
    ["check", "--préset", "x"],
    ["check", "--preset", ""],
    ["--", "--chek", "check"],
    ["--", "-x", "check"],
    ["--", "--help", "check"],
    ["--", "--show"],
]
LONG_PROG = "noprim-with-a-rather-long-program-name-for-wrapping"

CASES = (
    [{"args": a, "env": e} for a in HELP for e in WIDTHS + COLOR]
    + [{"args": a, "env": {}} for a in ERRORS]
    + [{"args": a, "env": {}} for a in ODD]
    + [{"args": a, "env": e} for a in ODD[:8] for e in [{"COLUMNS": "30"}, {"FORCE_COLOR": "1"}]]
    + [{"args": a, "env": e, "prog": LONG_PROG} for a in [["--help"], ["check", "--help"], ["check", "--bogus"], []]
       for e in [{}, {"COLUMNS": "40"}, {"COLUMNS": "60"}, {"COLUMNS": "100"}, {"FORCE_COLOR": "1"}]]
    + [{"args": a, "env": e} for a in [["--help"], ["check", "--help"], ["check", "--bogus"]]
       for e in [{"COLUMNS": "5"}, {"COLUMNS": "1"}, {"COLUMNS": "0"}, {"COLUMNS": "15"},
                 {"TERMINAL_WIDTH": "3"}, {"COLUMNS": "+70"}, {"COLUMNS": " 70"}]]
    + [{"args": a, "env": {"TYPER_USE_RICH": v, **e}}
       for a in HELP + ERRORS[:10] + [["check", "--write-baseline"], ["chek"], ["--", "--chek"]]
       for v in ["0", "off"] for e in [{}, {"COLUMNS": "40"}, {"COLUMNS": "120"}, {"COLUMNS": "20"}]]
    + [{"args": ["--help"], "env": {"TYPER_USE_RICH": "maybe"}}]
    + [{"args": a, "env": e} for a in ERRORS[:6] + [["check", "--write-baseline"], ["chek"]]
       for e in WIDTHS[1:9] + COLOR]
)


def run(case: dict, cwd: str) -> dict:
    env = {"PATH": os.environ["PATH"], "HOME": cwd, **case["env"]}
    program = NOPRIM
    if "prog" in case:
        program = Path(cwd) / case["prog"]
        if not program.exists():
            program.symlink_to(NOPRIM)
    done = subprocess.run(
        [str(program), *case["args"]],
        env=env, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, check=False,
    )
    return {
        **case,
        "stdout": done.stdout.decode(),
        "stderr": done.stderr.decode(),
        "code": done.returncode,
    }


def main() -> None:
    with tempfile.TemporaryDirectory() as cwd:
        results = [run(case, cwd) for case in CASES]
    (HERE / "cases.json").write_text(json.dumps(results, indent=1, ensure_ascii=False) + "\n")
    print(f"recorded {len(results)} cases")


main()
