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
- Rust plugins always build to wasm, so they omit `format` in
  `[package.metadata.adp]`. Rhai plugins use `format = "text" | "ast" | "bytecode"`;
  Rhai cannot be compiled to wasm.
- Keep `[package.metadata.adp]` terse: `format`, `id`, `name`, `languages`,
  `nsfw`, `homepage`/`version` where needed.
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
