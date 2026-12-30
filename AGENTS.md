# Agent Guide - ani_dub plugin repository

## Layout

- `sources/<id>/`: one plugin per directory. Metadata lives in
  `[package.metadata.adp]` inside `Cargo.toml`.
- `public/`: generated `.adp` packages and `index.json`. Do not commit generated
  build output to the main branch; CI publishes it to `gh-pages`.

## Conventions

- Wasm plugins depend on the published GitHub SDK:
  `sdk = { git = "https://github.com/anime-vsub/adp_plugin_sdk", branch = "main" }`
  and the matching `api` dependency. Use `--sdk-path` only for local SDK work.
- Use the `serde_json` and `derive` combination to encode/decode JSON via `struct` declarations.
- If the plugin code becomes too long, split it into multiple files rather than keeping everything in a single file.
- `get_filters`, `get_listings` is a dynamic function, meaning it can utilize the Request object to determine the returned list, rather than relying on a static declaration.
- Rust plugins always build to wasm, so they omit `format` in
  `[package.metadata.adp]`. Rhai plugins use `format = "text" | "ast" | "bytecode"`;
  Rhai cannot be compiled to wasm.
- Package metadata lives only in `Cargo.toml`: required keys in
  `[package.metadata.adp]` are `id`, `name`, `languages` and `nsfw`; optional
  keys are `format`, `entry`, `version`, `homepage`, `description`, `license`,
  `author`, `settings` and `login_url`. Unknown keys are rejected.
- Do not implement `meta()` in `lib.rs`; the host reads metadata from the
  generated `manifest.json`, so a guest `meta()` is ignored. Importing and
  declaring `id`/`name`/version twice causes drift and has no effect.
- Entry names are `main.wasm`, `main.rhai`, `main.ast` or `main.grain`.
- Rhai modules are sibling `.rhai` files imported with `import "lib.rhai" as lib;`.

## Commands

```bash
adp repo list
adp repo add <id> --id <id> --name "Display Name" --language vi --format wasm|text|ast|bytecode
adp repo check
adp repo build --base-url <published-public-url>
adp repo index public --out public/index.json --base-url <published-public-url>
```

CI (`.github/workflows/build.yml`) checks formatting, clippy, tests, plugin
sources, builds every source and pushes `public/` to the `gh-pages` branch;
never commit generated output back to `main`.
