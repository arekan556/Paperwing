"""Generate UTF-8 notices for a locked, default-feature Paperwing desktop build.

Run after the target's build and tests, with Cargo's local sources available.
Both queries are offline. The result describes the Rust dependency graph, not
system libraries or arbitrary binaries built with different features.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

TARGETS = {"linux": "unknown-linux-gnu", "macos": "apple-darwin"}
ARCHES = ("x86_64", "aarch64")
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"

# An explicit set of license suffixes avoids sweeping up backups, credentials
# and other similarly named files from a crate or a local working tree.
NOTICE_NAME = re.compile(
    r"(?:LICEN[CS]E|COPYRIGHT|COPYING|NOTICES?|THIRD[-_]PARTY[-_]NOTICES?)"
    r"(?:[-_.](?:0BSD|APACHE(?:-?2(?:\.0)?(?:_WITH_LLVM-exception)?)?|BOOST|"
    r"BoringSSL|BSD(?:-[23]-Clause)?|CC0|GPLv2|httprouter|ISC|LESSER|LIB|MIT|"
    r"MPL-2\.0|other-bits|THIRD-PARTY|UNICODE|WHATWG|ZLIB))?"
    r"(?:\.(?:md|txt|text|rst))?", re.IGNORECASE | re.ASCII,
)
# Included code and protocol data with additional notices below the crate
# root. Do not recursively copy test fixtures, examples or unrelated sources.
NESTED = {
    "aws-lc-sys": ("aws-lc/LICENSE", "aws-lc/third_party/fiat/LICENSE"),
    "freetype-sys": ("freetype2/LICENSE.TXT", "freetype2/docs/FTL.TXT"),
    "regex-syntax": ("src/unicode_tables/LICENSE-UNICODE",),
    "ring": ("third_party/fiat/LICENSE", "src/polyfill/once_cell/LICENSE-APACHE",
             "src/polyfill/once_cell/LICENSE-MIT"),
    "tracing-core": ("src/spin/LICENSE",),
    "tree-sitter": ("src/unicode/LICENSE",),
    "wayland-protocols": ("protocols/COPYING",),
    "wayland-protocols-plasma": ("plasma-wayland-protocols/COPYING.LIB",),
}


def packages(root: Path, target: str) -> list[dict]:
    def cargo(*args: str) -> str:
        return subprocess.run(
            ["cargo", *args, "--locked", "--offline", "--color", "never"],
            cwd=root, stdout=subprocess.PIPE, encoding="utf-8", check=True,
        ).stdout

    # Cargo metadata also resolves development and build dependencies. Use
    # tree for selection and metadata only for the corresponding manifests.
    metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))
    tree = cargo("tree", "--package", "paperwing", "--target", target, "--edges", "normal",
                 "--prefix", "none", "--format", "{p}")
    selected = set()
    for line in tree.splitlines():
        # Ignore Cargo's optional source path, proc-macro and repetition markers.
        match = re.fullmatch(r"([a-zA-Z0-9_-]+) v([0-9][0-9a-zA-Z.+-]*)(?: \(.*\))?", line)
        if not match:
            raise ValueError("Unexpected Cargo dependency output")
        selected.add(match.groups())
    found = {}
    for package in metadata["packages"]:
        key = package["name"], package["version"]
        if key in selected:
            if key in found:
                raise ValueError(f"Ambiguous Cargo dependency {key[0]} {key[1]}")
            found[key] = package
    if selected != found.keys() or len(selected) < 2:
        raise ValueError("Incomplete Paperwing dependency metadata")
    apps = [key for key in selected if found[key]["id"] == metadata["resolve"]["root"]]
    if len(apps) != 1 or apps[0][0] != "paperwing":
        raise ValueError("Expected the Paperwing root package")
    selected.remove(apps[0])
    return [found[key] for key in sorted(selected)]


def read_notice(directory: Path, relative: Path) -> str:
    path = directory / relative
    if (relative.is_absolute() or ".." in relative.parts or path.is_symlink()
            or path.resolve() != path or not path.is_file() or path.stat().st_size > 1024 * 1024):
        raise ValueError("Expected a regular notice file inside the crate")
    text = path.read_text(encoding="utf-8-sig").rstrip("\n")
    if (not text.strip() or any(ord(c) < 32 and c not in "\n\t\f" for c in text)
            or str(directory) in text
            or re.search(r"-----BEGIN [A-Z0-9 ]*KEY(?: BLOCK)?-----|file://|\b[a-zA-Z]:[\\/](?!/)"
                         r"|(?<![a-zA-Z0-9._~%/-])/(?:Users|home|root|tmp|private/var|var/folders|mnt)/", text)):
        raise ValueError("Invalid or sensitive content in a notice file")
    return text


def generate(root: Path, platform: str, arch: str) -> bytes:
    """Return deterministic archive contents without writing to the checkout."""
    if platform not in TARGETS or arch not in ARCHES:
        raise ValueError("Unsupported Paperwing target")
    target = f"{arch}-{TARGETS[platform]}"
    root = root.resolve()
    texts: dict[str, int] = {}
    index = []
    for package in packages(root, target):
        name, version = package["name"], package["version"]
        directory = Path(package["manifest_path"]).parent
        if package["source"] == CRATES_IO:
            source = f"https://crates.io/crates/{name}/{version}"
        elif package["source"] is None and root / "vendor" in directory.parents:
            vendor = directory.relative_to(root / "vendor").parts[0]
            if vendor not in {"gpui", "librqbit-utp", "rqbit", "xattr"} or directory.resolve() != directory:
                raise ValueError(f"Review the local source for {name}")
            source = f"vendor/{vendor} (modified)"
        else:
            raise ValueError(f"Review the dependency source for {name}")

        files = {Path(p.name) for p in directory.iterdir() if NOTICE_NAME.fullmatch(p.name)}
        for extra in NESTED.get(name, ()):
            if (directory / extra).exists() or (directory / extra).is_symlink():
                files.add(Path(extra))
        if package.get("license_file"):
            declared = Path(package["license_file"])
            if declared.is_absolute() and declared.is_relative_to(directory):
                declared = declared.relative_to(directory)
            if not NOTICE_NAME.fullmatch(declared.name):
                raise ValueError(f"Review the declared license file for {name}")
            files.add(declared)

        def reference(base: Path, relative: Path) -> str:
            text = read_notice(base, relative)
            number = texts.setdefault(text, len(texts) + 1)
            return f"{relative.name} [{number}]"

        refs = [reference(directory, path) for path in sorted(files, key=Path.as_posix)]
        # The rqbit workspace owns one shared LICENSE above its member crates.
        if directory.is_relative_to(root / "vendor/rqbit/crates"):
            refs.append(reference(root / "vendor/rqbit", Path("LICENSE")))
        license_id = package.get("license")
        if license_id and not re.fullmatch(r"[a-zA-Z0-9.+() -]+(?:/[a-zA-Z0-9.+() -]+)?", license_id):
            raise ValueError(f"Unexpected license declaration for {name}")
        if not license_id and not refs:
            raise ValueError(f"No license information for {name} {version}")
        references = ", ".join(refs) or "declaration only"
        index.append(f"{name} {version}  |  {license_id or 'see file'}  |  {source}  |  {references}")

    lines = [
        f"Paperwing — third-party notices for {target}", "",
        "Normal dependencies of the locked Rust build, including procedural macros.",
        "The index lists package versions, declared licenses, sources and numbered",
        "copies of the supplied license and notice files. Identical texts are shared.",
        "A declaration only entry has no separate text among the reviewed files.",
        "For local changes see the vendor directories in the Paperwing source.", "",
        f"Package index ({len(index)})", "", *index, "", f"License and notice texts ({len(texts)})",
    ]
    for text, number in texts.items():
        lines.extend(("", f"[{number}]", text))
    return ("\n".join(lines) + "\n").encode("utf-8")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    cli.add_argument("--platform", choices=tuple(TARGETS), required=True)
    cli.add_argument("--arch", choices=ARCHES, required=True)
    args = cli.parse_args()
    try:
        sys.stdout.buffer.write(generate(Path(__file__).resolve().parents[1], args.platform, args.arch))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        cli.error(str(error))
