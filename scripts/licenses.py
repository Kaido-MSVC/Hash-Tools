"""Collect license texts for the locked Windows runtime and build graphs.

Usage: python scripts/licenses.py DESTINATION --licenses-dir DIR
DIR holds the SPDX license texts, such as MIT.txt, Apache-2.0.txt and MS-RL.txt.
"""

import argparse
import csv
import json
import re
import subprocess
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
ROOT = Path(__file__).resolve().parents[1]
SLINT_LICENSE = "LicenseRef-Slint-Royalty-free-2.0"
UPSTREAM = ROOT / "licenses" / "upstream"
FALLBACK = {
    "accesskit": ("MIT", "2018–2023", "The AccessKit Authors and the kurbo Authors"),
    "accesskit_consumer": ("MIT", "2021–2022", "The AccessKit Authors"),
    "accesskit_windows": ("MIT", "2021–2023", "The AccessKit Authors"),
    "accesskit_winit": ("Apache-2.0", "", ""),
    "clipboard-win": ("BSL-1.0", "", ""),
    "lyon_algorithms": ("MIT", "2013", "Nicolas Silva"),
    "lyon_extra": ("MIT", "2013", "Nicolas Silva"),
    "lyon_geom": ("MIT", "2013", "Nicolas Silva"),
    "lyon_path": ("MIT", "2013", "Nicolas Silva"),
    "rspolib": ("MIT", "2023-2025", "Álvaro Mondéjar Rubio"),
    "taffy": ("MIT", "2018", "Visly Inc.\nCopyright (c) 2026 Taffy Authors"),
}


def cargo(*arguments):
    return subprocess.check_output(
        ["cargo", "--offline", *arguments], cwd=ROOT, encoding="utf-8"
    )


def graph(edges):
    lines = cargo(
        "tree", "--locked", "--target", TARGET, "-e", edges,
        "--prefix", "none", "--no-dedupe", "--format", "{p}",
    )
    packages = set()
    for line in lines.splitlines():
        match = re.match(r"^(\S+) v(\S+)", line)
        if match:
            packages.add(match.groups())
    return packages


def runtime_graph(metadata):
    packages = {package["id"]: package for package in metadata["packages"]}
    dependencies = {node["id"]: node["deps"] for node in metadata["resolve"]["nodes"]}
    visited = set()
    pending = [metadata["resolve"]["root"]]
    result = set()
    while pending:
        current = pending.pop()
        if current in visited:
            continue
        visited.add(current)
        package = packages[current]
        if any("proc-macro" in target["kind"] for target in package["targets"]):
            continue
        result.add((package["name"], package["version"]))
        pending.extend(
            item["pkg"]
            for item in dependencies[current]
            if any(edge["kind"] is None for edge in item["dep_kinds"])
        )
    return result


def notice_files(folder, license_expression):
    if "LicenseRef-Slint-Royalty-free" in license_expression:
        return [folder / "LICENSES" / f"{SLINT_LICENSE}.md"], SLINT_LICENSE
    pattern = re.compile(r"^(?:licen[cs]es?|copying|copyright|notice|third[_-]party[_-]notices)(?:$|[._-])", re.I)
    docs = [path for path in folder.iterdir() if path.is_file() and pattern.match(path.name)]
    for name in ("LICENSES", "licenses"):
        subdir = folder / name
        if subdir.is_dir():
            docs.extend(path for path in subdir.iterdir() if path.is_file())
            break
    return sorted(docs), license_expression


def append_text(stream, heading, source):
    stream.write(f"\n{'=' * 72}\n{heading}\n{'=' * 72}\n")
    stream.write(source.read_bytes().decode("utf-8-sig"))
    stream.write("\n")


def append_template(stream, bank, label, identifier, year="", authors=""):
    source = bank / f"{identifier}.txt"
    license_text = source.read_text(encoding="utf-8-sig")
    stream.write(f"\n{'=' * 72}\n{label} | {identifier}\n{'=' * 72}\n")
    stream.write(license_text.replace("<year>", year).replace("<copyright holders>", authors))
    stream.write("\n")


