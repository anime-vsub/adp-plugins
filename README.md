# adp-plugins

ani_dub plugin repository. Each source lives in `sources/<id>` and every
published package is built into `public/` (served from the `gh-pages` branch).

## Layout

```text
sources/<id>/   Plugin source (Cargo.toml metadata + main.wasm / main.rhai)
public/         Built .adp packages and generated index.json
```

## Add a plugin

```bash
adp repo add my-source --id my-source --name "My Source" --language vi
# Wasm plugin (default): Cargo.toml depends on the published GitHub SDK.
adp repo add my-rhai --id my-rhai --format text
adp repo add my-ast  --id my-ast  --format ast
adp repo add my-grain --id my-grain --format bytecode
```

Rhai formats are configured in `[package.metadata.adp]` in `Cargo.toml`:
`format = "text"`, `format = "ast"` or `format = "bytecode"`. Rhai is never
compiled to WebAssembly; `text` packages `main.rhai`, `ast` packages `main.ast`
and `bytecode` packages `main.grain`.

## Build and publish

```bash
adp repo list
adp repo check
adp repo build --base-url https://raw.githubusercontent.com/<owner>/<repo>/gh-pages
```

GitHub Actions runs the same build on pushes to `main` and force-publishes only
`public/` to the `gh-pages` branch. Generated packages and index files are never
committed to `main`. The app installs this repository from:

```text
https://raw.githubusercontent.com/<owner>/<repo>/gh-pages/index.json
```
