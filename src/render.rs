use std::thread;

use crate::decode::Image;
use crate::ui::Layer;
use crate::view::Placement;

/// Window background around the image.
pub const BACKGROUND: u32 = 0x1e1e1e;
const CHECKER_SIZE_LOG2: u32 = 3;

/// What shows through transparent parts of the image.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Background {
    #[default]
    CheckeredDark,
    CheckeredLight,
    /// A single color, 0x00RRGGBB.
    Solid(u32),
}

impl Background {
    /// Colors (0x00RRGGBB) of the even and odd checkerboard cells; equal for a solid background.
    pub fn colors(self) -> (u32, u32) {
        match self {
            Background::CheckeredDark => (0x464646, 0x333333),
            Background::CheckeredLight => (0xffffff, 0xcccccc),
            Background::Solid(color) => (color, color),
        }
    }
}

/// Marks a screen row/column that falls outside the image.
const OUTSIDE: u32 = u32::MAX;

/// The image downscaled to its on-screen size, kept between redraws.
pub struct Scaled {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

/// Draws `image` at `p` over `background` into a `bw`x`bh` 0RGB buffer.
pub fn draw(
    buf: &mut [u32],
    bw: u32,
    bh: u32,
    image: Option<&Image>,
    p: Placement,
    background: Background,
    cache: &mut Option<Scaled>,
) {
    fill_background(buf, bw, background);
    let Some(img) = image else { return };

    // Zooming out samples a filtered copy at the on-screen size; zooming in samples the original.
    let (src, sw, sh, scale) = if p.zoom < 1.0 {
        let dw = ((img.width as f64 * p.zoom).round() as u32).max(1);
        let dh = ((img.height as f64 * p.zoom).round() as u32).max(1);
        if !cache.as_ref().is_some_and(|c| c.width == dw && c.height == dh) {
            *cache = Some(downscale(img, dw, dh));
        }
        let c = cache.as_ref().unwrap();
        (&c.pixels[..], dw, dh, 1.0)
    } else {
        (&img.pixels[..], img.width, img.height, p.zoom)
    };

    // Nearest displayed-image position for each screen pixel center.
    let (dw, dh) = p.orientation.display_size((sw as f64, sh as f64));
    let map = |n: u32, origin: f64, len: f64| -> Vec<u32> {
        (0..n)
            .map(|i| {
                let u = ((i as f64 + 0.5 - origin) / scale).floor();
                if u >= 0.0 && u < len { u as u32 } else { OUTSIDE }
            })
            .collect()
    };
    let umap = map(bw, p.x, dw);
    let vmap = map(bh, p.y, dh);
    let Some(x0) = umap.iter().position(|&u| u != OUTSIDE) else { return };
    let x1 = umap.iter().rposition(|&u| u != OUTSIDE).unwrap() + 1;
    let umap = &umap[x0..x1];

    // Source pixel index for displayed position (u, v). Every orientation maps
    // a displayed row to a straight line through the source, so per row it's
    // `base + u * step`.
    let source_index = |u: f64, v: f64| {
        let (x, y) = p.orientation.to_source((u + 0.5, v + 0.5), (sw as f64, sh as f64));
        y.floor() as isize * sw as isize + x.floor() as isize
    };

    for (y, &v) in vmap.iter().enumerate() {
        if v == OUTSIDE {
            continue;
        }
        let base = source_index(0.0, v as f64);
        let step = source_index(1.0, v as f64) - base;
        let pixel = |u: u32| src[(base + u as isize * step) as usize];
        let drow = &mut buf[y * bw as usize + x0..][..umap.len()];
        if !img.has_alpha {
            for (d, &u) in drow.iter_mut().zip(umap) {
                *d = pixel(u) & 0x00ff_ffff;
            }
            continue;
        }
        // The buffer already holds the background.
        for (d, &u) in drow.iter_mut().zip(umap) {
            *d = blend(pixel(u), *d);
        }
    }
}

/// Fills the whole buffer with the background, its checkerboard aligned to the window.
fn fill_background(buf: &mut [u32], bw: u32, background: Background) {
    let (even, odd) = background.colors();
    for (y, row) in buf.chunks_exact_mut(bw as usize).enumerate() {
        let cy = y as u32 >> CHECKER_SIZE_LOG2;
        for (x, d) in row.iter_mut().enumerate() {
            let cx = x as u32 >> CHECKER_SIZE_LOG2;
            *d = if (cx + cy) & 1 == 0 { even } else { odd };
        }
    }
}

/// Copies a layer (a menu panel, the color picker) onto the buffer at its position, clipped to the buffer.
pub fn draw_overlay(buf: &mut [u32], bw: u32, bh: u32, layer: &Layer) {
    let x0 = layer.x.clamp(0, bw as i32) as usize;
    let x1 = (layer.x + layer.width as i32).clamp(0, bw as i32) as usize;
    for row in 0..layer.height as i32 {
        let y = layer.y + row;
        if y < 0 || y >= bh as i32 || x0 >= x1 {
            continue;
        }
        let src = &layer.pixels[row as usize * layer.width as usize..][..layer.width as usize];
        let skip = (x0 as i32 - layer.x) as usize;
        buf[y as usize * bw as usize + x0..y as usize * bw as usize + x1].copy_from_slice(&src[skip..skip + (x1 - x0)]);
    }
}

/// Composites a premultiplied pixel over an opaque background.
#[inline]
fn blend(src: u32, bg: u32) -> u32 {
    let a = src >> 24;
    match a {
        255 => src & 0x00ff_ffff,
        0 => bg,
        _ => {
            let mix = |shift: u32| {
                let s = (src >> shift) & 0xff;
                let b = (bg >> shift) & 0xff;
                (s + (b * (255 - a) + 127) / 255).min(255) << shift
            };
            mix(16) | mix(8) | mix(0)
        }
    }
}

/// Box-filter downscale of premultiplied pixels. Rows are split across threads.
fn downscale(img: &Image, dw: u32, dh: u32) -> Scaled {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let (dw_, dh_) = (dw as usize, dh as usize);
    let span = |i: usize, s: usize, d: usize| {
        let lo = i * s / d;
        (lo, ((i + 1) * s / d).max(lo + 1))
    };
    let xspans: Vec<(usize, usize)> = (0..dw_).map(|x| span(x, sw, dw_)).collect();
    let mut pixels = vec![0u32; dw_ * dh_];

    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    let rows_per_chunk = dh_.div_ceil(threads);
    thread::scope(|s| {
        for (chunk_i, chunk) in pixels.chunks_mut(rows_per_chunk * dw_).enumerate() {
            let xspans = &xspans;
            s.spawn(move || {
                for (row_i, out_row) in chunk.chunks_mut(dw_).enumerate() {
                    let (y0, y1) = span(chunk_i * rows_per_chunk + row_i, sh, dh_);
                    for (out, &(x0, x1)) in out_row.iter_mut().zip(xspans) {
                        *out = box_average(img, sw, x0, x1, y0, y1);
                    }
                }
            });
        }
    });
    Scaled { width: dw, height: dh, pixels }
}

#[inline]
fn box_average(img: &Image, sw: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> u32 {
    let mut sums = [0u64; 4];
    for row in y0..y1 {
        for &p in &img.pixels[row * sw + x0..row * sw + x1] {
            for (i, sum) in sums.iter_mut().enumerate() {
                *sum += ((p >> (24 - 8 * i)) & 0xff) as u64;
            }
        }
    }
    let n = ((x1 - x0) * (y1 - y0)) as u64;
    sums.iter().fold(0, |acc, &sum| acc << 8 | ((sum + n / 2) / n) as u32)
}
