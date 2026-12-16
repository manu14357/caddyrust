# caddyrust

The DWG and DXF library behind UniView's CAD viewer: it reads a drawing and
compiles model space or a layout into lines, fills and text to draw. Pure Rust,
built to WebAssembly through `../cad-engine`.

caddyrust is based on an existing open-source library and changed to open
drawings faster; `git log` lists every change. Please report problems to
[UniView](https://github.com/manu14357/uniview/issues).

## Benchmarks

Measured on 16 December 2026 on an Intel Core i7-13620H with Windows 11, over 60
production DWG files from 0.02 to 84 MB, AutoCAD 2000 to 2018 formats. The files
are private, so they are not part of this repository.

### Library

Native release build, one thread, best of several runs; milliseconds. "Previous"
is the first version in this repository (commit `87f6c85`), "improved" the
current one. Reading is the whole DWG file; compiling is model space.

| File size | Drawings | Read, median: previous → improved | Compile, median: previous → improved | Both, sum over the drawings |
| --- | ---: | ---: | ---: | ---: |
| under 0.25 MB | 17 | 5.1 → 4.7 | 7.7 → 4.9 | 186 → 141 |
| 0.25 to 1 MB | 28 | 6.9 → 6.2 | 4.2 → 2.5 | 630 → 308 |
| 1 to 5 MB | 9 | 50.8 → 46.5 | 23.8 → 19.7 | 9,637 → 1,200 |
| 5 to 25 MB | 5 | 268.7 → 231.9 | 395.2 → 191.4 | 3,181 → 1,838 |
| over 25 MB | 1 | 511.1 → 480.9 | model space is empty | 511 → 481 |
| **All** | **60** | | | **14,145 → 3,968 (3.6×)** |

In all, reading is 1.2 times as fast (3,181 → 2,637 ms) and compiling 8.2 times
(10,964 → 1,331 ms). Most of the compile time saved is in drawings with 3D
solids, which no longer have their faces meshed when only their edges are
drawn; for a drawing without solids expect up to about twice the speed.

Both versions compile for a 2D viewer. The improved one uses two options that
the previous one did not have: `DwgReadOptions::display()`, which skips data only
needed to save the file again, and `CompileOptions::curves: false`, which leaves
out exact curves next to the polylines.

To run it on your own drawings:

```bash
cargo run --release --no-default-features --features render --example open_bench -- <file or folder>
```

### In the browser

From picking a file to seeing it in UniView, in Chromium with a GPU, with the
page open for 1.5 seconds before the file is picked. This also counts changes
in UniView itself: the engine now loads and warms up before a file is picked.

| Drawing | First file: previous → improved | Later files: previous → improved |
| --- | ---: | ---: |
| 0.1 to 0.7 MB (8 drawings) | 264–334 → 57–86 ms | 59–110 → 41–68 ms |
| 1 MB | 441 → 139 ms | 163 → 112 ms |
| 3 MB, 3D solids | 7.1 → 0.25 s | 6.6 → 0.14 s |
| 20 MB | 2.7 → 1.1 s | 1.7 → 1.0 s |
| 84 MB, one large sheet | 28.6 → 2.1 s | 31.5 → 2.5 s |

Files up to 3 MB are medians of three runs; the two largest were run once.

## Licence

Mozilla Public License 2.0: see [LICENSE](LICENSE).
Third-party code it contains is listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). The rest of UniView is MIT.
