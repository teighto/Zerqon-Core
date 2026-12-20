#!/usr/bin/env python3
"""Report aggregate installation sizes as JSON without reading file contents."""

import argparse
import json
import os
from pathlib import Path
import stat


CATEGORIES = (".cache", "java-runtime", "worlds", "databases", "plugins", "logs",
              "libraries", "executables", "target", "documents", "other")
if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    _kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    _attributes = _kernel.GetFileAttributesW
    _attributes.argtypes = [wintypes.LPCWSTR]
    _attributes.restype = wintypes.DWORD
    _disk_size = _kernel.GetCompressedFileSizeW
    _disk_size.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(wintypes.DWORD)]
    _disk_size.restype = wintypes.DWORD


def physical_bytes(path, info):
    if os.name != "nt":
        return info.st_blocks * 512
    high = wintypes.DWORD()
    ctypes.set_last_error(0)
    low = _disk_size(str(path), ctypes.byref(high))
    if low == 0xffffffff and ctypes.get_last_error():
        raise ctypes.WinError(ctypes.get_last_error())
    return (high.value << 32) | low


def category(relative):
    top = relative.parts[0].lower()
    if top == ".cache":
        return "java-runtime" if len(relative.parts) > 1 and relative.parts[1].lower() == "java" else ".cache"
    if top in ("java-runtime", "jre"):
        return "java-runtime"
    if top in ("plugins", "logs", "libraries", "target"):
        return top
    if relative.suffix.lower() in (".redb", ".db", ".sqlite", ".sqlite3"):
        return "databases"
    if top in ("worlds", "world", "world_nether", "world_the_end"):
        return "worlds"
    if top in ("docs", "license") or relative.suffix.lower() == ".md" or top.endswith(("licenses.txt", "notices.txt")):
        return "documents"
    if top == "zerqon" or top.endswith(".exe") or top.startswith("zerqon-") and top.endswith("linux-x86_64"):
        return "executables"
    return "other"


def inspect_path(path):
    if os.name == "nt":
        # Windows lstat can resolve non-name-surrogate reparse points.
        attributes = _attributes(str(path))
        if attributes == 0xffffffff:
            raise ctypes.WinError(ctypes.get_last_error())
        if attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            return None
    info = path.lstat()
    if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
        return None
    return info


def measure(root):
    totals = {key: {"files": 0, "logical_bytes": 0, "physical_bytes": 0}
              for key in (*CATEGORIES, "total")}
    report = {"categories": totals, "total": totals.pop("total"), "skipped_links": 0,
              "skipped_hardlinks": 0, "errors": 0,
              "physical_method": "GetCompressedFileSizeW" if os.name == "nt" else "st_blocks*512"}
    try:
        root = Path(root).absolute()
        for folder in (*reversed(root.parents), root):
            info = inspect_path(folder)
            if info is None or not stat.S_ISDIR(info.st_mode):
                report["skipped_links"] += int(info is None)
                report["errors"] += 1
                return report
    except OSError:
        report["errors"] += 1
        return report

    pending = [root]
    seen = set()
    while pending:
        path = pending.pop()
        try:
            info = inspect_path(path)
            if info is None:
                report["skipped_links"] += 1
                continue
            if stat.S_ISDIR(info.st_mode):
                pending.extend(sorted(path.iterdir(), reverse=True))
                continue
            if not stat.S_ISREG(info.st_mode):
                continue
        except OSError:
            report["errors"] += 1
            continue
        if info.st_nlink > 1 and info.st_ino:
            identity = (info.st_dev, info.st_ino)
            if identity in seen:
                report["skipped_hardlinks"] += 1
                continue
            seen.add(identity)
        try:
            physical = physical_bytes(path, info)
        except (OSError, AttributeError):
            report["errors"] += 1
            physical = None
        for counter in (totals[category(path.relative_to(root))], report["total"]):
            counter["files"] += 1
            counter["logical_bytes"] += info.st_size
            if physical is None:
                counter["physical_bytes"] = None
            elif counter["physical_bytes"] is not None:
                counter["physical_bytes"] += physical
    return report


class PrivateParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Invalid arguments. Use --root DIRECTORY.\n")


def main():
    parser = PrivateParser(description=__doc__, prog="installation-size.py")
    parser.add_argument("--root", type=Path, default=Path("."))
    report = measure(parser.parse_args().root)
    print(json.dumps(report, indent=2))
    return int(report["errors"] != 0)


if __name__ == "__main__":
    raise SystemExit(main())
