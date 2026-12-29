#!/usr/bin/env python3
"""Add the extracted Paperwing directory to the current user's application menu."""

import os
from pathlib import Path
import sys


def desktop_entry(directory: Path) -> str:
    # Desktop Entry string escapes are decoded before Exec quoting and field codes.
    if any(ord(c) < 32 for c in str(directory)) or "=" in str(directory):
        raise ValueError("Move Paperwing to a path without control characters or '=' first.")
    command = str(directory / "paperwing").replace("\\", "\\\\")
    for char in '"$`':
        command = command.replace(char, "\\" + char)
    command = command.replace("\\", "\\\\").replace("%", "%%")
    icon = str(directory / "paperwing.png").replace("\\", "\\\\")
    return f"""[Desktop Entry]
Type=Application
Name=Paperwing
GenericName=Download Manager
GenericName[zh_CN]=下载管理器
Exec="{command}"
Icon={icon}
Terminal=false
Categories=Network;FileTransfer;
StartupWMClass=paperwing
"""


def install() -> Path:
    directory = Path(__file__).resolve().parent
    binary = directory / "paperwing"
    if not binary.is_file() or not os.access(binary, os.X_OK) or not (directory / "paperwing.png").is_file():
        raise ValueError("Extract the entire Paperwing archive with executable permissions first.")
    contents = desktop_entry(directory)
    data_home = Path(os.environ.get("XDG_DATA_HOME", ""))
    if not data_home.is_absolute():
        data_home = Path.home() / ".local" / "share"
    entry = data_home / "applications" / "paperwing.desktop"
    entry.parent.mkdir(parents=True, exist_ok=True)
    try:
        with entry.open("x", encoding="utf-8", newline="\n") as output:
            output.write(contents)
    except FileExistsError:
        if entry.is_symlink() or not entry.is_file() or entry.read_text(encoding="utf-8") != contents:
            raise ValueError(f"Launcher already exists. Check it before removing it: {entry}") from None
    return entry


if __name__ == "__main__":
    if len(sys.argv) != 1:
        sys.exit(__doc__)
    try:
        print(install())
    except (OSError, ValueError) as error:
        sys.exit(str(error))
