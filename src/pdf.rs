use std::path::Path;

use anyhow::{Context, Result};
use mupdf::pdf::PdfDocument as MuPdfDocument;
use mupdf::text_page::TextBlockType;
use mupdf::{
    Colorspace, DestinationKind, Matrix, MetadataName, Outline, Quad, TextExtractOptions,
    TextPageFlags,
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

    /// Map a box from the document's unrotated space into display space.
    /// `(w, h)` are the *unrotated* page dimensions.
    pub fn rotated(&self, w: f32, h: f32, rotation: u16) -> Self {
        match normalize_rotation(rotation) {
            90 => Self {
                x0: h - self.y1,
                y0: self.x0,
                x1: h - self.y0,
                y1: self.x1,
            },
            180 => Self {
                x0: w - self.x1,
                y0: h - self.y1,
                x1: w - self.x0,
                y1: h - self.y0,
            },
            270 => Self {
                x0: self.y0,
                y0: w - self.x1,
                x1: self.y1,
                y1: w - self.x0,
            },
            _ => self.clone(),
        }
    }

    /// Map a box from display space back to the document's 0° space.
    /// `(w, h)` are the *rotated* page dimensions.
    #[cfg(test)]
    pub fn unrotated(&self, w_rot: f32, h_rot: f32, rotation: u16) -> Self {
        self.rotated(w_rot, h_rot, 360 - normalize_rotation(rotation))
    }
}

pub fn normalize_rotation(degrees: u16) -> u16 {
    match degrees % 360 {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

/// Page dimensions after rotation; 90° and 270° swap width and height.
pub fn rotated_size(w: f32, h: f32, rotation: u16) -> (f32, f32) {
    match normalize_rotation(rotation) {
        90 | 270 => (h, w),
        _ => (w, h),
    }
}

/// Map a point from 0° document space into display space.
pub fn rotate_point(x: f32, y: f32, w: f32, h: f32, rotation: u16) -> (f32, f32) {
    match normalize_rotation(rotation) {
        90 => (h - y, x),
        180 => (w - x, h - y),
        270 => (y, w - x),
        _ => (x, y),
    }
}

/// Map a point from display space back into 0° document space.
/// `(w, h)` are the *rotated* page dimensions.
pub fn unrotate_point(x: f32, y: f32, w_rot: f32, h_rot: f32, rotation: u16) -> (f32, f32) {
    rotate_point(x, y, w_rot, h_rot, 360 - normalize_rotation(rotation))
}

/// MuPDF matrix that renders an unrotated page at `rotation` and `scale`.
pub fn rotation_matrix(w: f32, h: f32, rotation: u16, scale: f32) -> Matrix {
    match normalize_rotation(rotation) {
        90 => Matrix::new(0.0, scale, -scale, 0.0, h * scale, 0.0),
        180 => Matrix::new(-scale, 0.0, 0.0, -scale, w * scale, h * scale),
        270 => Matrix::new(0.0, -scale, scale, 0.0, 0.0, w * scale),
        _ => Matrix::new_scale(scale, scale),
    }
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub page: usize,
    pub rect: RectPoints,
    /// Text covered by the MuPDF quad, used for smart-case post-filtering.
    pub text: String,
}

/// Smart case: all-lowercase queries stay case-insensitive (MuPDF's default),
/// while any uppercase letter opts into a case-sensitive post-filter.
pub fn is_case_sensitive_query(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

/// Remove line-break hyphenation such as `inter-\nnet` and collapse runs of
/// whitespace, keeping the original letter case for later comparison.
pub fn normalize_search_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j].is_alphanumeric() {
                i = j;
                continue;
            }
        }
        if chars[i].is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(chars[i]);
        }
        i += 1;
    }
    out.trim().to_string()
}

