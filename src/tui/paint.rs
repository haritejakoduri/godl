//! The look: dark panels, one blue for whatever is current, and graphs of
//! small dots. All of it is drawn in 24-bit color; [`Terminal::fit`] then
//! makes of it what this terminal can show.

use ratatui::{
    buffer::{Buffer, Cell},
    layout::Rect,
    style::{Color, Modifier},
};

pub const BG: Color = Color::from_u32(0x08_11_20);
pub const PANE: Color = Color::from_u32(0x0C_18_2B);
/// A question, a menu or a form, on top of the rest.
pub const POPUP: Color = Color::from_u32(0x11_23_3F);
pub const EDGE: Color = Color::from_u32(0x2F_4A_70);
/// Behind the row that keys apply to.
pub const PICK: Color = Color::from_u32(0x17_3F_70);
/// What's still missing of a bar.
pub const TRACK: Color = Color::from_u32(0x22_39_5A);

pub const WHITE: Color = Color::from_u32(0xEE_F5_FF);
pub const SOFT: Color = Color::from_u32(0xA3_B9_D6);
/// What something is called, beside what it is.
pub const DIM: Color = Color::from_u32(0x7F_98_BA);
pub const WATER: Color = Color::from_u32(0x7C_C8_FF);
pub const PAUSED: Color = Color::from_u32(0xFF_C6_5C);
pub const GOOD: Color = Color::from_u32(0x7C_E6_A4);
pub const BAD: Color = Color::from_u32(0xFF_9D_94);
/// What's being recorded.
pub const LIVE: Color = Color::from_u32(0xFF_7D_8B);
/// Written on [`WATER`].
pub const INK: Color = Color::from_u32(0x05_18_2F);
/// The foot of a graph, which gets lighter from there.
const DEEP: Color = Color::from_u32(0x2A_6F_D0);

/// The squares a camera reads: nothing else will do for it.
pub const LIGHT: Color = Color::Rgb(255, 255, 255);
pub const DARK: Color = Color::Rgb(0, 0, 0);

/// From `a` at 0 to `b` at 1.
pub fn mix(a: Color, b: Color, part: f64) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(to_r, to_g, to_b)) = (a, b) else { return a };
    let at = |from: u8, to: u8| (f64::from(from) + (f64::from(to) - f64::from(from)) * part.clamp(0.0, 1.0)).round() as u8;
    Color::Rgb(at(r, to_r), at(g, to_g), at(b, to_b))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Depth {
    #[default]
    Full,
    /// 256 colors.
    Indexed,
    /// The 16 a theme sets, which may be anything.
    Sixteen,
    /// None: NO_COLOR.
    Plain,
}

/// What the terminal can show.
#[derive(Clone, Copy, Default)]
pub struct Terminal {
    pub depth: Depth,
    /// Its font has lines and whole blocks, but no dots or round corners.
    pub coarse: bool,
}

impl Terminal {
    pub fn detect() -> Self {
        let set = |k| std::env::var(k).unwrap_or_default();
        let term = set("TERM");
        let depth = if !set("NO_COLOR").is_empty() {
            Depth::Plain
        } else if cfg!(windows) || matches!(&set("COLORTERM")[..], "truecolor" | "24bit") {
            Depth::Full
        } else if term.starts_with("vt") || matches!(&term[..], "linux" | "ansi" | "dumb" | "cygwin" | "xterm-16color" | "xterm-color") {
            Depth::Sixteen
        } else {
            Depth::Indexed
        };
        // Windows' own console, whose fonts lack them. Any other terminal
        // there says what it is.
        let console = || ["WT_SESSION", "TERM_PROGRAM", "TERM", "ConEmuPID"].iter().all(|k| set(k).is_empty());
        Self { depth, coarse: term == "linux" || (cfg!(windows) && console()) }
    }

    /// Puts all that's drawn so far behind something else.
    pub fn dim(&self, buf: &mut Buffer) {
        for cell in &mut buf.content {
            match self.depth {
                Depth::Full | Depth::Indexed => {
                    (cell.fg, cell.bg) = (mix(cell.fg, BG, 0.62), mix(cell.bg, BG, 0.5));
                    cell.modifier = Modifier::empty();
                }
                Depth::Sixteen => cell.set_fg(Color::DarkGray).set_bg(Color::Reset).modifier = Modifier::empty(),
                Depth::Plain => cell.set_bg(BG).modifier = Modifier::DIM,
            }
        }
    }

