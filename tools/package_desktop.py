"""Package a built Paperwing executable for Linux or macOS using Python 3.11+."""
from __future__ import annotations

import argparse
import base64
import gzip
import hashlib
import json
import mmap
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile

if __package__:
    from . import desktop_notices
    from . import package_edge as edge
else:
    import desktop_notices
    import package_edge as edge

ROOT = Path(__file__).resolve().parents[1]
ELF_MACHINES = {"x86_64": 62, "aarch64": 183}
MACH_CPUS = {"x86_64": 0x01000007, "aarch64": 0x0100000C}
EXTENSION_ID = "ibmcjdmkoiibgppmlaojiffhajnemknk"


def release_version(expected: str | None) -> str:
    package = tomllib.loads(edge.read_asset(ROOT, "Cargo.toml").decode()).get("package", {})
    if not isinstance(package, dict) or package.get("name") != "paperwing":
        raise ValueError("Expected a Paperwing package in Cargo.toml")
    version = package.get("version")
    part = r"(?:0|[1-9][0-9]{0,4})"
    if not isinstance(version, str) or not re.fullmatch(rf"{part}\.{part}\.{part}", version):
        raise ValueError("Expected a Paperwing release version x.y.z in Cargo.toml")
    if expected is not None and expected != version:
        raise ValueError(f"Expected version {expected!r}, Cargo.toml contains {version}")
    return version


def check_elf(data: mmap.mmap, arch: str) -> None:
    # Accept ordinary ET_EXEC and position-independent ET_DYN binaries. A
    # shared library or an ELF header alone has no executable entry point.
    kind, machine, version, entry, offset = struct.unpack_from("<HHIQQ", data, 16)
    header, stride, count = struct.unpack_from("<HHH", data, 52)
    if (data[:7] != b"\x7fELF\x02\x01\x01" or data[7] not in (0, 3) or version != 1
            or kind not in (2, 3) or machine != ELF_MACHINES[arch] or not entry
            or header != 64 or stride != 56 or offset < header or offset + stride * count > len(data)):
        raise ValueError(f"Expected a Linux {arch} ELF64 executable")
    executable = False
    for index in range(count):
        segment, flags, start, addr, _, size = struct.unpack_from("<IIQQQQ", data, offset + stride * index)
        if start + size > len(data):
            raise ValueError("Truncated ELF segment")
        if segment == 3:  # PT_INTERP. Other operating systems also use ELFOSABI_SYSV.
            if not 1 < size <= 4096 or data[start + size - 1] != 0:
                raise ValueError("Invalid ELF interpreter path")
            loader = data[start:start + size - 1].rsplit(b"/", 1)[-1]
            if not loader.startswith((b"ld-linux-", b"ld-musl-")):
                raise ValueError("Expected a Linux glibc or musl executable")
        if segment == 1 and flags & 1 and addr <= entry < addr + size:
            executable = True
    if not executable:
        raise ValueError("ELF entry point is outside the executable segments")


