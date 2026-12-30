"""Generate Zola inputs from the published Cargo examples."""

import json
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path
from xml.etree import ElementTree

try:
    import tomllib
except ModuleNotFoundError:  # Python 3.9 and 3.10
    import tomli as tomllib


@dataclass
class Example:
    name: str
    concepts: list[str]
    layout: str
    title: str
    summary: str
    body: str
    source: str


def read_example(directory: Path, name: str, concepts: list[str], layout: str) -> Example:
    path = directory / f"{name}.rs"
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{name}: expected a Rust file at {path}")
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    docs = []
    for line in lines:
        if not line.startswith("//!"):
            break
        docs.append(line[3:].removeprefix(" ").rstrip("\n"))
    source = "".join(lines[len(docs):]).lstrip("\n")
    parts = re.split(r"\n[ \t]*\n+", "\n".join(docs).strip(), maxsplit=2)
    if (len(parts) != 3 or not re.fullmatch(r"# \S.*", parts[0])
            or parts[1].startswith("#") or not source.strip()):
        raise ValueError(f"{name}: expected a //! title, summary and explanation before the Rust code")
    title, summary, body = parts
    return Example(name, concepts, layout, title[2:], summary, body, source)


def collection(manifest: Path, directory: Path) -> list[Example]:
    """Validate the complete selection before passing any name to Cargo."""
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    vocabulary = data["concepts"]
    for key, label in vocabulary.items():
        if not re.fullmatch(r"[a-z][a-z0-9-]*", key) or not isinstance(label, str) or not label.strip():
            raise ValueError(f"Invalid concept {key!r}")
    examples = []
    seen = set()
    for entry in data["example"]:
        name = entry["name"]
        if not re.fullmatch(r"[a-z][a-z0-9_-]*", name) or name in seen:
            raise ValueError(f"Invalid or duplicate example {name!r}")
        seen.add(name)
        tags = entry.get("concepts")
        if not isinstance(tags, list) or not tags or len(tags) != len(set(tags)):
            raise ValueError(f"{name}: specify distinct concepts")
        for tag in tags:
            if tag not in vocabulary:
                raise ValueError(f"{name}: unknown concept {tag!r}")
        layout = entry.get("layout", "auto")
        if layout not in ("auto", "expanded", "panels"):
            raise ValueError(f"{name}: unsupported layout {layout!r}")
        examples.append(read_example(directory, name, tags, layout))
    if not examples:
        raise ValueError("Select at least one example")
    return examples


def build_examples(root: Path, names: list[str]) -> dict[str, Path]:
    # Ask Cargo for the executable paths so custom target directories also work.
    command = ["cargo", "build", "-p", "boomerang", "--message-format=json-render-diagnostics"]
    for name in names:
        command.extend(["--example", name])
    output = subprocess.check_output(command, cwd=root, text=True)
    binaries = {}
    for line in output.splitlines():
        event = json.loads(line)
        if event["reason"] == "compiler-artifact" and event["executable"]:
            if "example" in event["target"]["kind"]:
                binaries[event["target"]["name"]] = Path(event["executable"])
    return binaries


def render_graph(root: Path, binary: Path, graph: Path, svg: Path, layout: str = "auto") -> None:
    subprocess.run([binary, "--reaction-graph", graph,
                    "--reaction-graph-layout", layout], cwd=root, check=True)
    subprocess.run(["lini", "--strict", "--static", graph, "-o", svg], check=True)


def generate(root: Path, site: Path, examples: list[Example], binaries: dict[str, Path]) -> None:
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    pages = site / "content/examples"
    assets = site / "static/examples"
    assets.mkdir()
    for weight, example in enumerate(examples):
        name = example.name
        graph = assets / f"{name}.lini"
        svg = assets / f"{name}.svg"
        render_graph(root, binaries[name], graph, svg, example.layout)
        _, _, width, height = map(float, ElementTree.parse(svg).getroot().get("viewBox").split())
        (site / "generated" / f"{name}.rs").write_text(example.source, encoding="utf-8")
        page = f'''+++
title = {json.dumps(example.title)}
description = {json.dumps(example.summary)}
path = "examples/{name}"
weight = {weight}
[extra]
name = "{name}"
concepts = {json.dumps(example.concepts)}
revision = "{revision}"
ratio = {width / height:.4f}
+++
{example.body}
'''
        (pages / f"{name}.md").write_text(page, encoding="utf-8")
