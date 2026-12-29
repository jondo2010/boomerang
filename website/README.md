# Boomerang website

The Pages workflow publishes the homepage at [boom.erang.rs](https://boom.erang.rs/) and the [book](https://boom.erang.rs/book/) under `/book/`.
It deploys one artifact after a push to `main`.

## Build locally

Use Rust, Python 3.9 or later and mdBook 0.5.
Install [Zola 0.23.6](https://github.com/getzola/zola/releases/tag/v0.23.6) on your PATH.
Install the diagram tools once.

```sh
cargo install mdbook-lini --version 0.5.7 --locked
cargo install lini --version 1.2.0 --locked
```

Run these commands from the repository root.

```sh
mdbook build book
mdbook test book
python3 website/build.py
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/pages
```

Open [the homepage](http://127.0.0.1:8000/).
Check [the book](http://127.0.0.1:8000/book/) and its search field.
The build replaces the generated `target/pages/` directory each time.

## Preview just the homepage

After the first full build, run these commands from the repository root.

```sh
cd website
zola serve --extra-watch-path examples
```

Open [the Zola preview](http://127.0.0.1:1111/).
Zola reloads the page when you edit the templates, content or Sass.
Rerun the full build after changes to Lini sources.
Use the full site on port 8000 to check book links and redirects.

## Edit the page

- Edit `content/_index.md` for the introduction and deployment examples.
- Edit `templates/index.html` for the homepage layout and remaining sections.
- Edit `templates/base.html` for shared navigation and `sass/orbit.scss` for styling.
- Use the diagram component from `templates/figures.html` to supply an image name and alternative text.
- Edit `examples/motor.rs` for the Rust listing. Zola loads the file and highlights its Rust syntax.
- Edit the homepage diagrams under `diagrams/`. The build generates SVGs in `static/diagrams/`.
- Keep `{{orbit}}` inside each diagram stylesheet. The build inserts the [shared Lini rules](../boomerang_builder/src/compiler/diagram/orbit.style) there.
- Run `python3 website/build.py` to check all diagrams with strict validation.
- Keep the boomerang logo in `static/boomerang.svg`.
- The book uses its own Lini fences. Its quickstart illustrates a different application.

Inspect the diagrams at phone and desktop widths. Check the speed reading at the 251 ms tick in both the timeline and federation diagram.

## Check old links

The build creates a redirect page for each former chapter URL.
The [old quickstart](http://127.0.0.1:8000/quickstart.html?source=old#run-the-application) must reach `/book/quickstart.html?source=old#run-the-application`.
The [replay alias](http://127.0.0.1:8000/replay.html) must reach `/book/diagnostics.html`.
With JavaScript disabled, each redirect page offers a chapter link.
The homepage and its diagrams work without JavaScript.
