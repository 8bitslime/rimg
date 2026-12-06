//! Right-click menu. Drawn by rimg into small pixel buffers (one per panel: the
//! menu and any open submenu) that either renderer composites over the image;
//! text uses a font found on the host system.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use fontdue::{Font, FontSettings, Metrics};

use crate::render::Background;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Fit,
    Fill,
    ActualSize,
    ZoomIn,
    ZoomOut,
    RotateLeft,
    RotateRight,
    FlipHorizontal,
    FlipVertical,
    TogglePause,
    Fullscreen,
    SetBackground(Background),
    OpenFolder,
}

#[derive(Clone)]
enum Entry {
    /// Action, label, shortcut hint.
    Item(Action, &'static str, &'static str),
    /// One of a set of options: action, label, whether it's the current one.
    Choice(Action, &'static str, bool),
    /// Label and the entries of the submenu it opens.
    Submenu(&'static str, Vec<Entry>),
    Separator,
}

fn entries(animated: bool, background: Background) -> Vec<Entry> {
    use Action::*;
    use Entry::*;
    let mut entries = vec![
        Item(Fit, "Fit to window", "0"),
        Item(Fill, "Fill window", "W"),
        Item(ActualSize, "Actual size (100%)", "1"),
        Item(ZoomIn, "Zoom in", "+"),
        Item(ZoomOut, "Zoom out", "\u{2212}"),
        Separator,
        Item(RotateLeft, "Rotate left", "["),
        Item(RotateRight, "Rotate right", "]"),
        Item(FlipHorizontal, "Flip horizontal", "H"),
        Item(FlipVertical, "Flip vertical", "V"),
        Separator,
    ];
    if animated {
        entries.push(Item(TogglePause, "Pause / Play", "Space"));
    }
    let backgrounds = [
        (Background::CheckeredDark, "Checkered - Dark"),
        (Background::CheckeredLight, "Checkered - Light"),
        (Background::Solid, "Solid Color"),
    ];
    entries.extend([
        Item(Fullscreen, "Fullscreen", "F"),
        Submenu("Background", backgrounds.map(|(b, label)| Choice(SetBackground(b), label, b == background)).into()),
        Separator,
        Item(OpenFolder, "Open containing folder", ""),
    ]);
    entries
}

// Sizes in logical pixels, scaled by the window's scale factor.
const FONT_SIZE: f32 = 14.0;
const ITEM_HEIGHT: f32 = 26.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 4.0;
const SHORTCUT_GAP: f32 = 32.0;
/// Space left of the labels in panels with choices, holding the mark for the current one.
const CHOICE_GUTTER: f32 = 16.0;
const CHOICE_RADIUS: f32 = 3.0;
/// The triangle marking an entry that opens a submenu.
const ARROW_WIDTH: f32 = 4.0;
const ARROW_HEIGHT: f32 = 8.0;

const BACKGROUND: u32 = 0x2b2b2b;
const BORDER: u32 = 0x4a4a4a;
const HOVER: u32 = 0x3a6fb5;
const TEXT: u32 = 0xe8e8e8;
const SHORTCUT_TEXT: u32 = 0x9c9c9c;
const SHORTCUT_TEXT_HOVER: u32 = 0xd0d8e8;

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

    fn glyph(&mut self, c: char, px: f32) -> &(Metrics, Vec<u8>) {
        let font = &self.font;
        self.glyphs.entry((c, px.to_bits())).or_insert_with(|| font.rasterize(c, px))
    }

    fn width(&mut self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.glyph(c, px).0.advance_width).sum()
    }

