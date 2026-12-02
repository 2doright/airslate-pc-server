"""Exit 0 when the first release version is newer than the second, 1 otherwise.

Release versions are `major.minor.patch` or `major.minor.patch-beta.N`; a stable release is
newer than every beta of the same `major.minor.patch`.
"""

import re
import sys

VERSION = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?")


def precedence(version: str) -> tuple[int, int, int, int, int]:
    match = VERSION.fullmatch(version)
    if match is None:
        raise SystemExit(f"unsupported release version: {version}")
    major, minor, patch, beta = match.groups()
    stable_rank = 1 if beta is None else 0
    return int(major), int(minor), int(patch), stable_rank, int(beta or 0)


sys.exit(0 if precedence(sys.argv[1]) > precedence(sys.argv[2]) else 1)
