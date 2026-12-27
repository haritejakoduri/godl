//! The look: the app is water, and everything on it is glass. All of it is
//! drawn in 24-bit color; [`Terminal::fit`] then makes of it what this
//! terminal can show.

use std::ops::Range;

use ratatui::{
    buffer::{Buffer, Cell},
    style::{Color, Modifier, Style},
};

pub const WHITE: Color = Color::from_u32(0xF2_F8_FF);
/// What's said beside something. On glass it's white too, to be readable.
pub const SOFT: Color = Color::from_u32(0xBF_D6_F5);
pub const BAD: Color = Color::from_u32(0xFF_D3_CE);
pub const GOOD: Color = Color::from_u32(0x7C_E6_A4);
/// Whatever's written on water, or on a sheet.
pub const INK: Color = Color::from_u32(0x05_23_4D);
/// In a glass.
pub const WATER: Color = Color::from_u32(0x7C_C8_FF);
pub const PAUSED: Color = Color::from_u32(0xFF_C6_5C);
/// Behind the section that's open.
pub const PILL: Color = Color::from_u32(0x2C_6C_C4);
/// A question or a menu, on top of everything.
pub const SHEET: Color = Color::from_u32(0xE4_F0_FF);

/// The squares a camera reads: nothing else will do for it.
pub const LIGHT: Color = Color::Rgb(255, 255, 255);
pub const DARK: Color = Color::Rgb(0, 0, 0);

const SKY: [Color; 2] = [Color::from_u32(0x07_18_33), Color::from_u32(0x10_3A_78)];
const SEA: [Color; 2] = [Color::from_u32(0x11_52_BE), Color::from_u32(0x05_1F_56)];
const SURFACE: Color = Color::from_u32(0x6D_B9_FF);
const UNDER: [Color; 2] = [Color::from_u32(0x1A_60_D0), Color::from_u32(0x2F_84_EA)];
const SHINE: Color = Color::from_u32(0xDD_EE_FF);

/// From `a` at 0 to `b` at 1.
fn mix([a, b]: [Color; 2], part: f64) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(to_r, to_g, to_b)) = (a, b) else { return a };
    let at = |from: u8, to: u8| (f64::from(from) + (f64::from(to) - f64::from(from)) * part.clamp(0.0, 1.0)).round() as u8;
    Color::Rgb(at(r, to_r), at(g, to_g), at(b, to_b))
}

/// The sky down to the water's surface, and the sea from there.
#[derive(Clone, Copy)]
pub struct Ground {
    pub surface: usize,
    pub height: usize,
}

impl Ground {
    pub fn at(&self, y: usize) -> Color {
        let part = |n: usize, of: usize| n as f64 / of.max(1) as f64;
        match y.checked_sub(self.surface) {
            None => mix(SKY, part(y, self.surface - 1)),
            Some(deep) => mix(SEA, part(deep, self.height.saturating_sub(self.surface + 1))),
        }
    }