    /// Draws `s` starting at `x` with its baseline at `baseline`, blending onto opaque pixels.
    fn draw(&mut self, buf: &mut [u32], buf_width: u32, (x, baseline): (f32, f32), s: &str, px: f32, color: u32) {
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

fn lerp(from: u32, to: u32, t: u32) -> u32 {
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
fn fill_shape(buf: &mut [u32], buf_width: u32, bounds: (f32, f32, f32, f32), color: u32, inside: impl Fn(f32, f32) -> bool) {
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

/// A source of version numbers that are never reused, so the GPU can't mistake
/// a new panel for one it already uploaded.
fn next_version() -> u64 {
    static VERSION: AtomicU64 = AtomicU64::new(0);
    VERSION.fetch_add(1, Ordering::Relaxed) + 1
}

/// One box of entries: the menu itself, or an open submenu.
pub struct Panel {
    entries: Vec<Entry>,
    /// Top-left corner in window pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Rendered panel, opaque 0x00RRGGBB.
    pub pixels: Vec<u32>,
    /// Changes whenever `pixels` does, so the GPU knows to re-upload.
    pub version: u64,
    hovered: Option<usize>,
    /// Top edge and height of each entry, relative to the panel.
    rows: Vec<(f32, f32)>,
    /// Space left of the labels for choice marks, in pixels.
    gutter: f32,
    scale: f32,
}

impl Panel {
    /// Lays out `entries` at the origin; the caller positions and renders it.
    fn new(text: &mut Text, entries: Vec<Entry>, scale: f32) -> Panel {
        let px = FONT_SIZE * scale;
        let (mut label_w, mut right_w) = (0.0f32, 0.0f32);
        let mut rows = Vec::new();
        let mut y = PAD_Y * scale;
        for entry in &entries {
            let (label, right) = match entry {
                Entry::Separator => {
                    rows.push((y, SEPARATOR_HEIGHT * scale));
                    y += SEPARATOR_HEIGHT * scale;
                    continue;
                }
                Entry::Item(_, label, shortcut) => (label, text.width(shortcut, px)),
                Entry::Choice(_, label, _) => (label, 0.0),
                Entry::Submenu(label, _) => (label, ARROW_WIDTH * scale),
            };
            label_w = label_w.max(text.width(label, px));
            right_w = right_w.max(right);
            rows.push((y, ITEM_HEIGHT * scale));
            y += ITEM_HEIGHT * scale;
        }
        let has_choices = entries.iter().any(|e| matches!(e, Entry::Choice(..)));
        let gutter = if has_choices { CHOICE_GUTTER * scale } else { 0.0 };
        let gap = if right_w > 0.0 { SHORTCUT_GAP * scale } else { 0.0 };
        Panel {
            entries,
            x: 0,
            y: 0,
            width: (2.0 * PAD_X * scale + gutter + label_w + gap + right_w).ceil() as u32,
            height: (y + PAD_Y * scale).ceil() as u32,
            pixels: Vec::new(),
            version: 0,
            hovered: None,
            rows,
            gutter,
            scale,
        }
    }

    fn render(&mut self, text: &mut Text) {
        let (w, h) = (self.width as usize, self.height as usize);
        self.pixels = vec![BACKGROUND; w * h];
        for x in 0..w {
            self.pixels[x] = BORDER;
            self.pixels[(h - 1) * w + x] = BORDER;
        }
        for y in 0..h {
            self.pixels[y * w] = BORDER;
            self.pixels[y * w + w - 1] = BORDER;
        }

        let px = FONT_SIZE * self.scale;
        let pad = PAD_X * self.scale;
        let line = text.font.horizontal_line_metrics(px);
        let (ascent, descent) = line.map_or((px * 0.8, -px * 0.2), |m| (m.ascent, m.descent));
        for (i, (entry, &(top, height))) in self.entries.iter().zip(&self.rows).enumerate() {
            let label = match entry {
                Entry::Separator => {
                    let y = (top + height / 2.0) as usize;
                    let inset = (pad / 2.0) as usize;
                    self.pixels[y * w + inset..y * w + w - inset].fill(BORDER);
                    continue;
                }
                Entry::Item(_, label, _) | Entry::Choice(_, label, _) | Entry::Submenu(label, _) => label,
            };
            let hovered = self.hovered == Some(i);
            if hovered {
                for y in top.round() as usize..(top + height).round() as usize {
                    self.pixels[y * w + 1..y * w + w - 1].fill(HOVER);
                }
            }
            // Center the font's ascent-to-descent box in the row.
            let baseline = top + (height + ascent + descent) / 2.0;
            let middle = top + height / 2.0;
            let accent = if hovered { SHORTCUT_TEXT_HOVER } else { SHORTCUT_TEXT };
            text.draw(&mut self.pixels, self.width, (pad + self.gutter, baseline), label, px, TEXT);
            match entry {
                Entry::Item(_, _, shortcut) => {
                    let shortcut_x = w as f32 - pad - text.width(shortcut, px);
                    text.draw(&mut self.pixels, self.width, (shortcut_x, baseline), shortcut, px, accent);
                }
                Entry::Choice(_, _, true) => {
                    let r = CHOICE_RADIUS * self.scale;
                    let (cx, cy) = (pad + r, middle);
                    let bounds = (cx - r, cy - r, cx + r, cy + r);
                    fill_shape(&mut self.pixels, self.width, bounds, TEXT, |x, y| (x - cx).powi(2) + (y - cy).powi(2) <= r * r);
                }
                Entry::Submenu(..) => {
                    // Points right, its tip at the right padding.
                    let (aw, ah) = (ARROW_WIDTH * self.scale, ARROW_HEIGHT * self.scale);
                    let tip = w as f32 - pad;
                    let bounds = (tip - aw, middle - ah / 2.0, tip, middle + ah / 2.0);
                    fill_shape(&mut self.pixels, self.width, bounds, accent, |x, y| {
                        x <= tip && (y - middle).abs() <= ah / 2.0 * (tip - x) / aw
                    });
                }
                _ => {}
            }
        }
        self.version = next_version();
    }

    fn contains(&self, (x, y): (f64, f64)) -> bool {
        let (x, y) = (x - self.x as f64, y - self.y as f64);
        x >= 0.0 && y >= 0.0 && x < self.width as f64 && y < self.height as f64
    }

    /// The entry under the cursor (window pixels), unless it's a separator.
    fn item_at(&self, pos: (f64, f64)) -> Option<usize> {
        if !self.contains(pos) {
            return None;
        }
        let y = (pos.1 - self.y as f64) as f32;
        let i = self.rows.iter().position(|&(top, h)| y >= top && y < top + h)?;
        (!matches!(self.entries[i], Entry::Separator)).then_some(i)
    }

    fn hovered_action(&self) -> Option<Action> {
        match self.entries[self.hovered?] {
            Entry::Item(action, ..) | Entry::Choice(action, ..) => Some(action),
            Entry::Submenu(..) | Entry::Separator => None,
        }
    }

    /// Moves the highlight by `step` entries (keyboard), skipping separators.
    fn step(&mut self, text: &mut Text, step: isize) -> bool {
        let items: Vec<usize> =
            self.entries.iter().enumerate().filter(|(_, e)| !matches!(e, Entry::Separator)).map(|(i, _)| i).collect();
        let current = self.hovered.and_then(|h| items.iter().position(|&i| i == h));
        let next = match current {
            Some(c) => (c as isize + step).rem_euclid(items.len() as isize) as usize,
            None if step > 0 => 0,
            None => items.len() - 1,
        };
        self.set_hovered(text, Some(items[next]))
    }

    fn set_hovered(&mut self, text: &mut Text, hovered: Option<usize>) -> bool {
        if hovered == self.hovered {
            return false;
        }
        self.hovered = hovered;
        self.render(text);
        true
    }
}

/// What a click or Enter did.
pub enum Pick {
    /// Run this action and close the menu.
    Action(Action),
    /// Keep the menu open (a submenu opened, or the click hit no item).
    Stay,
    /// Close the menu.
    Dismiss,
}

pub struct Menu {
    root: Panel,
    /// The open submenu, with the index of the root entry it belongs to.
    sub: Option<(usize, Panel)>,
    /// Window size in pixels, for keeping submenus on screen.
    window: (u32, u32),
}

impl Menu {
    /// Opens a menu at `at` (window pixels), shifted to stay inside the window.
    pub fn open(text: &mut Text, animated: bool, background: Background, at: (f64, f64), window: (u32, u32), scale: f64) -> Menu {
        let mut root = Panel::new(text, entries(animated, background), scale as f32);
        // Open toward the bottom-right of the cursor, flipping where it would overflow.
        let place = |at: f64, size: u32, limit: u32| {
            let at = at.round() as i32;
            if at + size as i32 <= limit as i32 { at } else { (at - size as i32).max(0) }
        };
        root.x = place(at.0, root.width, window.0);
        root.y = place(at.1, root.height, window.1);
        root.render(text);
        Menu { root, sub: None, window }
    }

    /// The panels to draw, bottom first.
    pub fn panels(&self) -> impl Iterator<Item = &Panel> {
        std::iter::once(&self.root).chain(self.sub.as_ref().map(|(_, sub)| sub))
    }

    /// Opens the submenu of the highlighted root entry, if it has one, closing
    /// any other. Returns whether anything changed.
    fn sync_submenu(&mut self, text: &mut Text) -> bool {
        let parent = self.root.hovered.filter(|&i| matches!(self.root.entries[i], Entry::Submenu(..)));
        if self.sub.as_ref().map(|&(i, _)| i) == parent {
            return false;
        }
        self.sub = parent.map(|i| {
            let Entry::Submenu(_, entries) = &self.root.entries[i] else { unreachable!() };
            let mut sub = Panel::new(text, entries.clone(), self.root.scale);
            // Beside the root, sharing its border, with the first item level with the parent entry.
            let root = &self.root;
            let right = root.x + root.width as i32 - 1;
            sub.x = if right + sub.width as i32 <= self.window.0 as i32 {
                right
            } else {
                (root.x + 1 - sub.width as i32).max(0)
            };
            let y = root.y + (root.rows[i].0 - PAD_Y * root.scale).round() as i32;
            sub.y = y.min(self.window.1 as i32 - sub.height as i32).max(0);
            sub.render(text);
            (i, sub)
        });
        true
    }

    /// Highlights the entry under the cursor, opening or closing the submenu to
    /// match. Returns whether the menu changed.
    pub fn hover(&mut self, text: &mut Text, pos: (f64, f64)) -> bool {
        if let Some((_, sub)) = &mut self.sub
            && sub.contains(pos)
        {
            let item = sub.item_at(pos);
            return sub.set_hovered(text, item);
        }
        let mut changed = self.sub.as_mut().is_some_and(|(_, sub)| sub.set_hovered(text, None));
        let item = self.root.item_at(pos);
        // Off the root's entries, an open submenu stays open: the cursor may be on its way there.
        if item.is_some() || self.sub.is_none() {
            changed |= self.root.set_hovered(text, item);
            changed |= self.sync_submenu(text);
        }
        changed
    }

    /// Handles a left click at `pos` (window pixels).
    pub fn click(&mut self, text: &mut Text, pos: (f64, f64)) -> Pick {
        if !self.panels().any(|p| p.contains(pos)) {
            return Pick::Dismiss;
        }
        self.hover(text, pos);
        self.hovered_action().map_or(Pick::Stay, Pick::Action)
    }

    /// Handles Enter on the highlighted entry: runs it, or enters its submenu.
    pub fn activate(&mut self, text: &mut Text) -> Pick {
        if let Some(action) = self.hovered_action() {
            Pick::Action(action)
        } else if self.enter_submenu(text) {
            Pick::Stay
        } else {
            Pick::Dismiss
        }
    }

    fn hovered_action(&self) -> Option<Action> {
        match &self.sub {
            Some((_, sub)) if sub.hovered.is_some() => sub.hovered_action(),
            _ => self.root.hovered_action(),
        }
    }

    /// Whether the keyboard highlight is in the submenu rather than the root.
    fn in_submenu(&self) -> bool {
        self.sub.as_ref().is_some_and(|(_, sub)| sub.hovered.is_some())
    }

    /// Moves the highlight by `step` entries (keyboard) in whichever panel has it.
    pub fn step(&mut self, text: &mut Text, step: isize) -> bool {
        if self.in_submenu() {
            return self.sub.as_mut().unwrap().1.step(text, step);
        }
        let changed = self.root.step(text, step);
        self.sync_submenu(text) | changed
    }

    /// Moves the highlight into the open submenu (Right arrow). Returns false if
    /// no submenu is open.
    pub fn enter_submenu(&mut self, text: &mut Text) -> bool {
        let Some((_, sub)) = &mut self.sub else { return false };
        if sub.hovered.is_none() {
            sub.step(text, 1);
        }
        true
    }

    /// Moves the highlight from the submenu back to its parent (Left arrow,
    /// Escape). Returns false if the highlight wasn't in a submenu.
    pub fn leave_submenu(&mut self, text: &mut Text) -> bool {
        match &mut self.sub {
            Some((_, sub)) if sub.hovered.is_some() => sub.set_hovered(text, None),
            _ => false,
        }
    }
}
