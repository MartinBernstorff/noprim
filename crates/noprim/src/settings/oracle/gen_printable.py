"""Regenerate ../printable.rs: `python gen_printable.py > ../printable.rs`.

The output is already rustfmt-formatted and clean under the workspace lint policy.
"""

import sys

ranges = []
start = None
for cp in range(0x110000):
    np = not chr(cp).isprintable()
    if np and start is None:
        start = cp
    elif not np and start is not None:
        ranges.append((start, cp - 1))
        start = None
if start is not None:
    ranges.append((start, 0x10FFFF))


def literal(value: int) -> str:
    """Hex literal, grouped in fours once it is long enough for `unreadable_literal`."""
    digits = f"{value:X}"
    if len(digits) <= 5:
        return f"0x{digits}"
    digits = digits.rjust(-(-len(digits) // 4) * 4, "0")
    return "0x" + "_".join(digits[i : i + 4] for i in range(0, len(digits), 4))


out = [
    "pub const NON_PRINTABLE: &[(u32, u32)] = &[",
]
out.extend(f"    ({literal(a)}, {literal(b)})," for a, b in ranges)
out.append("];")
print("\n".join(out))
