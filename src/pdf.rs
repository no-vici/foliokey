use std::path::Path;

use anyhow::{Context, Result};
use mupdf::{Colorspace, Document, Matrix, Outline, Quad, TextExtractOptions};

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

    pub fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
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
    pub text: String,
    pub rect: RectPoints,
}

pub struct PdfDocument {
    inner: Document,
    pub page_count: usize,
    page_sizes: Vec<(f32, f32)>,
}

impl PdfDocument {
    pub fn open(path: &Path) -> Result<Self> {
        let inner = Document::open(&path.to_string_lossy().to_string())
            .with_context(|| format!("opening PDF {}", path.display()))?;
        let count = inner.page_count().context("reading page count")?.max(0) as usize;
        let mut page_sizes = Vec::with_capacity(count);
        for p in 0..count {
            let page = inner.load_page(p as i32)?;
            let b = page.bounds()?;
            page_sizes.push(((b.x1 - b.x0).max(1.0), (b.y1 - b.y0).max(1.0)));
        }
        Ok(Self {
            inner,
            page_count: count,
            page_sizes,
        })
    }

    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.page_sizes.get(page).copied().unwrap_or((612.0, 792.0))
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

    pub fn words(&self, page: usize) -> Result<Vec<Word>> {
        let page = self.inner.load_page(page as i32)?;
        let opts = TextExtractOptions::default();
        Ok(page
            .words(opts)?
            .into_iter()
            .map(|w| Word {
                text: w.text,
                rect: RectPoints {
                    x0: w.bounds.x0,
                    y0: w.bounds.y0,
                    x1: w.bounds.x1,
                    y1: w.bounds.y1,
                },
            })
            .collect())
    }
}
