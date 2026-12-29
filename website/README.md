# Boomerang website

The Pages workflow publishes the homepage at [boom.erang.rs](https://boom.erang.rs/) and the [book](https://boom.erang.rs/book/) under `/book/`.
It deploys one artifact after a push to `main`.

## Build locally

Use Rust, Python 3.9 or later and mdBook 0.5.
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

## Edit the page

- Edit `index.html` and `orbit.css` for content and layout.
- Edit `motor.rs` for the Rust listing. The build escapes and highlights the source.
- Edit the homepage diagrams under `diagrams/`. The build compiles each Lini file to a static SVG.
- Use `lini --check --strict website/diagrams/timeline.lini` to check a single diagram.
- Keep the boomerang logo in `boomerang.svg`.
- The book uses its own Lini fences. Its quickstart illustrates a different application.

Inspect the diagrams at phone and desktop widths. Check the speed reading at the 251 ms tick in both the timeline and federation diagram.

## Check old links

The build creates a redirect page for each former chapter URL.
The [old quickstart](http://127.0.0.1:8000/quickstart.html?source=old#run-the-application) must reach `/book/quickstart.html?source=old#run-the-application`.
The [replay alias](http://127.0.0.1:8000/replay.html) must reach `/book/diagnostics.html`.
With JavaScript disabled, each redirect page offers a chapter link.
The homepage and its diagrams work without JavaScript.
