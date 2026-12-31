# Bàjāng GPUI

A native desktop trading study and practice journal app built in **Rust** with **GPUI** (`0.3.0`), restarted cleanly from the `bajang-replay` web pilot.

## Status

| Slice | Scope | Status |
| --- | --- | --- |
| **Slice 0** | Cargo workspace + native Wayland GPUI window (`800×600`) | Merged (`main`) |
| **Slice 1** | `bajang-core` domain parity (`SPEC.md`, IB12 studies, R-value validation, atomic JSON journal store, 24/24 tests, Codex approved) | Merged (`main`) |
| **Slice 2** | Study Example & Practice Journal GPUI screens | In progress |

## Prerequisites

- **Rust** stable toolchain (`rustc 1.98.1` verified; `rustup` recommended)
- **Linux desktop:** **Wayland** is enabled by default (`gpui_platform` `features = ["wayland"]`).
  - *Optional X11 support:* install `libxkbcommon-x11-dev` and add `"x11"` to `gpui_platform` features in `crates/bajang-ui/Cargo.toml`.
- **Vendored patches:** `vendor/` includes minimal patches to `gpui 0.3.0`, `gpui-macros 0.3.0`, and `gpui_platform_linux 0.3.0` so the workspace compiles on stable `rustc 1.98.1` (replacing unstable `str::trim_prefix` and `std::mem::DropGuard`). No nightly toolchain is required.

## Quick Start

```bash
git clone https://github.com/theAfricanQuant/bajang-gpui.git
cd bajang-gpui

# Run the domain parity & storage safety tests (24 tests)
cargo test -p bajang-core

# Build and launch the native GPUI desktop window
cargo run -p bajang-ui
```

> **Note on first run:** Slice 0–1 on `main` opens the minimal dark **Bajang** shell window while Slice 2 wires in the Study Example and Practice Journal screens.

## Quick Start for Contributors / Running Standalone

No API keys are required for Manual Chart, News Wire, 24h Dial, ECO Calendar, Dukascopy/Fortress local Parquet, or Yahoo Finance (equities, futures, indices, crypto).

```bash
# Point Bajang at your local Fortress/Dukascopy *_m5.parquet directory
export BAJANG_DATA_DIR=/path/to/parquet_dir

# Optional: override the bajang-quant sidecar binary path
export BAJANG_QUANT_BIN=/path/to/bajang-quant

cargo run -p bajang-ui
```

All `*_m5.parquet` files placed in `BAJANG_DATA_DIR` are discovered automatically in Manual Chart, IB, and VB (while Gold Box remains `XAUUSD`-only). Yahoo Finance is strictly restricted to non-FX/Gold/CFD tickers (`Equity`, `Future`, `Index`, `Crypto`).

## Project Structure

```text
bajang-gpui/
├── SPEC.md                 # bajang-core domain contract (math, validation, storage)
├── Cargo.toml              # Workspace config + [patch.crates-io] for stable Rust
├── crates/
│   ├── bajang-core/        # Pure Rust engine (no UI dependencies)
│   │   └── src/
│   │       ├── studies.rs      # IB12 math, summary stats, August London/NY & June fixtures
│   │       ├── validation.rs   # R-value parsing/formatting, draft validation, journal stats
│   │       └── storage.rs      # Crash-safe atomic JSON journal store
│   └── bajang-ui/          # Native GPUI desktop app (Wayland)
└── vendor/                 # Minimal stable-Rust patches for gpui 0.3.0 crates
```

## Working & Contributing (PR Workflow)

All changes go through pull requests — no direct pushes to `main`:

1. Create a feature branch off `main`.
2. Verify changes locally:
   ```bash
   cargo test -p bajang-core
   cargo build -p bajang-ui
   ```
3. Open a PR against `main`.
4. Run an independent cross-model review before merging.
5. Merge only after owner approval.

## Data Storage

The journal store (`bajang_core::storage::FileBackend`) writes atomically using a unique sibling temp file, `sync_all`, read-back verification, and rename — and refuses to silently wipe corrupt or whitespace-only files.
