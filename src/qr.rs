//! An address as squares that a phone's camera reads.

use std::fmt::Write;

use qrcodegen::{QrCode, QrCodeEcc};

/// `None` for more text than fits in one.
fn code(text: &str) -> Option<QrCode> {
    // Of the four levels, the one that still reads with a smudge on it.
    QrCode::encode_text(text, QrCodeEcc::Medium).ok()
}

/// The squares alone, for a page to put on something white.
pub fn svg(text: &str) -> Option<String> {
    let c = code(text)?;
    let n = c.size();
    let mut squares = String::new();
    for y in 0..n {
        let mut x = 0;
        while x < n {
            let run = (x..n).take_while(|&x| c.get_module(x, y)).count() as i32;
            if run > 0 {
                let _ = write!(squares, "M{x} {y}h{run}v1h-{run}z");
            }
            x += run + 1;
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {n} {n}" shape-rendering="crispEdges"><path d="{squares}" fill="#05234d"/></svg>"##
    ))
}

/// For a terminal, two squares to a character: "█" where both are light.
/// The empty edge a camera needs around it is included.
pub fn lines(text: &str) -> Vec<String> {
    let Some(c) = code(text) else { return vec![] };
    let edge = -2..c.size() + 2;
    let light = |x, y| !c.get_module(x, y);
    let pair = |x, y| match (light(x, y), light(x, y + 1)) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    };
    edge.clone().step_by(2).map(|y| edge.clone().map(|x| pair(x, y)).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_draw_the_same_squares() {
        let text = "http://192.168.1.23:8080/?k=0123456789abcdef0123456789abcdef";
        let c = code(text).unwrap();
        let n = c.size();
        assert_eq!(n, 33, "small enough for a camera at arm's length");
        let svg = svg(text).unwrap();
        // The corner a camera looks for: seven dark squares, then a light one.
        assert!(svg.contains("d=\"M0 0h7v1h-7z") && svg.contains(&format!("viewBox=\"0 0 {n} {n}\"")), "{svg}");
        let drawn: i32 = svg.split('h').skip(1).filter_map(|s| s.split('v').next()?.parse::<i32>().ok()).filter(|w| *w > 0).sum();
        let dark = (0..n * n).filter(|i| c.get_module(i % n, i / n)).count() as i32;
        assert_eq!(drawn, dark);
        let lines = lines(text);
        assert_eq!((lines.len() as i32, lines[0].chars().count() as i32), ((n + 5) / 2, n + 4));
        assert!(lines[0].chars().all(|c| c == '█') && lines[1].starts_with("██ ▄▄▄▄▄ "), "{}", lines.join("\n"));
        assert!(super::svg(&"x".repeat(5000)).is_none() && super::lines(&"x".repeat(5000)).is_empty());
    }
}
