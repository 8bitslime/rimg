//! Right-click menu. Each panel (the menu and any open submenu) is drawn into
//! its own layer, which either renderer composites over the image.

use std::mem::discriminant;

use crate::export::Format;
use crate::render::Background;
use crate::ui::{self, FONT_SIZE, Layer, Text, fill_shape};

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
    PickColor,
    Export(Format),
    ShowInFolder,
}

#[derive(Clone)]
enum Entry {
    /// Action, label, shortcut hint.
    Item(Action, &'static str, &'static str),
    /// One of a set of options, marked when it's the current one, optionally
    /// with a color sample on the right.
    Choice { action: Action, label: &'static str, selected: bool, swatch: Option<u32> },
    /// Label and the entries of the submenu it opens.
    Submenu(&'static str, Vec<Entry>),
    Separator,
}

/// `solid` is the color the Solid Color option uses.
fn entries(animated: bool, background: Background, solid: u32) -> Vec<Entry> {
    use Action::*;
    use Entry::*;
    let choice = |b: Background, label, swatch| Choice {
        action: SetBackground(b),
        label,
        selected: discriminant(&b) == discriminant(&background),
        swatch,
    };
    let backgrounds = vec![
        choice(Background::CheckeredDark, "Checkered - Dark", None),
        choice(Background::CheckeredLight, "Checkered - Light", None),
        choice(Background::Solid(solid), "Solid Color", Some(solid)),
        Separator,
        Item(PickColor, "Pick Color\u{2026}", ""),
    ];
    let mut entries = vec![
        Item(Fit, "Fit to window", "0"),
        Item(Fill, "Fill window", "W"),
        Item(ActualSize, "Actual size (100%)", "1"),
        Item(ZoomIn, "Zoom in", "+"),
        Item(ZoomOut, "Zoom out", "\u{2212}"),
        Separator,
    ];
    if animated {
        entries.push(Item(TogglePause, "Pause / Play", "Space"));
    }
    entries.extend([
        Item(Fullscreen, "Fullscreen", "F"),
        Submenu("Background", backgrounds),
        Separator,
        Item(RotateLeft, "Rotate left", "["),
        Item(RotateRight, "Rotate right", "]"),
        Item(FlipHorizontal, "Flip horizontal", "H"),
        Item(FlipVertical, "Flip vertical", "V"),
        Separator,
        Submenu("Export as", Format::ALL.map(|f| Item(Export(f), f.name(), "")).into()),
        Item(ShowInFolder, "Show in containing folder", ""),
    ]);
    entries
}

// Sizes in logical pixels, scaled by the window's scale factor.
const ITEM_HEIGHT: f32 = 26.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 4.0;
const SHORTCUT_GAP: f32 = 32.0;
/// Space left of the labels in panels with choices, holding the mark for the current one.
const CHOICE_GUTTER: f32 = 16.0;
const CHOICE_RADIUS: f32 = 3.0;
const SWATCH_SIZE: f32 = 12.0;
/// The triangle marking an entry that opens a submenu.
const ARROW_WIDTH: f32 = 4.0;
const ARROW_HEIGHT: f32 = 8.0;

/// One box of entries: the menu itself, or an open submenu.
struct Panel {
    entries: Vec<Entry>,
    layer: Layer,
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
                Entry::Choice { label, swatch, .. } => (label, if swatch.is_some() { SWATCH_SIZE * scale } else { 0.0 }),
                Entry::Submenu(label, _) => (label, ARROW_WIDTH * scale),
            };
            label_w = label_w.max(text.width(label, px));
            right_w = right_w.max(right);
            rows.push((y, ITEM_HEIGHT * scale));
            y += ITEM_HEIGHT * scale;
        }
        let has_choices = entries.iter().any(|e| matches!(e, Entry::Choice { .. }));
        let gutter = if has_choices { CHOICE_GUTTER * scale } else { 0.0 };
        let gap = if right_w > 0.0 { SHORTCUT_GAP * scale } else { 0.0 };
        let width = (2.0 * PAD_X * scale + gutter + label_w + gap + right_w).ceil() as u32;
        let height = (y + PAD_Y * scale).ceil() as u32;
        Panel { entries, layer: Layer::new(width, height), hovered: None, rows, gutter, scale }
    }

    fn render(&mut self, text: &mut Text) {
        let mut pixels = self.layer.blank();
        let (w, pw) = (self.layer.width as usize, self.layer.width);
        let px = FONT_SIZE * self.scale;
        let pad = PAD_X * self.scale;
        let (ascent, descent) = text.line_metrics(px);
        for (i, (entry, &(top, height))) in self.entries.iter().zip(&self.rows).enumerate() {
            let label = match entry {
                Entry::Separator => {
                    let y = (top + height / 2.0) as usize;
                    let inset = (pad / 2.0) as usize;
                    pixels[y * w + inset..y * w + w - inset].fill(ui::BORDER);
                    continue;
                }
                Entry::Item(_, label, _) | Entry::Choice { label, .. } | Entry::Submenu(label, _) => label,
            };
            let hovered = self.hovered == Some(i);
            if hovered {
                for y in top.round() as usize..(top + height).round() as usize {
                    pixels[y * w + 1..y * w + w - 1].fill(ui::HOVER);
                }
            }
            // Center the font's ascent-to-descent box in the row.
            let baseline = top + (height + ascent + descent) / 2.0;
            let middle = top + height / 2.0;
            let right = w as f32 - pad;
            let muted = if hovered { ui::MUTED_TEXT_HOVER } else { ui::MUTED_TEXT };
            text.draw(&mut pixels, pw, (pad + self.gutter, baseline), label, px, ui::TEXT);
            match entry {
                Entry::Item(_, _, shortcut) => {
                    let x = right - text.width(shortcut, px);
                    text.draw(&mut pixels, pw, (x, baseline), shortcut, px, muted);
                }
                Entry::Choice { selected, swatch, .. } => {
                    if *selected {
                        let r = CHOICE_RADIUS * self.scale;
                        let (cx, cy) = (pad + r, middle);
                        let bounds = (cx - r, cy - r, cx + r, cy + r);
                        fill_shape(&mut pixels, pw, bounds, ui::TEXT, |x, y| (x - cx).powi(2) + (y - cy).powi(2) <= r * r);
                    }
                    if let Some(color) = swatch {
                        let s = (SWATCH_SIZE * self.scale).round();
                        let (x0, y0) = ((right - s).round(), (middle - s / 2.0).round());
                        fill_shape(&mut pixels, pw, (x0, y0, x0 + s, y0 + s), muted, |_, _| true);
                        fill_shape(&mut pixels, pw, (x0 + 1.0, y0 + 1.0, x0 + s - 1.0, y0 + s - 1.0), *color, |_, _| true);
                    }
                }
                Entry::Submenu(..) => {
                    // Points right, its tip at the right padding.
                    let (aw, ah) = (ARROW_WIDTH * self.scale, ARROW_HEIGHT * self.scale);
                    let bounds = (right - aw, middle - ah / 2.0, right, middle + ah / 2.0);
                    fill_shape(&mut pixels, pw, bounds, muted, |x, y| {
                        x <= right && (y - middle).abs() <= ah / 2.0 * (right - x) / aw
                    });
                }
                Entry::Separator => {}
            }
        }
        self.layer.set_pixels(pixels);
    }

    /// The entry under the cursor (window pixels), unless it's a separator.
    fn item_at(&self, pos: (f64, f64)) -> Option<usize> {
        if !self.layer.contains(pos) {
            return None;
        }
        let y = (pos.1 - self.layer.y as f64) as f32;
        let i = self.rows.iter().position(|&(top, h)| y >= top && y < top + h)?;
        (!matches!(self.entries[i], Entry::Separator)).then_some(i)
    }

    fn hovered_action(&self) -> Option<Action> {
        match self.entries[self.hovered?] {
            Entry::Item(action, ..) | Entry::Choice { action, .. } => Some(action),
            Entry::Submenu(..) | Entry::Separator => None,
        }
    }

    /// Moves the highlight by `step` entries (keyboard), skipping separators.
    fn step(&mut self, text: &mut Text, step: isize) {
        let items: Vec<usize> =
            self.entries.iter().enumerate().filter(|(_, e)| !matches!(e, Entry::Separator)).map(|(i, _)| i).collect();
        let current = self.hovered.and_then(|h| items.iter().position(|&i| i == h));
        let next = match current {
            Some(c) => (c as isize + step).rem_euclid(items.len() as isize) as usize,
            None if step > 0 => 0,
            None => items.len() - 1,
        };
        self.set_hovered(text, Some(items[next]));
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
    /// `solid` is the color the Solid Color background option uses.
    pub fn open(
        text: &mut Text,
        animated: bool,
        (background, solid): (Background, u32),
        at: (f64, f64),
        window: (u32, u32),
        scale: f64,
    ) -> Menu {
        let mut root = Panel::new(text, entries(animated, background, solid), scale as f32);
        root.layer.place_at(at, window);
        root.render(text);
        Menu { root, sub: None, window }
    }

    /// The layers to draw, bottom first.
    pub fn layers(&self) -> impl Iterator<Item = &Layer> {
        std::iter::once(&self.root.layer).chain(self.sub.as_ref().map(|(_, sub)| &sub.layer))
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
            let (root, layer) = (&self.root.layer, &mut sub.layer);
            let right = root.x + root.width as i32 - 1;
            layer.x = if right + layer.width as i32 <= self.window.0 as i32 {
                right
            } else {
                (root.x + 1 - layer.width as i32).max(0)
            };
            let y = root.y + (self.root.rows[i].0 - PAD_Y * self.root.scale).round() as i32;
            layer.y = y.min(self.window.1 as i32 - layer.height as i32).max(0);
            sub.render(text);
            (i, sub)
        });
        true
    }

    /// Highlights the entry under the cursor, opening or closing the submenu to
    /// match. Returns whether the menu changed.
    pub fn hover(&mut self, text: &mut Text, pos: (f64, f64)) -> bool {
        if let Some((_, sub)) = &mut self.sub
            && sub.layer.contains(pos)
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
        if !self.layers().any(|l| l.contains(pos)) {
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

    /// Moves the highlight by `step` entries (keyboard) in whichever panel has it.
    pub fn step(&mut self, text: &mut Text, step: isize) {
        match &mut self.sub {
            Some((_, sub)) if sub.hovered.is_some() => sub.step(text, step),
            _ => {
                self.root.step(text, step);
                self.sync_submenu(text);
            }
        }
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
