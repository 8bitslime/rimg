//! Color picker for the solid background: a saturation/value square, a hue
//! bar, and a swatch with the color's hex code, which can also be typed.

use crate::ui::{self, FONT_SIZE, Layer, Text, fill_shape};

// Sizes in logical pixels, scaled by the window's scale factor.
const PAD: f32 = 10.0;
const SQUARE: f32 = 160.0;
const GAP: f32 = 8.0;
const HUE_WIDTH: f32 = 18.0;
/// The swatch and hex code row under the square.
const ROW: f32 = 26.0;
const MARKER_RADIUS: f32 = 6.0;

#[derive(Clone, Copy)]
enum Part {
    Square,
    Hue,
}

/// A rectangle in panel pixels: x0, y0, x1, y1.
type Rect = (f32, f32, f32, f32);

fn inside((x0, y0, x1, y1): Rect, (x, y): (f32, f32)) -> bool {
    x >= x0 && x < x1 && y >= y0 && y < y1
}

fn inset((x0, y0, x1, y1): Rect, by: f32) -> Rect {
    (x0 + by, y0 + by, x1 - by, y1 - by)
}

pub struct Picker {
    pub layer: Layer,
    /// 0x00RRGGBB.
    color: u32,
    /// Hue, saturation and value, each 0..=1. Kept alongside `color` so the hue
    /// survives dragging through grays.
    hsv: (f32, f32, f32),
    /// Hex digits typed so far, once the user starts typing.
    typed: Option<String>,
    dragging: Option<Part>,
    scale: f32,
}

impl Picker {
    /// Opens the picker on `color` at `at` (window pixels), kept inside the window.
    pub fn open(text: &mut Text, color: u32, at: (f64, f64), window: (u32, u32), scale: f64) -> Picker {
        let s = scale as f32;
        let width = ((2.0 * PAD + SQUARE + GAP + HUE_WIDTH) * s).ceil() as u32;
        let height = ((3.0 * PAD + SQUARE + ROW) * s).ceil() as u32;
        let mut layer = Layer::new(width, height);
        layer.place_at(at, window);
        let mut picker = Picker { layer, color, hsv: rgb_to_hsv(color), typed: None, dragging: None, scale: s };
        picker.render(text);
        picker
    }

    pub fn color(&self) -> u32 {
        self.color
    }

    fn square(&self) -> Rect {
        let s = self.scale;
        (PAD * s, PAD * s, (PAD + SQUARE) * s, (PAD + SQUARE) * s)
    }

    fn hue_bar(&self) -> Rect {
        let s = self.scale;
        let x0 = (PAD + SQUARE + GAP) * s;
        (x0, PAD * s, x0 + HUE_WIDTH * s, (PAD + SQUARE) * s)
    }

    fn swatch(&self) -> Rect {
        let s = self.scale;
        let y0 = (2.0 * PAD + SQUARE) * s;
        (PAD * s, y0, (PAD + ROW) * s, y0 + ROW * s)
    }

    /// `pos` (window pixels) relative to the panel.
    fn local(&self, pos: (f64, f64)) -> (f32, f32) {
        ((pos.0 - self.layer.x as f64) as f32, (pos.1 - self.layer.y as f64) as f32)
    }

    /// Starts dragging if `pos` (window pixels) is on the square or the hue bar.
    /// Returns whether it was.
    pub fn press(&mut self, text: &mut Text, pos: (f64, f64)) -> bool {
        let p = self.local(pos);
        self.dragging = if inside(self.square(), p) {
            Some(Part::Square)
        } else if inside(self.hue_bar(), p) {
            Some(Part::Hue)
        } else {
            None
        };
        self.drag(text, pos)
    }

    /// Follows the cursor while dragging, even outside the panel. Returns
    /// whether a drag is in progress.
    pub fn drag(&mut self, text: &mut Text, pos: (f64, f64)) -> bool {
        let Some(part) = self.dragging else { return false };
        let (x, y) = self.local(pos);
        let fraction = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
        match part {
            Part::Square => {
                let (x0, y0, x1, y1) = self.square();
                self.hsv.1 = fraction(x, x0, x1);
                self.hsv.2 = 1.0 - fraction(y, y0, y1);
            }
            Part::Hue => {
                let (_, y0, _, y1) = self.hue_bar();
                self.hsv.0 = fraction(y, y0, y1);
            }
        }
        self.color = hsv_to_rgb(self.hsv);
        self.typed = None;
        self.render(text);
        true
    }

    pub fn release(&mut self) {
        self.dragging = None;
    }

    /// Types a hex digit into the code; the sixth sets the color.
    pub fn type_digit(&mut self, text: &mut Text, digit: char) {
        let typed = self.typed.get_or_insert_with(String::new);
        if typed.len() < 6 {
            typed.push(digit.to_ascii_uppercase());
        }
        if typed.len() == 6
            && let Ok(color) = u32::from_str_radix(typed, 16)
        {
            self.set_color(color);
        }
        self.render(text);
    }

    pub fn backspace(&mut self, text: &mut Text) {
        let color = self.color;
        self.typed.get_or_insert_with(|| format!("{color:06X}")).pop();
        self.render(text);
    }

