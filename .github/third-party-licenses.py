#!/usr/bin/env python3
"""Prints the license files of the crates that are linked into the program for a target.

Most licenses require that a binary comes with them and with the copyright notices.
usage: third-party-licenses.py <target>
"""

import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

LICENSE = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense)", re.IGNORECASE)

# Crates that were published without their license, and the crate from the same repository that has it.
LICENSE_IS_IN = {"alloc-stdlib": "alloc-no-stdlib"}


def cargo(*args):
    command = ["cargo", *args, "--locked"]
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def license_files(package):
    directory = Path(package["manifest_path"]).parent
    return [file for file in directory.iterdir() if LICENSE.match(file.name) and file.is_file()]


def main(target):
    tree = cargo(
        "tree",
        "--package=apkhaul-cli",
        "--edges=normal,no-proc-macro",
        "--prefix=none",
        "--format={p}",
        f"--target={target}",
    )
    linked = {tuple(line.split()[:2]) for line in tree.splitlines()}
    packages = json.loads(cargo("metadata", "--format-version=1"))["packages"]
    crates = defaultdict(list)
    for package in packages:
        name, version = package["name"], package["version"]
        is_ours = package["source"] is None
        if is_ours or (name, f"v{version}") not in linked:
            continue
        files = license_files(package)
        if not files:
            for other in packages:
                is_related = other["repository"] == package["repository"]
                if is_related and other["name"] == LICENSE_IS_IN.get(name):
                    files += license_files(other)
        if not files:
            sys.exit(f"{name} {version} has no license file")
        for file in files:
            crates[file.read_text(encoding="utf-8").strip("\n")].append(f"{name} {version}")
    if not crates:
        sys.exit("no crate is linked")

    print("\n## Crates in the program")
    for text, users in sorted(crates.items(), key=lambda item: item[1]):
        print("\n" + "".join(f"- {user}\n" for user in sorted(set(users))))
        print(f"~~~~text\n{text}\n~~~~")


main(*sys.argv[1:])
