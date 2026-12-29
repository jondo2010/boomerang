"""Assemble the homepage and a prebuilt mdBook into one GitHub Pages artifact."""

import shutil
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import quote

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent


def render_homepage(output: Path) -> None:
    diagrams = SITE / "static/diagrams"
    diagrams.mkdir(parents=True, exist_ok=True)
    style = (ROOT / "boomerang_builder/src/compiler/diagram/orbit.style").read_text(encoding="utf-8")
    for source in sorted((SITE / "diagrams").glob("*.lini")):
        svg = diagrams / source.with_suffix(".svg").name
        diagram = source.read_text(encoding="utf-8").replace("{{orbit}}", style)
        subprocess.run(
            ["lini", "--strict", "--static", "-", "-o", svg],
            input=diagram, encoding="utf-8", check=True,
        )

    subprocess.run(["zola", "build", "--output-dir", output], cwd=SITE, check=True)


def legacy_routes(output: Path) -> None:
    """Preserve existing chapter bookmarks when the book moves below /book/."""
    book = output / "book"
    template = (SITE / "redirect.html").read_text(encoding="utf-8")
    shutil.copyfile(SITE / "redirect.js", output / "redirect.js")
    for page in book.rglob("*.html"):
        path = page.relative_to(book)
        if str(path) in ("index.html", "404.html"):
            continue
        # Skip the intermediate mdBook redirect to preserve the original query.
        target = Path("diagnostics.html") if str(path) == "replay.html" else path
        if not (book / target).is_file():
            raise FileNotFoundError(book / target)
        destination = "/book/" + quote(target.as_posix())
        route = output / path
        route.parent.mkdir(parents=True, exist_ok=True)
        with route.open("x", encoding="utf-8") as stream:
            stream.write(template.replace("{{destination}}", destination))


def assemble(book: Path, output: Path) -> None:
    """Stage a complete site before replacing the generated output directory."""
    if not (book / "index.html").is_file():
        raise FileNotFoundError("Run 'mdbook build book' before building the homepage.")
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent) as temp:
        stage = Path(temp) / "site"
        render_homepage(stage)
        shutil.copytree(book, stage / "book")
        shutil.copyfile(book / "404.html", stage / "404.html")
        legacy_routes(stage)
        if output.exists():
            output.rename(Path(temp) / "previous")
        stage.rename(output)


if __name__ == "__main__":
    assemble(ROOT / "book/book", ROOT / "target/pages")
