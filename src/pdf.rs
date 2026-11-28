use std::path::Path;

use anyhow::{Context, Result};
use mupdf::{Colorspace, Document, Matrix, Quad, TextExtractOptions};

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