def check_macho(data: mmap.mmap, arch: str) -> str:
    """Check a thin macOS MH_EXECUTE and derive its actual deployment target."""
    magic, cpu, _, kind, count, size = struct.unpack_from("<6I", data)
    pos, end = 32, 32 + size
    if (magic != 0xFEEDFACF or cpu != MACH_CPUS[arch] or kind != 2
            or end > len(data) or count > size // 8):
        raise ValueError(f"Expected a thin macOS {arch} Mach-O executable")
    minimum = entry = None
    for _ in range(count):
        if pos + 8 > end:
            raise ValueError("Truncated Mach-O load commands")
        command, length = struct.unpack_from("<II", data, pos)
        if length < 8 or length % 8 or pos + length > end:
            raise ValueError("Invalid Mach-O load command length")
        if command == 0x32:  # LC_BUILD_VERSION
            if length < 24 or struct.unpack_from("<I", data, pos + 8)[0] != 1:
                raise ValueError("Expected the macOS build platform")
            minimum = struct.unpack_from("<I", data, pos + 12)[0]
        elif command == 0x24 and length >= 16:  # LC_VERSION_MIN_MACOSX
            minimum = struct.unpack_from("<I", data, pos + 8)[0]
        elif command == 0x80000028 and length >= 24:  # LC_MAIN
            entry = struct.unpack_from("<Q", data, pos + 8)[0]
        pos += length
    if pos != end or not minimum or entry is None or not end <= entry < len(data):
        raise ValueError("Missing macOS deployment target or invalid Mach-O entry point")
    return f"{minimum >> 16}.{(minimum >> 8) & 255}.{minimum & 255}"


def inspect_binary(path: Path, platform: str, arch: str, version: str) -> str | None:
    # Check the exact --version line without running a supplied or foreign executable.
    if path.stat().st_size < 64:
        raise ValueError("Truncated executable")
    with path.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as data:
        minimum = check_macho(data, arch) if platform == "macos" else check_elf(data, arch)
        if data.find(f"Paperwing {version}\n".encode()) == -1:
            raise ValueError(f"Missing Paperwing {version} marker. Rebuild the paperwing binary.")
        return minimum


def extension_files() -> dict[str, bytes]:
    # Use the store packager's reviewed file list and permission checks, while
    # preserving the unpacked manifest's key for Native Messaging.
    files = {name: edge.read_asset(ROOT / "browser/extension", name)
             for name in ("manifest.json", *edge.FILES)}
    manifest = json.loads(files["manifest.json"])
    if (not isinstance(manifest, dict) or not isinstance(manifest.get("key"), str)
            or not isinstance(manifest.get("version"), str)):
        raise ValueError("Invalid browser extension manifest")
    edge.store_manifest(manifest)
    key = base64.b64decode(manifest["key"], validate=True)
    digest = hashlib.sha256(key).hexdigest()[:32]
    if digest.translate(str.maketrans("0123456789abcdef", "abcdefghijklmnop")) != EXTENSION_ID:
        raise ValueError("Unexpected Paperwing extension ID")
    return files


def app_icon() -> bytes:
    """Wrap the original PNG frames from tools/pack-icons.ps1 in ICNS chunks."""
    source = edge.read_asset(ROOT, "assets/app.ico")
    reserved, kind, count = struct.unpack_from("<HHH", source)
    if reserved or kind != 1 or 6 + count * 16 > len(source):
        raise ValueError("Invalid application icon directory")
    frames = {}
    for i in range(count):
        width, height, size, offset = struct.unpack_from("<BB6xII", source, 6 + i * 16)
        pixels = width or 256
        png = source[offset:offset + size]
        if (height != width or len(png) != size or not png.startswith(b"\x89PNG\r\n\x1a\n")
                or png[16:24] != struct.pack(">II", pixels, pixels)):
            raise ValueError("Expected square PNGs in assets/app.ico")
        frames[pixels] = png
    representations = {
        b"icp4": 16, b"icp5": 32, b"icp6": 64, b"ic07": 128, b"ic08": 256,
        b"ic11": 32, b"ic12": 64, b"ic13": 256,
    }
    if not set(representations.values()) <= frames.keys():
        raise ValueError("Incomplete application icon")
    chunks = b"".join(struct.pack(">4sI", tag, len(frames[size]) + 8) + frames[size]
                      for tag, size in representations.items())
    return struct.pack(">4sI", b"icns", len(chunks) + 8) + chunks


def info_plist(version: str, minimum: str) -> bytes:
    return plistlib.dumps({
        "CFBundleDevelopmentRegion": "en",
        "CFBundleDisplayName": "Paperwing",
        "CFBundleExecutable": "Paperwing",
        "CFBundleIconFile": "Paperwing.icns",
        "CFBundleIdentifier": "io.github.arekan556.paperwing",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Paperwing",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSApplicationCategoryType": "public.app-category.utilities",
        "LSMinimumSystemVersion": minimum,
        "NSHighResolutionCapable": True,
    })


def stage(root: Path, binary: Path, platform: str, arch: str, version: str, codesign: bool) -> dict[Path, int]:
    mac = platform == "macos"
    bundle = root / ("Paperwing.app" if mac else "Paperwing")
    exe = bundle / ("Contents/MacOS/Paperwing" if mac else "paperwing")
    resources = bundle / "Contents/Resources" if mac else bundle
    exe.parent.mkdir(parents=True)
    shutil.copyfile(binary, exe)
    minimum = inspect_binary(exe, platform, arch, version)
    entries = {exe: 0o755}

    def write(path: Path, content: bytes, mode: int = 0o644) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        entries[path] = mode

    write(resources / "LICENSE", edge.read_asset(ROOT, "LICENSE"))
    write(resources / "THIRD-PARTY-NOTICES.txt", desktop_notices.generate(ROOT, platform, arch))
    for name, content in extension_files().items():
        write(resources / "browser/extension" / name, content)
    if mac:
        write(bundle / "Contents/Info.plist", info_plist(version, minimum))
        write(resources / "Paperwing.icns", app_icon())
    else:
        write(bundle / "paperwing.png", edge.read_asset(ROOT, "assets/app.png"))
        installer = edge.read_asset(ROOT, "packaging/linux/install-desktop.py")
        write(bundle / "install-desktop.py", installer.replace(b"\r\n", b"\n"), 0o755)
    for path, mode in entries.items():
        path.chmod(mode)
    if codesign:
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", bundle], check=True)
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--verbose=2", bundle], check=True)
        entries[bundle / "Contents/_CodeSignature/CodeResources"] = 0o644
    # Only explicitly staged files and their parent directories may be archived.
    for path in list(entries):
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"Invalid staged file: {path}")
        for parent in path.parents:
            if parent == root:
                break
            entries[parent] = 0o755
    return dict(sorted(entries.items(), key=lambda item: item[0].relative_to(root).as_posix()))


