# Image2cnc

**An open-source, pure-Rust raster-to-vector tracing, CNC/CAD vector preparation, and vector illustration studio.**

**Developer:** Fs Ferdows ([fsferdows@icloud.com](mailto:fsferdows@icloud.com))  
**License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) (built on [VectorCraft](https://github.com/storytold/vectorcraft))

---

## Overview

**Image2cnc** transforms raster artwork, sketches, logos, and architectural/decorative designs into clean, editable, CNC- and CAD-ready vector geometry. Built in pure Rust on top of the [VectorCraft](https://github.com/storytold/vectorcraft) engine, it combines sub-pixel raster-to-vector tracing, layer-by-layer component separation, precision Bézier curve cutting and node editing, multi-format CAD/vector interchange (DXF, HP-GL/2, SVG, PDF, EPS, `.ai`), multithreaded CPU rendering, and an automation-ready CLI and MCP server.

It targets desktop platforms (macOS, Windows, Linux, FreeBSD) via `eframe`/`wgpu` and the browser via WebAssembly (WebGPU / WebGL2).

---

## Key Capabilities

### 1. High-Precision Raster-to-Vector Image Trace (`crates/trace`)
- **Four Tracing Modes:**
  - **Black and White:** Luminance-threshold vectorization for silhouettes, line art, and carvings.
  - **Grayscale:** 1-D k-means over luminance histograms (`2–256` levels).
  - **Color:** Oklab-aware palette reduction supporting **Limited**, **Full Tone**, **Automatic** (with rare salient color preservation), and **Document Library** swatch matching.
  - **Flat Logo (`Mode::Logo`):** Sub-pixel coverage unmixing (`logo/unmix.rs`), sharp corner restoration (`logo/restore.rs`), least-squares Schneider cubic Bézier fitting (`logo/bezier.rs`), and line/circle snapping.
- **Clean Vector Output:**
  - Sub-pixel crack positioning (`subpixel.rs`) so shared boundaries between adjacent regions fit the exact same curve.
  - Connected-region noise/speck merging (`denoise`) and collapsed-loop minimal-segment preservation (`fit.rs`) to avoid node bloat or dropped shapes.
  - **Method (`Abutting` / `Overlapping`):** Choose shared abutting edges (with optional `Seam Fills` clip groups) or stacked overlapping regions.
  - **Centerline Strokes & Fills:** Trace thin features as centerline strokes (`centerline.rs`), filled shapes, or both.
  - **Gradients, Geometric Shapes & Filtering:** Automatic linear gradient detection (`gradient.rs`), circle/ellipse/rectangle/polygon detection (`shapes.rs`), `ignoreWhite` / `ignoreColor` / `ignoreBackground`, `keepColors`, and `autoGrouping`.

### 2. Layer-by-Layer Trace Expansion (`crates/engine/src/cmd/buildcmds/trace.rs`)
- `imageTrace.expand` and `imageTrace.makeAndExpand` support `layers: true | "components" | "colors"` (and `byColor`), converting a traced group into an `Image Trace` parent layer containing:
  - Individual component sublayers (or paint-order color sublayers when `layers: "colors"` or component count exceeds `MAX_DIRECT_COMPONENT_LAYERS`).
  - Preserved `Seam Fills` and `Auto Grouping` sublayer hierarchies.
- Enables single-click canvas selection, rigid piece translation without geometry distortion, and single-step undo back to the live trace group.

### 3. CNC/CAD Interchange & Vector Editing (`crates/cad`, `crates/pathops`, `crates/tools`)
- **CAD Export & Import (`crates/cad`):**
  - **DXF (`R12` – `R2018`):** Exports layers (preserving visibility/lock/print flags), polylines, cubic splines, outlines/hatches, text/glyphs, and linked images with `$INSUNITS` mapping (`Inches`, `Feet`, `Millimeters`, `Centimeters`, `Meters`, `Yards`). Imports ASCII and binary DXF drawings.
  - **HP-GL/2 (`cad::hpgl`):** Plotter file import and export.
- **Path Operations & Cutting Workflows (`crates/pathops`, `crates/tools/src/draw2.rs`):**
  - Exact curve-preserving booleans (`linesweeper`), Pathfinder, Shape Builder, Offset Path, Outline Stroke, Simplify, Smooth, Average, and Join.
  - Multi-subpath release (`object.compoundPath.release`) to split complex imported designs into independent editable objects.
  - Interactive and command-driven cutting and node editing: Knife (`path.knife`), Line Cut (`path.lineCut`), Scissors, Pen, Curvature, and Anchor insertion/manipulation (`path.insertAnchor`).

### 4. Multi-Format Document Support
- **Native Format:** Versioned compressed `.vectorcraft` JSON envelope (`crates/format`) with unlimited structural-sharing undo/redo.
- **Vector & Design Formats:** SVG / SVGZ (`crates/svg`), PDF / PDF/X / PDF-compatible `.ai` and legacy version 7 `.ai` (`crates/pdf`), EPS / PostScript (`crates/eps`), EMF / WMF (`crates/metafile`), Affinity `.af` / `.afdesign` / `.afpub` / `.afphoto` (`crates/affinity`), and PSD / PSB.
- **Raster Formats:** PNG, JPEG, WebP, GIF, TIFF, BMP, and JPEG XL (`jxl-oxide`).

### 5. Rendering, Responsive UI & Automation
- **Multithreaded Rendering (`crates/render`):** CPU rasterization via `vello_cpu` off the UI thread with object/effect caching, composited via `wgpu` (Metal, DX12, Vulkan/GL on desktop; WebGPU/WebGL2 in browser).
- **Responsive Workspace (`crates/ui-egui/src/responsive.rs`, `panel_docking.rs`):** Adapts across `Desktop` (`>= 1024 pt`), `Tablet` (`600..1024 pt`), and `Mobile` (`< 600 pt`) viewport tiers with auto-collapsing docks and viewport-clamped floating panels/dialogs, plus 20+ UI localization catalogs (`crates/ui-egui/src/i18n/`).
- **CLI & MCP Automation (`apps/vectorcraft-cli`, `crates/mcp`):**
  - Live desktop JSON-lines control channel (`--control 7979`).
  - Model Context Protocol server over stdio (`vectorcraft-cli mcp`) with optional `--automation-read-root` / `--automation-write-root` path sandboxing.
  - Headless batch commands (`run`, `convert`, `info`, `thumbnail`, `bench`, `perf`, `commands`).
- **Sandboxed Plug-ins & 3D (`crates/plugins`, `crates/three-d`, `crates/effects`):** `wasmi` WebAssembly plug-in host, 3D Revolve & shading, and live raster/vector effects.

---

## Workspace Architecture

The repository is a Rust workspace (`edition = "2024"`, `rust-version = "1.95"`) organized into layered crates (`cargo xtask layers` enforces dependency boundaries):

| Layer | Workspace Members | Responsibility |
|---|---|---|
| **L0** | `crates/geom`, `crates/color`, `crates/affinity` | Bézier curves & affine geometry (`kurbo`), color spaces & ICC conversion, Affinity document reader |
| **L1** | `crates/doc` | Immutable structurally-shared document model (artboards, layers, paths, text, symbols) |
| **L2** | `crates/pathops`, `crates/brush`, `crates/trace`, `crates/text`, `crates/effects`, `crates/plugins`, `crates/three-d` | Curve booleans & offsets, brushes, raster-to-vector tracer, text shaping (`skrifa`/`harfrust`), live effects, WASM plugins (`wasmi`), 3D revolve |
| **L3** | `crates/render`, `crates/svg`, `crates/pdf`, `crates/format`, `crates/eps`, `crates/cad`, `crates/metafile` | `vello_cpu` renderer and file-format codecs (SVG, PDF, `.vectorcraft`, EPS/PS, DXF & HP-GL/2, EMF/WMF) |
| **L4** | `crates/tools` | Interactive tool state machines (Pen, Curvature, Anchor, Knife, Line Cut, Scissors, Smart Guides) |
| **L5** | `crates/engine` | Session state, undo/redo history, command registry, file I/O, panic recovery guard |
| **L6** | `crates/ui-egui`, `crates/mcp` | `egui` UI frontend (panels, menus, canvas, i18n) and JSON-RPC stdio MCP server |
| **L7** | `apps/vectorcraft`, `apps/vectorcraft-cli`, `apps/vectorcraft-web`, `apps/vectorcraft-plugin-worker`, `apps/vectorcraft-thumbnail-handler`, `xtask` | Desktop app, CLI & automation runner, WebAssembly/Trunk app, plugin worker, OS thumbnail handler, workspace tooling |
| **Support** | `crates/apischema`, `crates/js`, `crates/scriptcheck`, `crates/testkit` | API schemas, ES5 script interpreter/validator, and test fixtures/invariants |

---

## Getting Started

### Prerequisites
- **Rust toolchain:** `rustc` / `cargo` **1.95** or newer (required by `Cargo.toml` and workspace dependencies).
- **Web build (optional):** [`trunk`](https://trunkrs.dev/) and the `wasm32-unknown-unknown` target for `apps/vectorcraft-web`.

### Build & Run

```sh
# Run the desktop application
cargo run --release -p vectorcraft

# Open an example document directly
cargo run --release -p vectorcraft -- examples/dusk-poster.vectorcraft

# Run with the JSON control channel enabled
cargo run --release -p vectorcraft -- --control 7979

# Start the MCP server (stdio)
cargo run --release -p vectorcraft-cli -- mcp

# Run headless batch commands or convert files (e.g., to DXF, SVG, PDF, PNG)
cargo run --release -p vectorcraft-cli -- run --in examples/ribbons.vectorcraft --export out.pdf
cargo run --release -p vectorcraft-cli -- convert input.svg output.dxf
cargo run --release -p vectorcraft-cli -- info examples/neon-drive.vectorcraft
cargo run --release -p vectorcraft-cli -- bench examples/neon-drive.vectorcraft

# Build macOS app bundle (dist/VectorCraft.app)
cargo xtask bundle

# Build the WebAssembly web app (dist/web)
cd apps/vectorcraft-web && trunk build --release
```

### Tests & Verification

```sh
# Run Image Trace layer expansion & trace/cut/edit workflow tests
cargo test -p vectorcraft-engine --test image_trace_layers --test trace_cut_edit_workflow

# Run full workspace tests
cargo xtask test

# Check crate dependency layering
cargo xtask layers

# Run full CI suite (fmt, clippy, tests, doctests, layers, wasm, etc.)
cargo xtask ci
```

---

## Repository Contents & Documentation

- [`docs/architecture.md`](docs/architecture.md) — Crate layering, command model, rendering, and agent control overview
- [`docs/image-trace-adjustments.md`](docs/image-trace-adjustments.md) — Image Trace parameters, palettes, and layer workflows
- [`docs/image-trace-quality.md`](docs/image-trace-quality.md) — Quantitative tracing benchmarks and edge/color heuristics
- [`docs/mcp.md`](docs/mcp.md) & [`docs/control-protocol.md`](docs/control-protocol.md) — MCP server and JSON control protocol
- [`docs/development.md`](docs/development.md) — Build options, `CRAFT_FONTS_DIR`, GPU selection, and robustness rules
- [`examples/`](examples/) — Sample `.vectorcraft` and `.svg` projects

---

## Developer & Attribution

- **Project Developer:** **Fs Ferdows** ([fsferdows@icloud.com](mailto:fsferdows@icloud.com))
- **Upstream Base:** Built on [VectorCraft](https://github.com/storytold/vectorcraft) by the ArtCraft Team and VectorCraft contributors.

## License

This project is dual-licensed under the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.

- Third-party dependency notices and bundled asset attributions are preserved in [`NOTICE`](NOTICE), [`ATTRIBUTION.md`](ATTRIBUTION.md), and [`ASSETS.md`](ASSETS.md).
- Upstream ArtCraft trademarks in [`docs/brand/`](docs/brand/LICENSE-brand.txt) are not covered by the MIT/Apache-2.0 source code license; see [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt) for trademark terms.
