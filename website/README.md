# Boomerang website

The Pages workflow publishes the [homepage](https://boom.erang.rs/), [examples](https://boom.erang.rs/examples/) and [book](https://boom.erang.rs/book/).
It deploys one artifact after a push to `main`.

## Build locally

Use Rust, Git, Python 3.9 or later and mdBook 0.5.
For Python 3.9 or 3.10, install `tomli` in your Python environment with `python3 -m pip install tomli`.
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

## Publish an example

1. Choose a standalone Cargo example in `boomerang/examples/<name>.rs`.
2. Add a leading `//!` Markdown block. Use [hierarchy](../boomerang/examples/hierarchy.rs) as a model.
   Start with a level-one title and a blank line. The first paragraph supplies the list summary.
   Explain how the example works and what readers can expect. Use ordinary Markdown links.
3. Add an entry in [examples.toml](examples.toml) at the desired list position.
   Select at least one concept from the vocabulary. For example,

   ```toml
   [[example]]
   name = "hierarchy"
   concepts = ["children", "ports", "connections", "fan-out"]
   ```

4. Run `python3 website/build.py` from the workspace root.
5. Check the [list](http://127.0.0.1:8000/examples/) and the [filtered list](http://127.0.0.1:8000/examples/?concept=fan-out).
6. Open the example page. Check the explanation, diagram, run command and highlighted source.

Only list examples that support `--reaction-graph`. The build invokes each selected executable.
Export compiles the topology without scheduling reactions. Keep external work inside the execution callback.
The default layout is `auto`. Set `layout = "expanded"` or `layout = "panels"` for a different single-file layout.
The build stages pages and diagrams in a temporary directory. GitHub source links use the current Git revision.

## Preview just the homepage

After the first full build, run these commands from the repository root.

```sh
cd website
zola serve --extra-watch-path generated
```

Open [the Zola preview](http://127.0.0.1:1111/).
Zola reloads the page when you edit the templates, content or Sass.
Rerun the full build after changes to the motor controller or Lini sources.
Use the full site on port 8000 to check generated examples, book links and redirects.

## Edit the page

- Edit `content/_index.md` for the introduction and deployment examples.
- Edit `templates/index.html` for the homepage layout and remaining sections.
- Edit `templates/base.html` for shared navigation and `sass/orbit.scss` for styling.
- Use the diagram component from `templates/figures.html` to supply an image name and alternative text.
- Edit [motor.rs](../boomerang/examples/motor.rs) for the [homepage controller](http://127.0.0.1:8000/#motor).
  The homepage displays the code between the `controller` anchors.
  The build runs the `motor` Cargo example to export the diagram.
  The controller stays separate from the published examples list.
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
