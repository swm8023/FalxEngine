"""Pinned originals live with the project. All staging stays in verification."""
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import shutil
import stat
from tempfile import NamedTemporaryFile

from common import PROJECT, ROOT, WORK

SOURCES = PROJECT / ".falx/after-rain/sources"
STAGING = WORK.parent / "sources"


class ChecksumMismatch(ValueError):
    """The transfer finished, but the bytes do not match the pinned input."""


def checked(path, *, directory=False):
    """Refuse redirects, including dangling links and Windows junctions."""
    current = ROOT
    for name in path.relative_to(ROOT).parts:
        current /= name
        if name == ".." or ":" in name or name.rstrip(" .") != name:
            raise ValueError(f"Unsafe source path: {path}")
        try:
            info = current.lstat()
        except FileNotFoundError:
            continue
        folder = directory or current != path
        if (getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
                or (folder and not stat.S_ISDIR(info.st_mode))
                or (not folder and (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1))):
            raise ValueError(f"Unsafe source path: {current}")
    return path


def sha256(path):
    with checked(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


@contextmanager
def staging_file():
    checked(STAGING, directory=True).mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=STAGING, suffix=".part", delete=False) as temp:
        staged = Path(temp.name)
    try:
        yield staged
    finally:
        checked(staged).unlink(missing_ok=True)


def publish(staged, path, expected, *, repair=False):
    """Publish verified bytes without clobbering a conflicting local file."""
    staged.relative_to(STAGING)
    path.relative_to(SOURCES)
    actual = sha256(staged)
    if actual != expected:
        raise ChecksumMismatch(f"SHA-256 mismatch for {path}: expected {expected}, got {actual}")
    checked(path).parent.mkdir(parents=True, exist_ok=True)
    if checked(path).is_file():
        if sha256(path) == expected:
            return
        if not repair:
            raise FileExistsError(f"Conflicting local source: {path}")
        with NamedTemporaryFile(dir=STAGING, prefix=path.name + ".", suffix=".bak",
                                delete=False) as backup, checked(path).open("rb") as original:
            shutil.copyfileobj(original, backup)
        print(f"Preserved conflicting source {path} in {backup.name}", flush=True)
        staged.replace(checked(path))
    elif os.name == "nt":
        staged.rename(path)  # Windows rename fails if another writer won the race.
    else:
        os.link(staged, path)
        staged.unlink()


def available(path, legacy, expected, *, offline, repair=False):
    """Only a missing cache entry may import a named, verified legacy input."""
    path.relative_to(SOURCES)
    current = checked(path).is_file()
    candidate = path if current else checked(legacy)
    if candidate.is_file():
        actual = sha256(candidate)
        if actual == expected:
            if not current:
                with staging_file() as staged:
                    shutil.copyfile(checked(candidate), checked(staged))
                    publish(staged, path, expected)
            return True
        if offline or not repair:
            raise ValueError(f"SHA-256 mismatch for {candidate}: expected {expected}, got {actual}")
    elif offline:
        raise FileNotFoundError(f"Offline input missing: {path}")
    return False