    /// Ends typing (Enter). Three digits expand as in CSS: ABC means AABBCC.
    pub fn finish_typing(&mut self) {
        if let Some(typed) = self.typed.take()
            && typed.len() == 3
        {
            let full: String = typed.chars().flat_map(|c| [c, c]).collect();
            if let Ok(color) = u32::from_str_radix(&full, 16) {
                self.set_color(color);
            }
        }
    }

    fn set_color(&mut self, color: u32) {
        self.color = color;
        self.hsv = rgb_to_hsv(color);
    }

    /// Moves the picker back inside a resized window.
    pub fn keep_inside(&mut self, window: (u32, u32)) {
        self.layer.x = self.layer.x.min(window.0 as i32 - self.layer.width as i32).max(0);
        self.layer.y = self.layer.y.min(window.1 as i32 - self.layer.height as i32).max(0);
    }

    fn render(&mut self, text: &mut Text) {
        let mut pixels = self.layer.blank();
        let w = self.layer.width;
        let (hue, sat, val) = self.hsv;
        let m = self.scale;

        // Fills `rect` (whole pixels) with `color(fx, fy)`, where f is 0..1 across the rect.
        let mut gradient = |rect: Rect, color: &dyn Fn(f32, f32) -> u32| {
            let (x0, y0, x1, y1) = rect;
            for y in y0.round() as u32..y1.round() as u32 {
                for x in x0.round() as u32..x1.round() as u32 {
                    let fx = (x as f32 + 0.5 - x0) / (x1 - x0);
                    let fy = (y as f32 + 0.5 - y0) / (y1 - y0);
                    pixels[(y * w + x) as usize] = color(fx, fy);
                }
            }
        };
        let square = self.square();
        let bar = self.hue_bar();
        gradient(square, &|fx, fy| hsv_to_rgb((hue, fx, 1.0 - fy)));
        gradient(bar, &|_, fy| hsv_to_rgb((fy, 1.0, 1.0)));

        // Square marker: a white ring with dark edges, readable on any color.
        let (cx, cy) = (square.0 + sat * (square.2 - square.0), square.1 + (1.0 - val) * (square.3 - square.1));
        let r = MARKER_RADIUS * m;
        let ring = |inner: f32, outer: f32| {
            move |x: f32, y: f32| {
                let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                d >= inner && d <= outer
            }
        };
        let bounds = (cx - r - m, cy - r - m, cx + r + m, cy + r + m);
        fill_shape(&mut pixels, w, bounds, 0x000000, ring(r - 2.5 * m, r + m));
        fill_shape(&mut pixels, w, bounds, 0xffffff, ring(r - 1.5 * m, r));

        // Hue marker: the same, as a frame across the bar.
        let y = bar.1 + hue * (bar.3 - bar.1);
        let outer = (bar.0 - 3.0 * m, y - 4.0 * m, bar.2 + 3.0 * m, y + 4.0 * m);
        let frame = |rect: Rect, thickness: f32| move |x: f32, y: f32| inside(rect, (x, y)) && !inside(inset(rect, thickness), (x, y));
        fill_shape(&mut pixels, w, outer, 0x000000, frame(outer, 3.5 * m));
        fill_shape(&mut pixels, w, outer, 0xffffff, frame(inset(outer, m), 1.5 * m));

        // Swatch and hex code.
        let swatch = self.swatch();
        let all = |_: f32, _: f32| true;
        fill_shape(&mut pixels, w, swatch, ui::BORDER, all);
        fill_shape(&mut pixels, w, inset(swatch, m), self.color, all);
        let px = FONT_SIZE * m;
        let (ascent, descent) = text.line_metrics(px);
        let baseline = swatch.1 + (swatch.3 - swatch.1 + ascent + descent) / 2.0;
        let code = format!("#{}", self.typed.clone().unwrap_or_else(|| format!("{:06X}", self.color)));
        let x = swatch.2 + PAD * m;
        text.draw(&mut pixels, w, (x, baseline), &code, px, ui::TEXT);
        if self.typed.is_some() {
            let caret_x = (x + text.width(&code, px) + m).round();
            fill_shape(&mut pixels, w, (caret_x, baseline - ascent, caret_x + m, baseline - descent), ui::TEXT, all);
        }
        self.layer.set_pixels(pixels);
    }
}

fn hsv_to_rgb((h, s, v): (f32, f32, f32)) -> u32 {
    let channel = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        let c = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        (c * 255.0).round() as u32
    };
    channel(5.0) << 16 | channel(3.0) << 8 | channel(1.0)
}

fn rgb_to_hsv(color: u32) -> (f32, f32, f32) {
    let [r, g, b] = [16, 8, 0].map(|shift| ((color >> shift) & 0xff) as f32 / 255.0);
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, if max == 0.0 { 0.0 } else { d / max }, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_round_trips() {
        for color in [0x000000, 0xffffff, 0x1e1e1e, 0xff0000, 0x00ff00, 0x0000ff, 0xff00ff, 0x12abef, 0x804020] {
            assert_eq!(hsv_to_rgb(rgb_to_hsv(color)), color, "{color:06x}");
        }
    }
}
