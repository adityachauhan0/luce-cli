#!/usr/bin/env python3
"""Writes the licences of everything built into luce, each text once: tools/licences.py > THIRD-PARTY.txt"""
import json
import pathlib
import subprocess
import sys

host = next(line.split()[1] for line in subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True).stdout.splitlines() if line.startswith("host"))
meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", host], capture_output=True, text=True, check=True).stdout)
packages = {package["id"]: package for package in meta["packages"]}
nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}

# What the program is built from, not what only its tests and build scripts use.
wanted, todo = set(), [id for id in meta["workspace_members"] if packages[id]["name"] == "luce-cli"]
while todo:
    id = todo.pop()
    if id not in wanted:
        wanted.add(id)
        todo += [dep["pkg"] for dep in nodes[id]["deps"] if any(kind["kind"] is None for kind in dep["dep_kinds"])]

texts, bare = {}, []
for id in sorted(wanted, key=lambda id: packages[id]["name"]):
    package = packages[id]
    if package["source"] is None:
        continue
    name = f"{package['name']} {package['version']}"
    folder = pathlib.Path(package["manifest_path"]).parent
    files = [file for file in sorted(folder.iterdir()) if file.is_file() and file.name.lower().startswith(("license", "licence", "copying", "notice", "unlicense", "copyright"))]
    for file in files:
        texts.setdefault(file.read_text(errors="replace").strip(), []).append(name)
    if not files:
        bare.append(f"{name}: {package['license']}, {package['repository']}")

print("luce is built with the work of many people. Thank you. These are their licences.\n")
print("ONNX Runtime, by Microsoft, is built in too: MIT, https://github.com/microsoft/onnxruntime\n")
print("These give their licence by name:\n\n  " + "\n  ".join(bare))
for text, names in sorted(texts.items(), key=lambda pair: pair[1]):
    print(f"\n{'=' * 80}\n{', '.join(dict.fromkeys(names))}\n{'-' * 80}\n{text}")
print(len(texts), "texts,", len(bare), "by name", file=sys.stderr)
