//! Times page rendering: `cargo run --release --example bench_render -- file.pdf 1960`
use pdfium_render::prelude::*;
use std::time::Instant;

fn main() -> Result<(), PdfiumError> {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("pdf path");
    let width: i32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1960);
    let lib = std::env::var("BOOKSHELF_PDFIUM")
        .unwrap_or_else(|_| format!("{}/vendor/pdfium/lib/libpdfium.so", env!("CARGO_MANIFEST_DIR")));
    let pdfium = Pdfium::new(Pdfium::bind_to_library(lib)?);
    let t = Instant::now();
    let doc = pdfium.load_pdf_from_file(&path, None)?;
    println!("open: {:.1} ms, {} pages", t.elapsed().as_secs_f64() * 1e3, doc.pages().len());
    let cfg = PdfRenderConfig::new().set_target_width(width).set_reverse_byte_order(false);
    let (mut total, mut worst) = (0.0, (0.0, 0));
    let n = doc.pages().len().min(60);
    for i in 0..n {
        let t = Instant::now();
        let page = doc.pages().get(i)?;
        let load = t.elapsed().as_secs_f64() * 1e3;
        let bmp = page.render_with_config(&cfg)?;
        let _ = bmp.as_raw_bytes();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        total += ms;
        if ms > worst.0 { worst = (ms, i); }
        if i < 8 { println!("page {i}: {ms:.1} ms (load {load:.1})"); }
    }
    println!("avg {:.1} ms, worst {:.1} ms (page {})", total / n as f64, worst.0, worst.1);
    Ok(())
}
