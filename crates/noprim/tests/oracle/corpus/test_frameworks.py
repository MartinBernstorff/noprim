

# leading comment after blank lines
# noprim: ignore-file[NOPRIM005]

import pytest


def test_walks(tmp_path: Path, expected: list[str]) -> None: ...


@pytest.fixture(scope="session")
def repo(tmp_path: Path) -> Any: ...


def _helper(source: str) -> None: ...


@app.command()
def ship(force: bool = False, name: str = "", flag: Annotated[bool, typer.Option()] = False) -> None:
    def inner(raw: bool) -> None: ...


@app.callback()
def cli(verbose: bool | None = None) -> str: ...


@command
def bare(force: bool) -> None: ...


@app.command
def no_call(env: str) -> None: ...


def test_walks(other: int) -> None: ...
# noprim: ignore-file
