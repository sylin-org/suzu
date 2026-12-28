"""Exact release inventory and archive checks shared by publishing and deployment."""
from __future__ import annotations

import hashlib
import re
import stat
import struct
import tarfile
import zipfile
from pathlib import Path

RAW_BINARIES = (
    "suzu-windows-x86_64.exe",
    "suzu-linux-x86_64",
    "suzu-linux-i686",
    "suzu-linux-aarch64",
    "suzu-freebsd-x86_64",
)
SUMS = "SHA256SUMS.txt"
LINUX_FILES = {"install.sh", "60-suzu.rules", "suzu@.service", "openrc-suzu", "suzu.scm"}


def archive_name(name: str) -> str:
    return name[:-4] + ".zip" if name.endswith(".exe") else name + ".tar.gz"


ASSETS = set(RAW_BINARIES) | {archive_name(name) for name in RAW_BINARIES}


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def inventory(names):
    names = list(names)
    missing = ASSETS - set(names)
    require(not missing, f"Missing release assets {sorted(missing)}")
    require(len(names) == len(ASSETS), f"Duplicate or unexpected assets {set(names) - ASSETS}")


def checksums(data: bytes) -> dict[str, str]:
    pins = {}
    for line in data.decode("ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([\w.-]+)", line)
        require(match and match[2] in ASSETS, f"Invalid release checksum entry {line!r}")
        require(match[2] not in pins, f"Duplicate checksum for {match[2]}")
        pins[match[2]] = match[1]
    inventory(pins)
    return pins


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def executable(name, data):
    def valid(ok):
        require(ok, f"Invalid executable format or architecture for {name}")

    valid(len(data) >= 64)
    if name.endswith(".exe"):
        pe = struct.unpack_from("<I", data, 60)[0]
        valid(data[:2] == b"MZ" and 64 <= pe <= len(data) - 264)
        valid(data[pe:pe + 6] == b"PE\0\0\x64\x86" and data[pe + 24:pe + 26] == b"\x0b\x02")
        valid(struct.unpack_from("<H", data, pe + 6)[0] > 0)
        return
    arch = name.split("-")[-1]
    bits, cpu = {"x86_64": (2, 62), "i686": (1, 3), "aarch64": (2, 183)}[arch]
    valid(data[:7] == b"\x7fELF" + bytes([bits, 1, 1]))
    kind, machine = struct.unpack_from("<HH", data, 16)
    valid(kind in (2, 3) and machine == cpu)
    freebsd = name.startswith("suzu-freebsd-")
    valid(data[7] in ((9,) if freebsd else (0, 3)))
    wide = bits == 2
    offset = struct.unpack_from("<Q" if wide else "<I", data, 32 if wide else 28)[0]
    size, count = struct.unpack_from("<HH", data, 54 if wide else 42)
    valid(size == (56 if wide else 32) and offset + size * count <= len(data))
    loaders = []
    code = False
    for pos in range(offset, offset + count * size, size):
        fields = struct.unpack_from("<IIQQQQQQ" if wide else "<8I", data, pos)
        start, length, flags = (fields[2], fields[5], fields[1]) if wide else (fields[1], fields[4], fields[6])
        valid(start + length <= len(data))
        if fields[0] == 1 and flags & 1 and length:
            code = True
        if fields[0] == 3:
            loaders.append(data[start:start + length])
    valid(code and loaders == ([b"/libexec/ld-elf.so.1\0"] if freebsd else []))


def archive_files(path, name, version):
    docs = {"README.md", "LICENSE"}
    if name.endswith(".exe"):
        with zipfile.ZipFile(path) as z:
            names = z.namelist()
            expected = docs | {"suzu.exe", "install.ps1"}
            require(sorted(names) == sorted(expected), f"Invalid ZIP inventory in {path}")
            for item in z.infolist():
                require(not stat.S_ISLNK(item.external_attr >> 16) and item.file_size > 0,
                        f"Invalid ZIP member {item.filename}")
            return {n: z.read(n) for n in names}
    linux = name.startswith("suzu-linux-")
    expected = docs | {"suzu"} | (LINUX_FILES if linux else set())
    with tarfile.open(path, "r:gz") as tar:
        require(sorted(tar.getnames()) == sorted(f"{name}/{n}" for n in expected),
                f"Invalid tar inventory in {path}")
        files = {}
        for member in tar.getmembers():
            leaf = member.name.split("/")[1]
            mode = 0o755 if leaf in ("suzu", "install.sh", "openrc-suzu") else 0o644
            require(member.isfile() and member.size > 0 and member.mode == mode,
                    f"Invalid file or mode for {member.name}")
            files[leaf] = tar.extractfile(member).read()
        if linux:
            arch = name.split("-")[-1]
            recipe = files["suzu.scm"].decode()
            require(f'(version "{version}")' in recipe and f'"{arch}-linux"' in recipe,
                    f"Incorrect Guix package for {name}")
        return files


def verify(directory: Path, version: str):
    pins = checksums((directory / SUMS).read_bytes())
    inventory(p.name for p in directory.iterdir() if p.name.startswith("suzu-"))
    for name, digest in pins.items():
        p = directory / name
        require(p.is_file() and not p.is_symlink() and sha256_file(p) == digest,
                f"Missing artifact or checksum mismatch for {name}")
    for name in RAW_BINARIES:
        data = (directory / name).read_bytes()
        executable(name, data)
        try:
            files = archive_files(directory / archive_name(name), name, version)
        except (tarfile.TarError, zipfile.BadZipFile, EOFError, OSError) as exc:
            raise RuntimeError(f"Invalid archive for {name}") from exc
        exe = "suzu.exe" if name.endswith(".exe") else "suzu"
        require(files[exe] == data, f"Packaged executable differs for {name}")
    return pins