    /// The same among the 256 colors, which have only so many blues.
    fn index(&self, y: usize) -> u8 {
        match y.checked_sub(self.surface) {
            Some(deep) if y < self.height => [25, 19, 18, 17][4 * deep / (self.height - self.surface)],
            _ => 17,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Depth {
    Full,
    /// 256 colors.
    Indexed,
    /// The 16 a theme sets, which may be anything.
    Sixteen,
    /// None: NO_COLOR.
    Plain,
}

/// What the terminal can show.
#[derive(Clone, Copy)]
pub struct Terminal {
    pub depth: Depth,
    /// Its font has whole and half blocks, but no quarters or eighths.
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

    /// Glass lets the water through. Lifted by the cursor it's lighter, and
    /// darker under what's written in [`BAD`].
    pub fn glass(&self, ground: Ground, y: usize, lifted: bool, bad: bool) -> Color {
        if self.depth == Depth::Indexed {
            return Color::Indexed(match (ground.index(y), lifted, bad) {
                (25, true, false) => 27,
                (25, false, false) | (_, true, _) => 26,
                (_, false, false) => 25,
                (25, ..) => 19,
                (18, ..) => 17,
                _ => 18,
            });
        }
        let part = match (lifted, bad) {
            (false, false) => 0.11,
            (true, false) => 0.19,
            (false, true) => 0.05,
            (true, true) => 0.1,
        };
        mix([ground.at(y), SHINE], part)
    }

    pub fn fit(&self, buf: &mut Buffer, ground: Ground) {
        let width = usize::from(buf.area.width).max(1);
        for (i, cell) in buf.content.iter_mut().enumerate() {
            let here = ground.at(i / width);
            match self.depth {
                Depth::Full => {}
                Depth::Indexed => {
                    let bg = if cell.bg == here { Color::Indexed(ground.index(i / width)) } else { indexed(cell.bg) };
                    (cell.fg, cell.bg) = (indexed(cell.fg), bg);
                }
                Depth::Sixteen => {
                    let bg = sixteen(cell.bg, here);
                    cell.fg = match (cell.fg, bg) {
                        (WHITE | SOFT | BAD | GOOD, Color::Blue) => Color::White,
                        (WHITE | SOFT, _) => Color::Reset,
                        (BAD, _) => Color::LightRed,
                        (GOOD, _) => Color::Green,
                        (LIGHT, _) => Color::White,
                        (c, _) => sixteen(c, here),
                    };
                    cell.bg = bg;
                }
                Depth::Plain => {
                    if matches!(cell.bg, WATER | PAUSED | PILL | SHEET | WHITE | SURFACE) {
                        cell.modifier ^= Modifier::REVERSED;
                    // Only an outline is left of an empty glass, and of the
                    // sea its surface.
                    } else if !matches!(cell.fg, WHITE | SOFT | BAD | GOOD | INK | WATER | PAUSED | SHEET | SURFACE | LIGHT) {
                        cell.set_symbol(match cell.symbol() {
                            "▄" if !self.coarse => "▁",
                            "▀" if !self.coarse => "▔",
                            _ => " ",
                        });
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

/// The nearest of the 6×6×6 cube; the grays beside it have no blue in them.
fn indexed(c: Color) -> Color {
    let Color::Rgb(r, g, b) = c else { return c };
    match c {
        SHEET => return Color::Indexed(255),
        SOFT => return Color::Indexed(189),
        _ => {}
    }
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
    Color::Indexed(16 + 36 * step(r) + 6 * step(g) + step(b))
}

fn sixteen(c: Color, ground: Color) -> Color {
    match c {
        _ if c == ground => Color::Reset,
        WATER | SURFACE => Color::Cyan,
        PAUSED => Color::Yellow,
        SHEET | WHITE => Color::Gray,
        INK | DARK => Color::Black,
        _ => Color::Blue,
    }
}

fn coarse(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "▁" | "▂" | "▘" | "▝" | "▖" | "▗" => " ",
        "▃" | "▅" => "▄",
        "▆" | "▇" | "▛" | "▜" | "▙" | "▟" => "█",
        "▚" | "▞" => "▀",
        "✓" => "√",
        "▶" => "►",
        "●" => "•",
        _ => return None,
    })
}

/// The waves at one moment.
#[derive(Clone, Copy, Default)]
pub struct Wave {
    /// How high the water stands, from 0 to 1.
    pub level: f64,
    /// How far it goes up and down.
    pub swell: f64,
    /// How far it has moved along. The page's pixels, as every number here.
    pub at: f64,
}

impl Wave {
    /// Edge to edge, eight steps to a line and `rows` high at the most.
    pub fn draw(&self, buf: &mut Buffer, rows: Range<usize>) {
        let tall = rows.len();
        if tall == 0 {
            return;
        }
        for x in buf.area.left()..buf.area.right() {
            let u = f64::from(x) * 5.2 + self.at;
            let ripple = 0.17 * (u / 58.0).sin() + 0.1 * (u / 31.0 + 1.3).sin() + 0.035 * (u / 15.0 + 2.1).sin();
            let lines = (tall - 1) as f64;
            let high = self.level * lines + (0.02 * (u / 40.0).sin() + self.swell * ripple) * (lines + 0.5);
            // The surface is a line thick everywhere: what's missing of that
            // where it ends is at the top of the line below.
            let high = 7 + (high.clamp(0.0, lines) * 8.0).round() as usize;
            let (top, part) = (high / 8, ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"][high % 8]);
            for up in 0..=top {
                let cell = &mut buf[(x, (rows.end - 1 - up) as u16)];
                let under = mix(UNDER, up as f64 / (tall - 1).max(1) as f64);
                match top - up {
                    0 => cell.set_symbol(part).set_fg(SURFACE),
                    1 => cell.set_symbol(part).set_fg(under).set_bg(SURFACE),
                    _ => cell.set_bg(under),
                };
            }
        }
    }
}

/// Before something's written there: the surface is too light for it.
pub fn clear(cell: &mut Cell) {
    if cell.bg == SURFACE {
        cell.bg = cell.fg;
    }
}

/// Digits two by two dots to a cell, five lines high.
const DIGITS: [[&str; 5]; 11] = [
    [" ▄████▙▖ ", "▟██▘ ▜██▖", "██▌   ██▌", "▜██▖ ▟██▘", " ▀████▛▘ "],
    [" ▗▄██▖", "▜█▜██▌", "  ▐██▌", "  ▐██▌", "  ▝██▘"],
    ["▗▄████▄ ", "▀▛▀ ▝██▌", "   ▄██▛ ", " ▄██▛▘  ", "▜███████"],
    ["▗▟████▄ ", "▝▀▘ ▐██ ", "  ▐███▄ ", "▄▄▖ ▐██▌", "▝▜████▀ "],
    ["   ▗▟██▖ ", "  ▄█▛██▌ ", "▗▟█▘ ██▌ ", "████████▖", "    ▝██▘ "],
    ["▗██████▖", "▐██ ▄▖  ", "▝██▀▜██▙", "▄▄▄  ███", "▝▜████▀▘"],
    ["   ▄██   ", " ▗███▙▖  ", "▟██▛▀▜██▖", "███▖ ▟██▌", "▝▀████▛▘ "],
    ["███████▙", "    ▟██▘", "   ▟██▘ ", " ▗███▘  ", " ▜█▛    "],
    [" ▄████▄ ", "▐██  ██▌", "▗▟████▙▖", "██▙  ▟██", "▝▜████▛▘"],
    [" ▄████▙▄ ", "███▘ ▜██▌", "▜██▄▄███▘", "  ▀███▛  ", "  ▐█▛▘   "],
    ["  ", "  ", "  ", "▗▖", "▜▛"],
];

/// Draws a number, a cell between its digits, and returns where it ends.
pub fn digits(buf: &mut Buffer, x: usize, y: usize, number: &str) -> usize {
    number.chars().fold(x, |x, c| {
        let shape = &DIGITS[c.to_digit(10).map_or(10, |d| d as usize)];
        for (y, line) in (y..).zip(shape) {
            for (x, c) in (x..).zip(line.chars()).filter(|(_, c)| *c != ' ') {
                if let Some(cell) = buf.cell_mut((x as u16, y as u16)) {
                    clear(cell);
                    cell.set_char(c).set_style(Style::new().fg(WHITE));
                }
            }
        }
        x + shape[0].chars().count() + 1
    })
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
        let Color::Indexed(n @ 16..232) = c else { return c };
        let step = |v: u8| [0, 95, 135, 175, 215, 255][usize::from(v % 6)];
        Color::Rgb(step((n - 16) / 36), step((n - 16) / 6), step(n - 16))
    }

    #[test]
    fn everything_can_be_read_wherever_it_floats() {
        for (surface, height) in [(13, 32), (9, 24), (2, 16), (13, 80)] {
            let ground = Ground { surface, height };
            for y in 0..height {
                assert!(contrast(SOFT, ground.at(y)) >= 4.5 && contrast(BAD, ground.at(y)) >= 4.5, "{y} of {height}");
                let here = rgb(Color::Indexed(ground.index(y)));
                assert!(contrast(rgb(indexed(SOFT)), here) >= 4.5 && contrast(rgb(indexed(BAD)), here) >= 4.5, "{y} of {height}");
                for (depth, lifted) in [(Depth::Full, false), (Depth::Full, true), (Depth::Indexed, false), (Depth::Indexed, true)] {
                    let glass = |bad| rgb(Terminal { depth, coarse: false }.glass(ground, y, lifted, bad));
                    assert!(contrast(WHITE, glass(false)) >= 4.5, "{y} of {height}, {depth:?} {lifted}");
                    assert!(contrast(BAD, glass(true)) >= 4.2, "{y} of {height}, {depth:?} {lifted}");
                }
            }
        }
        for water in [WATER, PAUSED, SHEET, SURFACE] {
            assert!(contrast(INK, water) >= 7.0);
        }
        assert!(contrast(WHITE, PILL) >= 4.5);
    }
}