def main():
    parser = argparse.ArgumentParser(description="Collect third-party license texts.")
    parser.add_argument("destination", type=Path, help="output folder")
    parser.add_argument("--licenses-dir", type=Path, required=True, help="folder of SPDX license texts")
    arguments = parser.parse_args()
    bank = arguments.licenses_dir.resolve()
    if not bank.is_dir():
        parser.error(f"licenses folder not found: {bank}")
    destination = arguments.destination.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    metadata = json.loads(cargo("metadata", "--locked", "--filter-platform", TARGET, "--format-version", "1"))
    runtime = runtime_graph(metadata)
    active = graph("normal,build")
    records = [
        p for p in metadata["packages"]
        if p["source"] is not None and (p["name"], p["version"]) in active
    ]
    missing = []
    with (destination / "components.tsv").open("w", encoding="utf-8", newline="") as inventory, \
         (destination / "THIRD-PARTY-LICENSES.txt").open("w", encoding="utf-8", newline="") as notices:
        table = csv.writer(inventory, delimiter="\t", lineterminator="\n")
        table.writerow(["Component", "Version", "Use", "Declared license", "Source", "Notice files"])
        notices.write("Hash Tools – Windows x64 third-party license collection\n")
        for package in sorted(records, key=lambda item: (item["name"], item["version"])):
            name, version = package["name"], package["version"]
            folder = Path(package["manifest_path"]).parent
            declared = package["license"]
            if not declared:
                raise RuntimeError(f"Missing manifest license: {name} {version}")
            docs, selected = notice_files(folder, declared)
            if package["license_file"]:
                named = folder / package["license_file"]
                if named not in docs:
                    docs.append(named)
            origin = f"https://crates.io/crates/{name}/{version}"
            role = "runtime" if (name, version) in runtime else "build"
            if not docs and name in FALLBACK:
                identifier, year, authors = FALLBACK[name]
                vcs = json.loads((folder / ".cargo_vcs_info.json").read_text(encoding="utf-8"))
                repository = f"{package['repository']}/tree/{vcs['git']['sha1']}"
                table.writerow([name, version, role, declared, repository, f"{identifier}.txt (SPDX)"])
                append_template(notices, bank, f"{name} {version} [{role}] | {repository}", identifier, year, authors)
                if name.startswith("accesskit"):
                    headers = {
                        line.strip()
                        for source in (folder / "src").rglob("*.rs")
                        for line in source.read_text(encoding="utf-8-sig").splitlines()[:16]
                        if line.startswith("// Copyright ") and "reserved" in line.lower()
                    }
                    notices.write("\n".join(sorted(headers)) + "\n")
                continue
            if not docs:
                missing.append((name, version, declared))
                continue
            relative = [doc.relative_to(folder).as_posix() for doc in docs]
            table.writerow([name, version, role, declared, origin, ", ".join(relative)])
            for doc, label in zip(docs, relative):
                append_text(notices, f"{name} {version} [{role}] | {selected} | {origin} | {label}", doc)

        rust_version = subprocess.check_output(["rustc", "--version"], encoding="utf-8").split()[1]
        rust_origin = f"https://github.com/rust-lang/rust/tree/{rust_version}"
        append_template(notices, bank, f"Rust standard library {rust_version} | {rust_origin}", "MIT", "", "The Rust Project Contributors")
        append_template(notices, bank, f"Rust standard library {rust_version} | {rust_origin}", "Apache-2.0")
        append_text(notices, rust_origin, UPSTREAM / f"Rust-{rust_version}-COPYRIGHT")
        table.writerow(["Rust standard library", rust_version, "runtime", "MIT OR Apache-2.0",
                        rust_origin, "MIT.txt, Apache-2.0.txt, COPYRIGHT"])
        chromium = UPSTREAM / "AccessKit-LICENSE.chromium"
        append_text(notices, "AccessKit Chromium-derived source and notice", chromium)
        table.writerow(["Chromium code in AccessKit", "f302622", "runtime", "BSD-3-Clause",
                        "https://github.com/AccessKit/accesskit/blob/f3026222559c7f5f46d8f25cb7404de68eb149f0/LICENSE.chromium",
                        chromium.name])
        append_text(notices, "WiX 7.0.0 standard MSI UI | Copyright (c) .NET Foundation and contributors.",
                    bank / "MS-RL.txt")
        table.writerow(["WiX standard MSI UI", "7.0.0", "MSI only", "MS-RL",
                        "https://github.com/wixtoolset/wix/tree/v7.0.0", "MS-RL.txt"])
    if missing:
        raise RuntimeError(f"Crates without an upstream notice: {missing}")
    print(f"Collected {len(records)} Windows crates, including {sum((p['name'], p['version']) in runtime for p in records)} runtime crates.")


if __name__ == "__main__":
    main()
