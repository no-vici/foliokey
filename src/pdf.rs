use std::path::Path;

use anyhow::{Context, Result};
use mupdf::pdf::PdfDocument as MuPdfDocument;
use mupdf::text_page::TextBlockType;
use mupdf::{
    Colorspace, DestinationKind, Matrix, Outline, Quad, TextExtractOptions, TextPageFlags,
};

#[derive(Clone, Debug)]
pub struct RectPoints {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl RectPoints {
    pub fn from_quad(q: &Quad) -> Self {
        let xs = [q.ul.x, q.ur.x, q.ll.x, q.lr.x];
        let ys = [q.ul.y, q.ur.y, q.ll.y, q.lr.y];
        Self {
            x0: xs.iter().copied().fold(f32::INFINITY, f32::min),
            y0: ys.iter().copied().fold(f32::INFINITY, f32::min),
            x1: xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
            y1: ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        }
    }

    pub fn tuple(&self) -> (f32, f32, f32, f32) {
        (self.x0, self.y0, self.x1, self.y1)
    }
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub page: usize,
    pub rect: RectPoints,
}

#[derive(Clone, Debug)]
pub struct Word {
    pub rect: RectPoints,
}

/// A single character with its page-local box and reading-order line id.
/// Used for native, character-accurate text selection.
#[derive(Clone, Debug)]
pub struct SelectableChar {
    pub ch: char,
    pub rect: RectPoints,
    pub line: usize,
}

/// An interactive link extracted from a PDF page. Coordinates are page-local
/// PDF points, the same space used by words and highlights.
#[derive(Clone, Debug)]
pub struct LinkHit {
    pub rect: RectPoints,
    pub target_page: Option<usize>,
    pub target_x: Option<f32>,
    pub target_y: Option<f32>,
    pub uri: String,
}

impl LinkHit {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.rect.x0 <= x && x <= self.rect.x1 && self.rect.y0 <= y && y <= self.rect.y1
    }
}

pub struct PdfDocument {
    inner: MuPdfDocument,
    pub page_count: usize,
    page_sizes: Vec<(f32, f32)>,
    page_labels: Vec<String>,
}

