//! Generates a long text-heavy PDF for performance testing:
//! `cargo run --example make_sample_pdf -- out.pdf 800`
use pdfium_render::prelude::*;

const WORDS: &[&str] = &[
    "the", "reader", "turned", "page", "after", "page", "quietly", "while", "rain", "fell", "on",
    "old", "library", "windows", "and", "every", "chapter", "opened", "a", "new", "door", "into",
    "distant", "cities", "rivers", "mountains", "forgotten", "letters", "light", "shadow", "time",
];

fn main() -> Result<(), PdfiumError> {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "sample.pdf".into());
    let pages: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(800);
    let lib = std::env::var("BOOKSHELF_PDFIUM").unwrap_or_else(|_| {
        format!("{}/vendor/pdfium/lib/libpdfium.so", env!("CARGO_MANIFEST_DIR"))
    });
    let pdfium = Pdfium::new(Pdfium::bind_to_library(lib)?);
    let mut doc = pdfium.create_new_pdf()?;
    let body = doc.fonts_mut().times_roman();
    let bold = doc.fonts_mut().helvetica_bold();
    let mut seed: u32 = 7;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for p in 0..pages {
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::from_points(PdfPoints::new(420.0), PdfPoints::new(595.0)))?;
        let (w, h) = (page.width().value, page.height().value);
        let mut y = h - 56.0;
        if p % 12 == 0 {
            page.objects_mut().create_text_object(
                PdfPoints::new(40.0), PdfPoints::new(y), format!("Chapter {}", p / 12 + 1), bold, PdfPoints::new(18.0))?;
            y -= 34.0;
        }
        while y > 50.0 {
            let mut line = String::new();
            while line.len() < 62 {
                line.push_str(WORDS[(rnd() as usize) % WORDS.len()]);
                line.push(' ');
            }
            page.objects_mut().create_text_object(
                PdfPoints::new(40.0), PdfPoints::new(y), line.trim_end(), body, PdfPoints::new(10.5))?;
            y -= 14.5;
        }
        page.objects_mut().create_text_object(
            PdfPoints::new(w / 2.0 - 8.0), PdfPoints::new(24.0), format!("{}", p + 1), body, PdfPoints::new(9.0))?;
    }
    doc.save_to_file(&out)?;
    println!("wrote {pages} pages to {out}");
    Ok(())
}
