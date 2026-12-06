//! Drawing shared by rimg's own UI (the menu and the color picker): a system font,
//! antialiased shapes, and the layers both renderers composite over the image.
//! Pixels are opaque 0x00RRGGBB.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use fontdue::{Font, FontSettings, Metrics};

/// Text size in logical pixels, scaled by the window's scale factor.
pub const FONT_SIZE: f32 = 14.0;

pub const PANEL: u32 = 0x2b2b2b;
pub const BORDER: u32 = 0x4a4a4a;
pub const HOVER: u32 = 0x3a6fb5;
pub const TEXT: u32 = 0xe8e8e8;
pub const MUTED_TEXT: u32 = 0x9c9c9c;
pub const MUTED_TEXT_HOVER: u32 = 0xd0d8e8;

/// An opaque image drawn over the main one, such as a menu panel.
pub struct Layer {
    /// Top-left corner in window pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    /// Changes whenever `pixels` does, and is never reused, so the GPU knows when to re-upload.
    pub version: u64,
}

impl Layer {
    pub fn new(width: u32, height: u32) -> Layer {
        Layer { x: 0, y: 0, width, height, pixels: Vec::new(), version: 0 }
    }

    /// A blank panel the layer's size: background with a one-pixel border.
    pub fn blank(&self) -> Vec<u32> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut pixels = vec![PANEL; w * h];
        pixels[..w].fill(BORDER);
        pixels[(h - 1) * w..].fill(BORDER);
        for row in pixels.chunks_exact_mut(w) {
            row[0] = BORDER;
            row[w - 1] = BORDER;
        }
        pixels
    }

    pub fn set_pixels(&mut self, pixels: Vec<u32>) {
        static VERSION: AtomicU64 = AtomicU64::new(0);
        self.pixels = pixels;
        self.version = VERSION.fetch_add(1, Ordering::Relaxed) + 1;
    }

    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        let (x, y) = (x - self.x as f64, y - self.y as f64);
        x >= 0.0 && y >= 0.0 && x < self.width as f64 && y < self.height as f64
    }

    /// Positions the layer at `at` (window pixels), opening toward the
    /// bottom-right but flipping where it would leave the window.
    pub fn place_at(&mut self, at: (f64, f64), window: (u32, u32)) {
        let place = |at: f64, size: u32, limit: u32| {
            let at = at.round() as i32;
            if at + size as i32 <= limit as i32 { at } else { (at - size as i32).max(0) }
        };
        self.x = place(at.0, self.width, window.0);
        self.y = place(at.1, self.height, window.1);
    }
}

/// A font with a cache of rasterized glyphs.
pub struct Text {
    font: Font,
    glyphs: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

impl Text {
    /// Loads the system's default sans-serif font.
    pub fn load() -> Result<Text, String> {
        for path in font_candidates() {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                return Ok(Text { font, glyphs: HashMap::new() });
            }
        }
        Err("no usable system font found".into())
    }

    /// Ascent (positive, up) and descent (negative) of a line of text at `px`.
    pub fn line_metrics(&self, px: f32) -> (f32, f32) {
        self.font.horizontal_line_metrics(px).map_or((px * 0.8, -px * 0.2), |m| (m.ascent, m.descent))
    }

    fn glyph(&mut self, c: char, px: f32) -> &(Metrics, Vec<u8>) {
        let font = &self.font;
        self.glyphs.entry((c, px.to_bits())).or_insert_with(|| font.rasterize(c, px))
    }

    pub fn width(&mut self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.glyph(c, px).0.advance_width).sum()
    }

    /// Draws `s` starting at `x` with its baseline at `baseline`, blending onto opaque pixels.
    pub fn draw(&mut self, buf: &mut [u32], buf_width: u32, (x, baseline): (f32, f32), s: &str, px: f32, color: u32) {
        let buf_height = buf.len() as i32 / buf_width as i32;
        let mut pen = x;
        for c in s.chars() {
            let (metrics, coverage) = self.glyph(c, px);
            let left = (pen + metrics.xmin as f32).round() as i32;
            let top = (baseline - metrics.height as f32 - metrics.ymin as f32).round() as i32;
            for (row, line) in coverage.chunks(metrics.width.max(1)).enumerate() {
                let y = top + row as i32;
                if y < 0 || y >= buf_height {
                    continue;
                }
                for (col, &alpha) in line.iter().enumerate() {
                    let x = left + col as i32;
                    if alpha == 0 || x < 0 || x >= buf_width as i32 {
                        continue;
                    }
                    let d = &mut buf[(y * buf_width as i32 + x) as usize];
                    *d = lerp(*d, color, alpha as u32);
                }
            }
            pen += metrics.advance_width;
        }
    }
}

pub fn lerp(from: u32, to: u32, t: u32) -> u32 {
    let mix = |shift: u32| {
        let (a, b) = ((from >> shift) & 0xff, (to >> shift) & 0xff);
        ((a * (255 - t) + b * t + 127) / 255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

/// Where to look for a regular sans-serif font, best first.
fn font_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // fontconfig knows the desktop's configured default.
        if let Ok(out) = std::process::Command::new("fc-match").args(["--format=%{file}", "sans-serif:style=Regular"]).output()
            && out.status.success()
        {
            paths.push(PathBuf::from(String::from_utf8_lossy(&out.stdout).into_owned()));
        }
        paths.extend(
            [
                "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            ]
            .map(PathBuf::from),
        );
    }
    #[cfg(target_os = "macos")]
    paths.extend(
        [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Helvetica.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/Library/Fonts/Arial.ttf",
        ]
        .map(PathBuf::from),
    );
    #[cfg(windows)]
    {
        let fonts = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
        paths.extend(["segoeui.ttf", "arial.ttf"].map(|f| fonts.join(f)));
    }
    paths
}

/// Blends `color` over the parts of `buf` where `inside` holds, within `bounds`
/// (x0, y0, x1, y1). Coverage comes from 4x4 samples per pixel.
pub fn fill_shape(buf: &mut [u32], buf_width: u32, bounds: (f32, f32, f32, f32), color: u32, inside: impl Fn(f32, f32) -> bool) {
    const N: u32 = 4;
    let buf_height = buf.len() as u32 / buf_width;
    let (x0, y0, x1, y1) = bounds;
    for y in y0.floor().max(0.0) as u32..(y1.ceil() as u32).min(buf_height) {
        for x in x0.floor().max(0.0) as u32..(x1.ceil() as u32).min(buf_width) {
            let sample = |s: u32| (s as f32 + 0.5) / N as f32;
            let hits = (0..N * N).filter(|s| inside(x as f32 + sample(s % N), y as f32 + sample(s / N))).count() as u32;
            if hits > 0 {
                let d = &mut buf[(y * buf_width + x) as usize];
                *d = lerp(*d, color, hits * 255 / (N * N));
            }
        }
    }
}