    pub fn fit(&self, buf: &mut Buffer) {
        for cell in &mut buf.content {
            match self.depth {
                Depth::Full => {}
                Depth::Indexed => (cell.fg, cell.bg) = (indexed(cell.fg), indexed(cell.bg)),
                Depth::Sixteen => (cell.fg, cell.bg) = sixteen(cell.fg, cell.bg),
                Depth::Plain => {
                    if matches!(cell.bg, WATER | PICK | LIGHT | WHITE) {
                        cell.modifier |= Modifier::REVERSED;
                    }
                    (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
                }
            }
            if self.coarse
                && let Some(c) = coarse(cell.symbol())
            {
                cell.set_symbol(c);
            }
        }
    }
}

/// The nearest of the 6×6×6 cube, or of the grays where that's too colorful.
fn indexed(c: Color) -> Color {
    let Color::Rgb(r, g, b) = c else { return c };
    Color::Indexed(match c {
        PICK => 24,
        EDGE => 60,
        TRACK => 238,
        PANE | BG => 16,
        _ => {
            // Its steps are 0, 95, 135, 175, 215 and 255.
            let step = |v: u8| {
                if v < 48 {
                    0
                } else if v < 115 {
                    1
                } else {
                    (v - 35) / 40
                }
            };
            16 + 36 * step(r) + 6 * step(g) + step(b)
        }
    })
}

fn sixteen(fg: Color, bg: Color) -> (Color, Color) {
    let bg = match bg {
        WATER | WHITE => Color::Cyan,
        PICK => Color::Blue,
        LIGHT => Color::White,
        DARK => Color::Black,
        Color::Rgb(..) => Color::Reset,
        c => c,
    };
    let fg = match fg {
        LIGHT => Color::White,
        INK | DARK => Color::Black,
        WHITE | SOFT | DIM if bg == Color::Blue => Color::White,
        WHITE | SOFT => Color::Reset,
        WATER => Color::Cyan,
        PAUSED => Color::Yellow,
        GOOD => Color::Green,
        BAD | LIVE => Color::LightRed,
        DIM | EDGE | TRACK => Color::DarkGray,
        Color::Rgb(..) => Color::Cyan,
        c => c,
    };
    (fg, bg)
}

fn coarse(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "╭" => "┌",
        "╮" => "┐",
        "╰" => "└",
        "╯" => "┘",
        "━" => "═",
        "✓" => "√",
        "▶" | "▸" => "►",
        "▾" => "▼",
        "●" => "•",
        "▐" => "│",
        "↓" | "↑" => "·",
        s => {
            let c = s.chars().next().filter(|c| ('\u{2800}'..='\u{28FF}').contains(c))?;
            match (c as u32 - 0x2800).count_ones() {
                0..3 => " ",
                3..6 => "▄",
                _ => "█",
            }
        }
    })
}

/// A curve over what's below it, two by four dots to a cell. The values go
/// from 0 to 1, and the last one is at the right.
pub fn graph(buf: &mut Buffer, area: Rect, values: &[f64]) {
    let (wide, tall) = (usize::from(area.width), usize::from(area.height));
    let dots = [[0x40, 0x04, 0x02, 0x01], [0x80, 0x20, 0x10, 0x08]];
    for x in 0..wide {
        for y in 0..tall {
            let mut shape = 0;
            for (side, column) in dots.iter().enumerate() {
                let back = 2 * wide - (2 * x + side);
                let Some(v) = values.len().checked_sub(back).map(|i| values[i]) else { continue };
                let high = (v.clamp(0.0, 1.0) * (tall * 4) as f64).round() as usize;
                let high = if v > 0.0 { high.max(1) } else { high };
                shape |= column.iter().enumerate().filter(|(i, _)| y * 4 + i < high).fold(0, |s, (_, dot)| s | dot);
            }
            let at = (area.x + x as u16, area.y + (tall - 1 - y) as u16);
            if let Some(cell) = buf.cell_mut(at).filter(|_| shape > 0) {
                put(cell, char::from_u32(0x2800 + shape).unwrap_or(' '), mix(DEEP, WATER, (y + 1) as f64 / tall as f64));
            }
        }
    }
}

pub fn put(cell: &mut Cell, c: char, color: Color) {
    cell.set_char(c).set_fg(color).modifier = Modifier::empty();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f64 {
        let light = |c: Color| {
            let Color::Rgb(r, g, b) = c else { panic!("{c}") };
            let part = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    /// What one of the 256 looks like.
    fn rgb(c: Color) -> Color {
        match c {
            Color::Indexed(n @ 16..232) => {
                let step = |v: u8| [0, 95, 135, 175, 215, 255][usize::from(v % 6)];
                Color::Rgb(step((n - 16) / 36), step((n - 16) / 6), step(n - 16))
            }
            Color::Indexed(n @ 232..) => Color::Rgb(8 + 10 * (n - 232), 8 + 10 * (n - 232), 8 + 10 * (n - 232)),
            c => c,
        }
    }

    #[test]
    fn everything_can_be_read_wherever_it_stands() {
        for ground in [BG, PANE, POPUP] {
            for text in [WHITE, SOFT, DIM, WATER, PAUSED, GOOD, BAD, LIVE] {
                assert!(contrast(text, ground) >= 4.5, "{text} on {ground}");
                assert!(contrast(rgb(indexed(text)), rgb(indexed(ground))) >= 4.5, "{text} on {ground}, of 256");
            }
        }
        for text in [WHITE, SOFT, WATER, PAUSED, GOOD, BAD] {
            assert!(contrast(text, PICK) >= 4.5, "{text}");
            assert!(contrast(rgb(indexed(text)), rgb(indexed(PICK))) >= 3.0, "{text} of 256");
        }
        assert!(contrast(INK, WATER) >= 7.0);
    }

    #[test]
    fn a_graph_ends_at_the_right_and_stands_on_its_foot() {
        let area = Rect::new(0, 0, 3, 2);
        let mut buf = Buffer::empty(area);
        graph(&mut buf, area, &[0.0, 1.0, 0.5]);
        let rows: Vec<String> = buf.content().chunks(3).map(|r| r.iter().map(|c| c.symbol()).collect()).collect();
        assert_eq!(rows, ["  ⡇", "  ⣿"]);
    }
}