impl PdfDocument {
    pub fn open(path: &Path) -> Result<Self> {
        let inner = MuPdfDocument::open(&path.to_string_lossy().to_string())
            .with_context(|| format!("opening PDF {}", path.display()))?;
        let count = inner.page_count().context("reading page count")?.max(0) as usize;
        let mut page_sizes = Vec::with_capacity(count);
        let mut page_labels = Vec::with_capacity(count);
        for p in 0..count {
            let page = inner.load_page(p as i32)?;
            let b = page.bounds()?;
            page_sizes.push(((b.x1 - b.x0).max(1.0), (b.y1 - b.y0).max(1.0)));
            // MuPDF resolves /PageLabels (roman front matter, prefixed
            // appendices, ...). Fall back to the physical page number when a
            // document has no label tree.
            let label = inner.page_label(p).unwrap_or_default();
            let label = label.trim();
            page_labels.push(if label.is_empty() {
                (p + 1).to_string()
            } else {
                label.to_string()
            });
        }
        Ok(Self {
            inner,
            page_count: count,
            page_sizes,
            page_labels,
        })
    }

    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.page_sizes.get(page).copied().unwrap_or((612.0, 792.0))
    }

    pub fn page_label(&self, page: usize) -> String {
        self.page_labels
            .get(page)
            .cloned()
            .unwrap_or_else(|| (page + 1).to_string())
    }

    /// Resolve a user-typed label such as `iv` or `A-1` to a physical page.
    pub fn resolve_label(&self, text: &str) -> Option<usize> {
        let needle = text.trim();
        if needle.is_empty() {
            return None;
        }
        if let Some(page) = self
            .page_labels
            .iter()
            .position(|label| label.eq_ignore_ascii_case(needle))
        {
            return Some(page);
        }
        // Be forgiving about a leading zero: `04` should find label `4`.
        let stripped = needle.trim_start_matches('0');
        if !stripped.is_empty() {
            if let Some(page) = self
                .page_labels
                .iter()
                .position(|label| label.eq_ignore_ascii_case(stripped))
            {
                return Some(page);
            }
        }
        None
    }

    /// Nested table of contents, flattened indented titles to page numbers.
    pub fn outline(&self) -> Vec<(String, usize)> {
        fn walk(items: Vec<Outline>, depth: usize, out: &mut Vec<(String, usize)>) {
            for item in items {
                if let Some(dest) = item.dest {
                    let page = dest.loc.page_number as usize;
                    if page < 10_000 {
                        let indent = "  ".repeat(depth.min(6));
                        out.push((format!("{indent}{}", item.title), page));
                    }
                }
                walk(item.down, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        match self.inner.outlines() {
            Ok(items) => walk(items, 0, &mut out),
            Err(e) => log::warn!("could not read outline: {e}"),
        }
        out
    }

    /// Approximate the content box by scanning a low-resolution page render.
    /// Used by F10 to fit the page while ignoring white margins.
    pub fn content_bounds(&self, page: usize) -> Result<(f32, f32, f32, f32)> {
        let scale = 0.5_f32;
        let (rgba, w, h) = self.render_rgba(page, scale)?;
        let mut min_x = w as i32;
        let mut min_y = h as i32;
        let mut max_x = -1_i32;
        let mut max_y = -1_i32;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 4;
                let r = rgba[i] as u16;
                let g = rgba[i + 1] as u16;
                let b = rgba[i + 2] as u16;
                if r < 245 || g < 245 || b < 245 {
                    min_x = min_x.min(x as i32);
                    min_y = min_y.min(y as i32);
                    max_x = max_x.max(x as i32);
                    max_y = max_y.max(y as i32);
                }
            }
        }
        if max_x < 0 {
            return Ok((0.0, 0.0, w as f32 / scale, h as f32 / scale));
        }
        Ok((
            min_x as f32 / scale,
            min_y as f32 / scale,
            (max_x + 1) as f32 / scale,
            (max_y + 1) as f32 / scale,
        ))
    }

    /// Render a page to tightly packed RGBA8 pixels.
    pub fn render_rgba(&self, page: usize, zoom: f32) -> Result<(Vec<u8>, u32, u32)> {
        let page = self
            .inner
            .load_page(page as i32)
            .with_context(|| format!("loading page {}", page + 1))?;
        let cs = Colorspace::device_rgb();
        let pix = page.to_pixmap(&Matrix::new_scale(zoom, zoom), &cs, false, true)?;
        let w = pix.width() as usize;
        let h = pix.height() as usize;
        let stride = pix.stride().max(0) as usize;
        let src = pix.samples();
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let s = y * stride + x * 3;
                let d = (y * w + x) * 4;
                if s + 2 < src.len() {
                    rgba[d] = src[s];
                    rgba[d + 1] = src[s + 1];
                    rgba[d + 2] = src[s + 2];
                    rgba[d + 3] = 255;
                }
            }
        }
        Ok((rgba, w as u32, h as u32))
    }

    pub fn search(&self, needle: &str, max_hits_per_page: u32) -> Result<Vec<SearchHit>> {
        let mut hits = Vec::new();
        if needle.trim().is_empty() {
            return Ok(hits);
        }
        for p in 0..self.page_count {
            let page = self.inner.load_page(p as i32)?;
            let quads = page.search(needle, max_hits_per_page)?;
            for q in quads.iter() {
                hits.push(SearchHit {
                    page: p,
                    rect: RectPoints::from_quad(q),
                });
            }
        }
        Ok(hits)
    }

    /// Characters in reading order, with one tight box per glyph. Whitespace
    /// characters are kept so copied text keeps word boundaries.
    pub fn chars(&self, page: usize) -> Vec<SelectableChar> {
        let Ok(mupdf_page) = self.inner.load_page(page as i32) else {
            return Vec::new();
        };
        let Ok(text) = mupdf_page.to_text_page(TextPageFlags::ACCURATE_BBOXES) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (block_index, block) in text.blocks().enumerate() {
            if block.r#type() != TextBlockType::Text {
                continue;
            }
            for (line_index, line) in block.lines().enumerate() {
                for glyph in line.chars() {
                    let Some(ch) = glyph.char() else {
                        continue;
                    };
                    out.push(SelectableChar {
                        ch,
                        rect: RectPoints::from_quad(&glyph.quad()),
                        // Blocks and lines are unique within a text page; the
                        // offset keeps line ids distinct across blocks.
                        line: block_index * 4096 + line_index,
                    });
                }
            }
        }
        out
    }

    /// Bounding boxes of embedded image blocks, in page-local PDF points.
    /// Dark mode skips these regions so photographs and figures — including
    /// grayscale scans — keep their original appearance.
    pub fn image_regions(&self, page: usize) -> Vec<RectPoints> {
        let Ok(mupdf_page) = self.inner.load_page(page as i32) else {
            return Vec::new();
        };
        let Ok(text) = mupdf_page.to_text_page(TextPageFlags::ACCURATE_BBOXES) else {
            return Vec::new();
        };
        text.blocks()
            .filter(|block| block.r#type() == TextBlockType::Image)
            .map(|block| RectPoints {
                x0: block.bounds().x0,
                y0: block.bounds().y0,
                x1: block.bounds().x1,
                y1: block.bounds().y1,
            })
            .collect()
    }

    pub fn words(&self, page: usize) -> Result<Vec<Word>> {
        let page = self.inner.load_page(page as i32)?;
        let opts = TextExtractOptions::default();
        Ok(page
            .words(opts)?
            .into_iter()
            .map(|w| Word {
                rect: RectPoints {
                    x0: w.bounds.x0,
                    y0: w.bounds.y0,
                    x1: w.bounds.x1,
                    y1: w.bounds.y1,
                },
            })
            .collect())
    }

    /// Interactive (internal) links on a page. External URIs are returned for
    /// informational purposes but the reader only follows `dest` links.
    pub fn links(&self, page: usize) -> Vec<LinkHit> {
        let Ok(mupdf_page) = self.inner.load_page(page as i32) else {
            return Vec::new();
        };
        let Ok(iter) = mupdf_page.links() else {
            return Vec::new();
        };
        iter.map(|link| {
            let (target_page, target_x, target_y) = if let Some(dest) = link.dest {
                let (x, y) = match dest.kind {
                    DestinationKind::XYZ { left, top, .. } => (left, top),
                    DestinationKind::FitH { top } | DestinationKind::FitBH { top } => (None, top),
                    DestinationKind::FitV { left } | DestinationKind::FitBV { left } => {
                        (left, None)
                    }
                    DestinationKind::FitR { left, top, .. } => (Some(left), Some(top)),
                    _ => (None, None),
                };
                (Some(dest.loc.page_number as usize), x, y)
            } else {
                (None, None, None)
            };
            LinkHit {
                rect: RectPoints {
                    x0: link.bounds.x0,
                    y0: link.bounds.y0,
                    x1: link.bounds.x1,
                    y1: link.bounds.y1,
                },
                target_page,
                target_x,
                target_y,
                uri: link.uri,
            }
        })
        .collect()
    }
}

