# noprim: ignore-file[NOPRIM003]

x = 1 + \
    2  # noprim: ignore
class A:
    y: int  # noprim: ignore[NOPRIM003]
    z: str = """
# not a comment
"""
    def m(self, q: int) -> None: ...  # noprim: ignore
