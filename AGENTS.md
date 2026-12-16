# KOLHOZ Launcher (formerly WCraft)

Public repo. Tauri 2 desktop launcher: Svelte 5 + TypeScript UI, Rust backend. Windows and Linux.

## Layout
- `src/pages/*`, `src/lib/*` — UI; shared state in `src/lib/state.svelte.ts`, API calls in `src/lib/api.ts`.
- `src-tauri/src/<area>.rs` — one module per feature (auth, mods, skins, update, news...); commands registered in `lib.rs`.
- `src-tauri/binaries/` — horizon-launcher sidecars of the Horizon builds (`main`); the Fabric launcher bundles none.

## Commands
- UI build: `qnode node_modules/vite/bin/vite.js build`; types: `qnode node_modules/svelte-check/bin/svelte-check --tsconfig ./tsconfig.json`.
- Rust: `cd src-tauri && cargo check` (and `cargo test` if tests exist).

## Rules
- Public repo: no secrets, internal hosts or personal data in code, commits or docs.
- Releases and signing only on request.

## Git
- Base branch: `fabric-26.4`. Work on `agent/<slug>`, auto-push every verified step, merge into the base only on request (global rules).
- `horizon-26.3` is the legacy Horizon line: do not touch it.
