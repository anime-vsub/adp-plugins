# adp-plugins

Official ani_dub plugin repository — a monorepo of source plugins, each
scaffolded with the [`adp` CLI](../adp-sdk) and published as a `.adp` package in
`public/`.

## Repository layout

```text
sources/<id>/   Plugin crate (Cargo metadata, src/, tests/, examples/, ...)
public/         Built .adp packages and generated index.json
```

## Adding a plugin

Initialize a new source crate with the SDK CLI, then implement it:

```bash
../adp-sdk/target/debug/adp init sources/<id> \
  --id <id> --name "Display Name" --language vi \
  --homepage https://example.com
```

## Building and publishing the repository

```bash
# Native unit/fixture tests
(cd sources/asup && cargo test)

# Package a plugin into public/
../adp-sdk/target/debug/adp package sources/asup --out ../../public/asup.adp
../adp-sdk/target/debug/adp verify public/asup.adp

# Package metadata comes from [package.metadata.adp] in Cargo.toml; the
# generated manifest.json is gitignored.

# Regenerate the repository index served to the app
../adp-sdk/target/debug/adp repo index public --out public/index.json \
  --base-url https://raw.githubusercontent.com/anime-vsub/adp-plugins/main/public
```

The app installs this repository from
`https://raw.githubusercontent.com/anime-vsub/adp-plugins/main/public/index.json`.

## Sources

- **Asupnimer (`asup`)** — `asup.autos` (vietsub / thuyết minh)
