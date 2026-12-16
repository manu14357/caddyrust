//! Times opening drawings for display: reading the DWG file, and compiling
//! model space into lines, fills and text.
//!
//! cargo run --release --no-default-features --features render \
//!     --example open_bench -- <file or folder>...
//!
//! Each time is the best of several runs. Without the `parallel` feature
//! everything runs on one thread, as it does in a browser.

use caddyrust::render::{compile, CompileOptions, LinetypeMode};
use caddyrust::{DwgReadOptions, DwgReader};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Upper ends of the file size groups, in bytes.
const GROUPS: [(u64, &str); 5] = [
    (250_000, "under 0.25 MB"),
    (1_000_000, "0.25 to 1 MB"),
    (5_000_000, "1 to 5 MB"),
    (25_000_000, "5 to 25 MB"),
    (u64::MAX, "over 25 MB"),
];

struct Timing {
    size: u64,
    read: f64,
    compile: f64,
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            collect(&entry.path(), files);
        }
    } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dwg")) {
        files.push(path.to_path_buf());
    }
}

fn time(path: &Path) -> Option<Timing> {
    let bytes = std::fs::read(path).ok()?;
    let runs = if bytes.len() > 5_000_000 { 3 } else { 7 };
    let options = CompileOptions {
        include_hidden_layers: true,
        linetype_mode: LinetypeMode::Pattern,
        curves: false,
        ..CompileOptions::default()
    };
    let (mut read, mut compiled) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..runs {
        let input = Cursor::new(bytes.clone());
        let start = Instant::now();
        let doc = DwgReader::from_stream_with_options(input, DwgReadOptions::display()).read().ok()?;
        read = read.min(start.elapsed().as_secs_f64() * 1e3);
        let start = Instant::now();
        std::hint::black_box(compile(&doc, &options));
        compiled = compiled.min(start.elapsed().as_secs_f64() * 1e3);
    }
    Some(Timing { size: bytes.len() as u64, read, compile: compiled })
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn main() {
    let mut files = Vec::new();
    for argument in std::env::args_os().skip(1) {
        collect(Path::new(&argument), &mut files);
    }
    let timings: Vec<Timing> = files.iter().filter_map(|file| time(file)).collect();
    println!("{} of {} drawings read; milliseconds", timings.len(), files.len());
    println!("| File size | Drawings | Read, median | Compile, median | Read + compile, total |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    let mut low = 0;
    for (high, name) in GROUPS {
        let group: Vec<&Timing> = timings.iter().filter(|t| (low..high).contains(&t.size)).collect();
        low = high;
        if group.is_empty() {
            continue;
        }
        println!(
            "| {name} | {} | {:.1} | {:.1} | {:.0} |",
            group.len(),
            median(group.iter().map(|t| t.read).collect()),
            median(group.iter().map(|t| t.compile).collect()),
            group.iter().map(|t| t.read + t.compile).sum::<f64>(),
        );
    }
    let total = |f: fn(&Timing) -> f64| timings.iter().map(f).sum::<f64>();
    println!("read {:.0}, compile {:.0} in all", total(|t| t.read), total(|t| t.compile));
}
