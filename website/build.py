"""Build the Orbit homepage from its Rust and Lini sources."""

import re
import shutil
import subprocess
from html import escape
from pathlib import Path

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent


def motor_listing() -> str:
    """Colour the three signals and Rust keywords without changing the sample."""
    source = (SITE / "motor.rs").read_text(encoding="utf-8")
    signals = {"speed", "tick", "torque"}

    def highlight(match):
        word = match.group()
        style = word if word in signals else "kw"
        return f'<span class="{style}">{word}</span>'

    return re.sub(
        r"\b(speed|tick|torque|use|struct|impl|fn|mut|if|let|Self)\b",
        highlight,
        escape(source),
    )


def render_homepage(output: Path) -> None:
    diagrams = output / "diagrams"
    diagrams.mkdir(parents=True, exist_ok=True)
    for source in sorted((SITE / "diagrams").glob("*.lini")):
        svg = diagrams / source.with_suffix(".svg").name
        subprocess.run(["lini", "--strict", "--static", source, "-o", svg], check=True)

    for asset in ("orbit.css", "boomerang.svg"):
        shutil.copyfile(SITE / asset, output / asset)
    template = (SITE / "index.html").read_text(encoding="utf-8")
    page = template.replace("{{motor}}", motor_listing())
    (output / "index.html").write_text(page, encoding="utf-8")


if __name__ == "__main__":
    render_homepage(ROOT / "target/pages")