/// Case-sensitive match against text extracted from a search hit. The compact
/// comparison is a fallback for PDFs that keep the hyphen as a separate glyph
/// or break a word across more than one MuPDF quad.
pub fn search_text_matches(hit_text: &str, query: &str) -> bool {
    let hit = normalize_search_text(hit_text);
    let needle = normalize_search_text(query);
    if needle.is_empty() {
        return true;
    }
    if hit.contains(&needle) {
        return true;
    }
    let compact = |s: &str| -> String { s.chars().filter(|c| c.is_alphanumeric()).collect() };
    let hit_compact = compact(&hit);
    let needle_compact = compact(&needle);
    !needle_compact.is_empty() && hit_compact.contains(&needle_compact)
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

/// The /Info fields shown by the Document Info dialog. Kept as plain strings
/// so the UI never has to hold a MuPDF handle.
#[derive(Clone, Debug, Default)]
pub struct PdfMetadata {
    pub format: String,
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub producer: String,
    pub creator: String,
    pub creation_date: String,
    pub modification_date: String,
    pub encryption: String,
}

pub struct PdfDocument {
    inner: MuPdfDocument,
    pub page_count: usize,
    page_sizes: Vec<(f32, f32)>,
    page_labels: Vec<String>,
}

impl PdfDocument {
    pub fn open(path: &Path) -> Result<Self> {
        let inner = Self::raw_open(path)?;
        Self::from_inner(inner)
    }

    /// Check whether a file needs a password without fully loading it. MuPDF
    /// can open an encrypted document but cannot read its pages until a
    /// password has been supplied, so this probe lets the UI show a prompt
    /// instead of a generic "open failed" error.
    pub fn needs_password(path: &Path) -> Result<bool> {
        Ok(Self::raw_open(path)?.needs_password()?)
    }

    pub fn open_with_password(path: &Path, password: &str) -> Result<Self> {
        let mut inner = Self::raw_open(path)?;
        if inner.needs_password()? && !inner.authenticate(password)? {
            anyhow::bail!("wrong password for {}", path.display());
        }
        Self::from_inner(inner)
    }

    fn raw_open(path: &Path) -> Result<MuPdfDocument> {
        MuPdfDocument::open(&path.to_string_lossy().to_string())
            .with_context(|| format!("opening PDF {}", path.display()))
    }

    fn from_inner(inner: MuPdfDocument) -> Result<Self> {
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

    pub fn metadata(&self) -> PdfMetadata {
        let get = |name: MetadataName| self.inner.metadata(name).unwrap_or_default();
        PdfMetadata {
            format: get(MetadataName::Format),
            title: get(MetadataName::Title),
            author: get(MetadataName::Author),
            subject: get(MetadataName::Subject),
            keywords: get(MetadataName::Keywords),
            producer: get(MetadataName::Producer),
            creator: get(MetadataName::Creator),
            creation_date: get(MetadataName::CreationDate),
            modification_date: get(MetadataName::ModDate),
            encryption: get(MetadataName::Encryption),
        }
    }

    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.page_sizes.get(page).copied().unwrap_or((612.0, 792.0))
    }

    /// Display size for a quarter-turn rotation. Annotation coordinates stay
    /// in the 0° space returned by `page_size`.
    pub fn page_size_rotated(&self, page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = self.page_size(page);
        rotated_size(w, h, rotation)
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

    /// Render a page to tightly packed RGBA8 pixels at 0°.
    pub fn render_rgba(&self, page: usize, zoom: f32) -> Result<(Vec<u8>, u32, u32)> {
        self.render_rgba_with_rotation(page, zoom, 0)
    }

    /// Render a page with a quarter-turn applied via the MuPDF page matrix, so
    /// text stays sharp and every overlay can keep using 0° coordinates.
    pub fn render_rgba_with_rotation(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
    ) -> Result<(Vec<u8>, u32, u32)> {
        let mupdf_page = self
            .inner
            .load_page(page as i32)
            .with_context(|| format!("loading page {}", page + 1))?;
        let (w, h) = self.page_size(page);
        let cs = Colorspace::device_rgb();
        let pix = mupdf_page.to_pixmap(&rotation_matrix(w, h, rotation, zoom), &cs, false, true)?;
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
        // Smart-case: MuPDF's `page.search` already matches case-insensitively
        // (FZ_SEARCH_IGNORE_CASE). Only extract per-glyph text — needed to
        // re-filter `search_text_matches` — when the query has uppercase.
        let case_sensitive = is_case_sensitive_query(needle);
        for p in 0..self.page_count {
            let page = self.inner.load_page(p as i32)?;
            let quads = page.search(needle, max_hits_per_page)?;
            if quads.is_empty() {
                continue;
            }
            if !case_sensitive {
                for q in quads.iter() {
                    hits.push(SearchHit {
                        page: p,
                        rect: RectPoints::from_quad(q),
                        text: String::new(),
                    });
                }
                continue;
            }
            let chars = self.chars(p);
            for q in quads.iter() {
                let rect = RectPoints::from_quad(q);
                let text: String = chars
                    .iter()
                    .filter(|glyph| {
                        let cx = (glyph.rect.x0 + glyph.rect.x1) * 0.5;
                        let cy = (glyph.rect.y0 + glyph.rect.y1) * 0.5;
                        cx >= rect.x0 - 1.0
                            && cx <= rect.x1 + 1.0
                            && cy >= rect.y0 - 1.0
                            && cy <= rect.y1 + 1.0
                    })
                    .map(|glyph| glyph.ch)
                    .collect();
                hits.push(SearchHit {
                    page: p,
                    rect,
                    text,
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

    /// Interactive links on a page. `dest` links carry a target page; web
    /// links carry a URI for the reader to open in the default browser.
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
    // Flat fast path for ordinary text pages (no embedded images). No per-pixel
    // coordinate math, no region scan; just remap every RGBA pixel in place.
    let remap_all = |rgba: &mut [u8]| {
        for px in rgba.chunks_exact_mut(4) {
            let (r, g, b) = dark_pixel(px[0], px[1], px[2]);
            px[0] = r;
            px[1] = g;
            px[2] = b;
        }
    };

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

    if regions.is_empty() {
        remap_all(rgba);
        return;
    }

    // Reuse one buffer across rows; no per-row malloc/free on image-heavy pages.
    let mut row_regions: Vec<(usize, usize)> = Vec::with_capacity(regions.len());
    for y in 0..h {
        // Only consider regions intersecting this row; don't scan `regions`
        // for every pixel. Rows with no images use the flat path.
        row_regions.clear();
        row_regions.extend(
            regions
                .iter()
                .filter(|&&(_, y0, _, y1)| y >= y0 && y < y1)
                .map(|&(x0, _, x1, _)| (x0, x1)),
        );
        if row_regions.is_empty() {
            let start = (y * w) * 4;
            let end = (start + w * 4).min(rgba.len());
            if start < end {
                remap_all(&mut rgba[start..end]);
            }
            continue;
        }
        for x in 0..w {
            if row_regions.iter().any(|&(x0, x1)| x >= x0 && x < x1) {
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

    #[test]
    fn smart_case_filters_extracted_hit_text() {
        assert!(!is_case_sensitive_query("fourier"));
        assert!(is_case_sensitive_query("Fourier"));
        assert!(is_case_sensitive_query("fOUrier"));

        assert!(search_text_matches("Fourier series", "Fourier"));
        assert!(!search_text_matches("fourier series", "Fourier"));
        assert!(search_text_matches("Inter-\nnet protocol", "Internet"));
        assert!(search_text_matches("Inter-\nnet protocol", "Inter-net"));
        assert!(!search_text_matches("Inter-\nnet protocol", "INTERNET"));
        assert!(!search_text_matches("inter-\nnet protocol", "Internet"));
        assert!(search_text_matches("F-o-u-r-i-e-r", "Fourier"));
        assert!(!search_text_matches("F-o-u-r-i-e-r", "fourier"));
    }

    #[test]
    fn renders_rotated_page_with_swapped_dimensions() {
        let mut raw = MuPdfDocument::new();
        raw.new_page(Size::A4).unwrap();
        let path = std::env::temp_dir().join(format!(
            "foliokey-rotation-render-test-{}.pdf",
            std::process::id()
        ));
        raw.save(path.to_str().unwrap()).unwrap();
        let doc = PdfDocument::open(&path).unwrap();

        let (rgba0, w0, h0) = doc.render_rgba(0, 0.5).unwrap();
        let (rgba90, w90, h90) = doc.render_rgba_with_rotation(0, 0.5, 90).unwrap();
        assert!(h0 > w0);
        assert_eq!((w90, h90), (h0, w0));
        assert_eq!(rgba90.len(), rgba0.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn password_protected_pdf_needs_authentication() {
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/encrypted.pdf"
        ));
        assert!(PdfDocument::needs_password(path).unwrap());
        assert!(PdfDocument::open_with_password(path, "wrong-password").is_err());
        let doc = PdfDocument::open_with_password(path, "123456").unwrap();
        assert_eq!(doc.page_count, 1);
        let (w, h) = doc.page_size(0);
        assert!(w > 0.0 && h > 0.0);
        assert!(!doc.metadata().encryption.is_empty());
    }

    #[test]
    fn rotated_rect_round_trips_across_all_quarter_turns() {
        let (w, h) = (600.0_f32, 800.0_f32);
        let orig = RectPoints {
            x0: 50.0,
            y0: 100.0,
            x1: 150.0,
            y1: 140.0,
        };
        let r90 = orig.rotated(w, h, 90);
        assert_eq!(r90.tuple(), (660.0, 50.0, 700.0, 150.0));
        let r180 = orig.rotated(w, h, 180);
        assert_eq!(r180.tuple(), (450.0, 660.0, 550.0, 700.0));
        let r270 = orig.rotated(w, h, 270);
        assert_eq!(r270.tuple(), (100.0, 450.0, 140.0, 550.0));

        assert_eq!(r90.unrotated(h, w, 90).tuple(), orig.tuple());
        assert_eq!(r180.unrotated(w, h, 180).tuple(), orig.tuple());
        assert_eq!(r270.unrotated(h, w, 270).tuple(), orig.tuple());
        assert_eq!(rotated_size(w, h, 90), (h, w));
        assert_eq!(rotate_point(10.0, 20.0, w, h, 90), (h - 20.0, 10.0));
        assert_eq!(unrotate_point(h - 20.0, 10.0, h, w, 90), (10.0, 20.0));
    }
}
