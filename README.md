# caddyrust

![License: MPL 2.0](https://img.shields.io/badge/license-MPL--2.0-blue)

See [third-party notices](THIRD_PARTY_NOTICES.md) for DWG code provenance and
attribution.

A pure Rust library for reading, writing, inspecting and displaying CAD files.

caddyrust handles ASCII and binary DXF and native binary DWG, R12 through R2018+,
without an installed CAD application. It is tuned for viewers: it opens a
drawing and turns it into lines, fills and text to draw as quickly as it can,
natively or in the browser as WebAssembly.

## Why caddyrust

- **No CAD program or SDK.** DWG is a closed binary format that is usually read
  through a commercial SDK. caddyrust reads and writes it in pure Rust.
- **Works in the browser.** Built to WebAssembly, a web page can open a drawing
  without sending it to a server.
- **Fast to first view.** A read mode for display skips what a viewer does not
  need, and the display compiler does only the work that shows. See the
  [benchmarks](#benchmarks).

## Quick start

By default caddyrust includes only I/O and serialization — the smallest useful
set. Add heavier features only when you need them.

```bash
cargo add caddyrust                              # read/write DWG and DXF
cargo add caddyrust --features render            # + display compiler (no GPU)
cargo add caddyrust --features render,gpu        # + wgpu offscreen renderer
cargo add caddyrust --features all               # everything
```

```rust
use caddyrust::{DwgReader, DxfWriter};

fn main() -> caddyrust::Result<()> {
    let doc = DwgReader::from_file("input.dwg")?.read()?;
    println!("{} entities", doc.entities().count());

    DxfWriter::new(&doc).write_to_file("output.dxf")?;
    Ok(())
}
```

`DxfReader` reads DXF the same way and detects ASCII and binary input by itself.
`DwgWriter::write_to_file("output.dwg", &doc)` writes DWG.

### Display a drawing

With the `render` feature, compile model space or a layout into a scene:

```rust
use caddyrust::render::{compile, CompileOptions};
use caddyrust::{DwgReadOptions, DwgReader};

fn main() -> caddyrust::Result<()> {
    let doc = DwgReader::from_file_with_options("plan.dwg", DwgReadOptions::display())?.read()?;
    let scene = compile(&doc, &CompileOptions { curves: false, ..CompileOptions::default() });
    println!("{} lines, {} fills", scene.strokes.len(), scene.fills.len());
    Ok(())
}
```

These are the fastest settings. `DwgReadOptions::display()` leaves out data that
is only needed to save the drawing again, so do not write a document read with
it. `DxfReaderConfiguration::display()` does the same for DXF. `curves: false`
gives polylines only, without the exact curves.

## Cargo features

| Feature | Default | Adds | Extra crates |
| --- | --- | --- | ---: |
| `parallel` | **Yes** | Rayon parallelism for native DWG reading and writing | ~6 |
| `serde` | **Yes** | `Serialize` and `Deserialize` for document types | ~3 |
| `import` | No | STL, COLLADA, OBJ, glTF/GLB and FBX importers | ~4 |
| `render` | No | Display compiler (`render::compile`); needs no GPU | ~30 |
| `gpu` | No | wgpu renderer on top of the display compiler; enables `render` | ~90 |
| `export` | No | GLB export of 3D solids and meshes; enables `render` | ~3 |
| `all` | No | Shorthand for every feature above | ~100 |

Only `parallel` and `serde` are on by default, so `cargo add caddyrust` pulls
~46 crates and compiles in under a minute. The `gpu` feature alone adds ~90
crates (including wgpu, naga and the platform GPU backends) and can triple the
build time, so enable it only when you need offscreen rendering.

```toml
[dependencies]
caddyrust = { version = "0.2", features = ["render"] }
```

Without `parallel`, a drawing is read on the calling thread and Rayon is left
out. That suits a program that already reads many drawings at the same time.
WebAssembly always runs on one thread.

With `parallel`, DWG reads and writes use the current Rayon pool. To limit the
number of threads, create a pool once and run the work inside `pool.install`.

## Features

- **DXF and DWG I/O**: ASCII and binary DXF and native DWG, R12 through R2018+
- **Entities**: 48 top-level `EntityType` variants covering 2D geometry,
  annotations, dimensions, meshes, underlays, viewports, 3D solids, regions,
  bodies and surfaces
- **ACIS data**: SAT and SAB parsing and writing, topology, solid history and
  primitive builders
- **Tables and objects**: layers, linetypes, styles, dictionaries, layouts,
  materials, fields, dynamic blocks and associative data
- **Resilient reads**: optional failsafe recovery with bounded diagnostics and
  read statistics
- **Encodings**: code pages of drawings older than 2007 are handled by themselves
- **Display**: strokes, fills and glyph runs with colours, linetypes, lineweights
  and viewports; drawings without their SHX fonts use a built-in stroke font
- **Arch objects**: AEC classes are read and kept, and straight walls, doors and
  windows can be created and edited; see the
  [Arch API](src/classes/arch/API.md)

## File version support

| File code | Release | DXF | DWG |
| --- | --- | --- | --- |
| AC1009 | R11/R12 | R/W | R/W |
| AC1012 | R13 | R/W | R/W |
| AC1014 | R14 | R/W | R/W |
| AC1015 | 2000 | R/W | R/W |
| AC1018 | 2004 | R/W | R/W |
| AC1021 | 2007 | R/W | R/W |
| AC1024 | 2010 | R/W | R/W |
| AC1027 | 2013 | R/W | R/W |
| AC1032 | 2018+ | R/W | R/W |

R/W means read and write. Which entities are available depends on the file
version. By default, R11/R12 documents are written as DXF R13 or later. See the
[R11/R12 support status](src/docs/ac1009_support.md) for known limits.

## Benchmarks

Measured on 19 December 2026 on an Intel Core i7-13620H with Windows 11, over 60
production DWG files from 0.02 to 84 MB, AutoCAD 2000 to 2018 formats. The files
are private, so they are not part of this repository.

### Library

Native release build, one thread; milliseconds. Each time is the best of several
runs, and the two versions were measured in turn, twice each. Reading is the
whole DWG file; compiling is model space.

| File size | Drawings | Read, median: 0.1 → 0.2 | Compile, median: 0.1 → 0.2 | Both, sum over the drawings |
| --- | ---: | ---: | ---: | ---: |
| under 0.25 MB | 17 | 4.6 → 3.6 | 4.7 → 2.3 | 139 → 94 |
| 0.25 to 1 MB | 28 | 6.2 → 4.0 | 2.4 → 1.6 | 301 → 208 |
| 1 to 5 MB | 9 | 44.7 → 31.8 | 18.8 → 14.8 | 1,190 → 625 |
| 5 to 25 MB | 5 | 237 → 171 | 180 → 119 | 1,810 → 1,306 |
| over 25 MB | 1 | 464 → 309 | model space is empty | 464 → 309 |
| **All** | **60** | | | **3,904 → 2,542 (1.5×)** |

Version 0.1 was itself 3.6 times as fast as the first version in this
repository (commit `87f6c85`), most of that in drawings with 3D solids.

The benchmark reads with `DwgReadOptions::display()`, which skips data only
needed to save the file again, and compiles with `CompileOptions::curves: false`,
which leaves out exact curves next to the polylines.

To run it on your own drawings:

```bash
cargo run --release --no-default-features --features render --example open_bench -- <file or folder>
```

### In the browser

From picking a file to seeing it in a WebGL viewer built on caddyrust, in
Chromium with a GPU, with the page open for 1.5 seconds before the file is
picked. This also counts changes in the viewer itself: the engine now loads and
warms up before a file is picked.

| Drawing | First file: previous → improved | Later files: previous → improved |
| --- | ---: | ---: |
| 0.1 to 0.7 MB (8 drawings) | 264–334 → 57–86 ms | 59–110 → 41–68 ms |
| 1 MB | 441 → 139 ms | 163 → 112 ms |
| 3 MB, 3D solids | 7.1 → 0.25 s | 6.6 → 0.14 s |
| 20 MB | 2.7 → 1.1 s | 1.7 → 1.0 s |
| 84 MB, one large sheet | 28.6 → 2.1 s | 31.5 → 2.5 s |

Files up to 3 MB are medians of three runs; the two largest were run once.

## Development

```bash
cargo build --release --no-default-features --features render
cargo doc --open
```

For the browser, add `--target wasm32-unknown-unknown`.

```bash
cargo test --features render --test round_trip
```

This writes, reads and displays a small drawing in every version from R13 on. The unit tests
in `src/` need fixture drawings that are not part of this repository.

## License

MPL-2.0: see [LICENSE](LICENSE).