/// Warm dark background/foreground used by the night reading theme. Neutral
/// page pixels are remapped onto this ramp instead of being harshly inverted
/// to pure black and white.
const DARK_BG: (u8, u8, u8) = (30, 30, 36);
const DARK_FG: (u8, u8, u8) = (212, 212, 216);
/// Pixels at least this saturated are treated as artwork and left untouched.
const COLOR_SATURATION_THRESHOLD: f32 = 0.18;

fn dark_pixel(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let max = r.max(g).max(b) as f32;
    let min = r.min(g).min(b) as f32;
    let saturation = if max > 0.0 { (max - min) / max } else { 0.0 };
    if saturation >= COLOR_SATURATION_THRESHOLD {
        // Keep charts, photos and coloured diagrams in their original colours.
        return (r, g, b);
    }
    let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    let t = 1.0 - (luma / 255.0).clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| -> u8 {
        (a as f32 + (b as f32 - a as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (
        mix(DARK_BG.0, DARK_FG.0),
        mix(DARK_BG.1, DARK_FG.1),
        mix(DARK_BG.2, DARK_FG.2),
    )
}

/// Convert a rendered RGBA page to a gentle night theme in place. Paper and
/// monochrome text are remapped onto the warm dark ramp; embedded image blocks
/// are skipped entirely, and saturated pixels elsewhere are left as artwork.
pub fn apply_dark_mode(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    zoom: f32,
    image_regions: &[RectPoints],
) {
    let regions: Vec<(usize, usize, usize, usize)> = image_regions
        .iter()
        .filter_map(|r| {
            let x0 = ((r.x0 * zoom).floor().max(0.0) as usize).min(w);
            let y0 = ((r.y0 * zoom).floor().max(0.0) as usize).min(h);
            let x1 = ((r.x1 * zoom).ceil() as usize).min(w).max(x0);
            let y1 = ((r.y1 * zoom).ceil() as usize).min(h).max(y0);
            (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
        })
        .collect();

    for y in 0..h {
        for x in 0..w {
            if regions
                .iter()
                .any(|(x0, y0, x1, y1)| x >= *x0 && x < *x1 && y >= *y0 && y < *y1)
            {
                continue;
            }
            let i = (y * w + x) * 4;
            if i + 2 >= rgba.len() {
                continue;
            }
            let (r, g, b) = dark_pixel(rgba[i], rgba[i + 1], rgba[i + 2]);
            rgba[i] = r;
            rgba[i + 1] = g;
            rgba[i + 2] = b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mupdf::pdf::{PageLabelRule, PageLabelStyle};
    use mupdf::Size;

    #[test]
    fn dark_mode_remaps_paper_but_preserves_colours() {
        assert_eq!(dark_pixel(255, 255, 255), DARK_BG);
        assert_eq!(dark_pixel(0, 0, 0), DARK_FG);
        assert_eq!(dark_pixel(220, 20, 20), (220, 20, 20));

        let mut rgba = [
            255, 255, 255, 255, // left pixel, inside an image block
            0, 0, 0, 255, // right pixel, ordinary text
            255, 255, 255, 255, // next row, ordinary paper
            0, 0, 0, 255,
        ];
        let image = RectPoints {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        };
        apply_dark_mode(&mut rgba, 2, 2, 1.0, &[image]);
        assert_eq!((rgba[0], rgba[1], rgba[2]), (255, 255, 255));
        assert_eq!((rgba[4], rgba[5], rgba[6]), DARK_FG);
        assert_eq!((rgba[8], rgba[9], rgba[10]), DARK_BG);
    }

    #[test]
    fn reads_and_resolves_page_labels() {
        let mut raw = MuPdfDocument::new();
        for _ in 0..3 {
            raw.new_page(Size::A4).unwrap();
        }
        raw.set_page_label_rule(PageLabelRule {
            index: 0,
            style: PageLabelStyle::LowerRoman,
            prefix: String::new(),
            start: 1,
        })
        .unwrap();
        raw.set_page_label_rule(PageLabelRule::new(2, PageLabelStyle::Decimal))
            .unwrap();

        let path = std::env::temp_dir().join(format!(
            "foliokey-page-label-test-{}.pdf",
            std::process::id()
        ));
        raw.save(path.to_str().unwrap()).unwrap();

        let doc = PdfDocument::open(&path).unwrap();
        assert_eq!(doc.page_label(0), "i");
        assert_eq!(doc.page_label(1), "ii");
        assert_eq!(doc.page_label(2), "1");
        assert_eq!(doc.resolve_label("II"), Some(1));
        assert_eq!(doc.resolve_label("1"), Some(2));
        assert!(doc.links(0).is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
