#!/usr/bin/env python
# noprim: ignore-file[NOPRIM006]
"""Walk order, exemptions and qualnames."""
from typing import Any, overload, override


def plain(a: int, /, b: str, *args: bytes, c: float, **kwargs: dict[str, Any]) -> list[int]: ...


async def coro(self, cls: int, x: "str | None") -> "bool": ...


def predicate() -> bool: ...


def quoted_predicate() -> 'bool': ...


def maybe() -> bool | None: ...


class Order:
    def method(self, y: int) -> str: ...

    id: str
    meta: Any
    self.weird: int
    lookup[0]: int

    class Meta:
        fields: list[str] = []

    class Inner:
        class Meta:
            deep: int

    def __init__(self, x: int) -> None:
        def helper(z: str) -> None: ...

    @override
    def save(self, force: bool) -> str: ...

    if True:
        hidden: int


class Id(RootModel[str]):
    root: str


class Frozen(base.FrozenRootModel):
    root: str


@overload
def f(x: int) -> str: ...
@overload
def f(x: Name) -> Name: ...
def f(x: object) -> object: ...


def build() -> None:
    class Meta:
        fields: list[str] = []

    class Local:
        value: int


if TYPE_CHECKING:
    def unseen(x: int) -> int: ...


def literal(x: Literal["a", "b"], y: (int), z: (int, str), w: datetime.datetime) -> "list[ str ]": ...


def spaced(x: ' str', y: '\nstr', z: Annotated[str, Field(gt=0)] = "") -> None: ...


def unicode(é: str, ü: Ünïcode | int) -> None: ...  # noprim: ignore[NOPRIM004]


def multi(
    a: int,  # noprim: ignore
    b: str,  # noprim: ignore[NOPRIM001]  # trailing prose
    c: Any,  # type: ignore  # noprim: ignore[NOPRIM004, NOPRIM001]
) -> int: ...


x = f"""{
    value  # noprim: ignore
}"""
s = "# noprim: ignore"


def after_strings(q: str) -> None: ...  # noprim:ignore[ NOPRIM001 ,]