def write_tar(output, root: Path, entries: dict[Path, int]) -> None:
    # No host filename, timestamps, user names, umask or platform-specific IDs.
    with gzip.GzipFile(filename="", fileobj=output, mode="wb", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for path, mode in entries.items():
                member = tarfile.TarInfo(path.relative_to(root).as_posix())
                member.mode = mode
                if path.is_dir():
                    member.type = tarfile.DIRTYPE
                    archive.addfile(member)
                else:
                    member.size = path.stat().st_size
                    with path.open("rb") as source:
                        archive.addfile(member, source)


def write_zip(output, root: Path, entries: dict[Path, int]) -> None:
    with zipfile.ZipFile(output, "w") as archive:
        for path, mode in entries.items():
            directory = path.is_dir()
            name = path.relative_to(root).as_posix() + ("/" if directory else "")
            member = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            member.create_system = 3  # Unix permission bits, even when packaging on Windows
            if directory:
                member.external_attr = ((stat.S_IFDIR | mode) << 16) | 0x10
                archive.writestr(member, b"")
            else:
                member.external_attr = (stat.S_IFREG | mode) << 16
                member.file_size = path.stat().st_size
                member.compress_type = zipfile.ZIP_DEFLATED
                with path.open("rb") as source, archive.open(member, "w") as sink:
                    shutil.copyfileobj(source, sink)


def build(*, platform: str, arch: str, binary: Path, output: Path,
          version: str | None = None, codesign: bool = False) -> Path:
    if platform not in ("linux", "macos") or arch not in ELF_MACHINES:
        raise ValueError("Unsupported platform or architecture")
    if codesign and (platform != "macos" or sys.platform != "darwin"):
        raise ValueError("--codesign requires a macOS host and --platform macos")
    if binary.is_symlink() or not binary.is_file():
        raise ValueError(f"Expected a regular paperwing executable at {binary}")
    version = release_version(version)
    output = output.resolve()
    if any(output.is_relative_to(ROOT / name) for name in (".git", "assets", "browser", "packaging")):
        raise ValueError("Choose an output directory outside the source assets")
    extension = "zip" if platform == "macos" else "tar.gz"
    artifact = output / f"Paperwing-{version}-{platform}-{arch}.{extension}"
    if os.path.lexists(artifact):
        raise FileExistsError(f"Package already exists: {artifact}")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output, prefix=".paperwing-") as tmp:
        root = Path(tmp)
        entries = stage(root, binary, platform, arch, version, codesign)
        writer = write_zip if platform == "macos" else write_tar
        stream = artifact.open("xb")
        try:
            with stream:
                writer(stream, root, entries)
        except BaseException:
            artifact.unlink(missing_ok=True)
            raise
    return artifact


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    cli.add_argument("--platform", required=True, choices=("linux", "macos"))
    cli.add_argument("--arch", required=True, choices=tuple(ELF_MACHINES))
    cli.add_argument("--binary", required=True, type=Path, help="Built paperwing executable")
    cli.add_argument("--output", type=Path, default=ROOT / "dist", help="Archive directory (default: dist)")
    cli.add_argument("--version", help="Require this exact x.y.z release version from Cargo.toml")
    cli.add_argument("--codesign", action="store_true", help="Ad-hoc sign and verify the .app on macOS")
    try:
        result = build(**vars(cli.parse_args()))
    except (OSError, ValueError, struct.error, subprocess.CalledProcessError) as error:
        cli.error(str(error))
    print(result)
