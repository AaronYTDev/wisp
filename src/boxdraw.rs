//! Line-drawing and block characters, drawn to fill the cell exactly so borders have no gaps.
use crate::font::Glyph;

struct Mask { w: usize, h: usize, px: Vec<u8> }

impl Mask {
    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, a: u8) {
        for y in y0..y1.min(self.h) {
            for x in x0..x1.min(self.w) { self.px[y * self.w + x] = a; }
        }
    }
    fn shade(&mut self, f: impl Fn(f32, f32) -> f32) {
        for y in 0..self.h { for x in 0..self.w {
            let a = f(x as f32 + 0.5, y as f32 + 0.5).clamp(0.0, 1.0);
            self.px[y * self.w + x] = (a * 255.0) as u8;
        } }
    }
}

/// Arm weights (left, right, up, down) as digits: 0 none, 1 light, 2 heavy, 3 double.
fn arms(c: char) -> Option<[u8; 4]> {
    const MAIN: &str = "0101 0201 0102 0202 1001 2001 1002 2002 0110 0210 0120 0220 1010 2010 1020 2020 \
        0111 0211 0121 0112 0122 0221 0212 0222 1011 2011 1021 1012 1022 2021 2012 2022 \
        1101 2101 1201 2201 1102 2102 1202 2202 1110 2110 1210 2210 1120 2120 1220 2220 \
        1111 2111 1211 2211 1121 1112 1122 2121 1221 2112 1212 2221 2212 2122 1222 2222";
    const ENDS: &str = "1000 0010 0100 0001 2000 0020 0200 0002 1200 0012 2100 0021";
    let n = c as usize;
    let s = match n {
        0x2500 => "1100", 0x2501 => "2200", 0x2502 => "0011", 0x2503 => "0022",
        0x250c..=0x254b => &MAIN[(n - 0x250c) * 5..][..4],
        0x2574..=0x257f => &ENDS[(n - 0x2574) * 5..][..4],
        0x2550 => "3300", 0x2551 => "0033", 0x2554 => "0303", 0x2557 => "3003", 0x255a => "0330",
        0x255d => "3030", 0x2560 => "0333", 0x2563 => "3033", 0x2566 => "3303", 0x2569 => "3330",
        0x256c => "3333",
        _ => return None,
    };
    let b = s.as_bytes();
    Some([b[0] - b'0', b[1] - b'0', b[2] - b'0', b[3] - b'0'])
}

pub fn draw(c: char, w: usize, h: usize, baseline: i32, stroke: usize) -> Option<Glyph> {
    if !matches!(c, '\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0b2}' | '\u{e0b4}' | '\u{e0b6}' | '\u{e0b8}' | '\u{e0ba}' | '\u{e0bc}' | '\u{e0be}') { return None; }
    let mut m = Mask { w, h, px: vec![0; w * h] };
    let (fw, fh, n) = (w as f32, h as f32, c as usize);
    let eighth = |size: usize, k: usize| (size * k + 4) / 8;
    match c {
        '▀' => m.rect(0, 0, w, h / 2, 255),
        '▁'..='█' => m.rect(0, h - eighth(h, n - 0x2580), w, h, 255),
        '▉'..='▏' => m.rect(0, 0, eighth(w, 0x2590 - n).max(1), h, 255),
        '▐' => m.rect(w / 2, 0, w, h, 255),
        '░' => m.rect(0, 0, w, h, 64),
        '▒' => m.rect(0, 0, w, h, 128),
        '▓' => m.rect(0, 0, w, h, 191),
        '▔' => m.rect(0, 0, w, eighth(h, 1).max(1), 255),
        '▕' => m.rect(w - eighth(w, 1).max(1), 0, w, h, 255),
        '▖'..='▟' => {
            // Bits: 1 upper left, 2 upper right, 4 lower left, 8 lower right.
            let q = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][n - 0x2596];
            for (bit, x, y) in [(1, 0, 0), (2, 1, 0), (4, 0, 1), (8, 1, 1)] {
                if q & bit != 0 {
                    let (x0, x1) = if x == 0 { (0, w / 2) } else { (w / 2, w) };
                    let (y0, y1) = if y == 0 { (0, h / 2) } else { (h / 2, h) };
                    m.rect(x0, y0, x1, y1, 255);
                }
            }
        }
        '\u{e0b0}' => m.shade(|x, y| fw * (1.0 - (2.0 * y / fh - 1.0).abs()) - x + 0.5),
        '\u{e0b2}' => m.shade(|x, y| fw * (1.0 - (2.0 * y / fh - 1.0).abs()) - (fw - x) + 0.5),
        '\u{e0b1}' => m.shade(|x, y| {
            let edge = (fw - 1.0) * (1.0 - (2.0 * y / fh - 1.0).abs());
            0.5 + stroke as f32 / 2.0 - (x - edge).abs() * (fh / 2.0) / fw.hypot(fh / 2.0)
        }),
        // Half circles and corners, as tab bars and prompts use them.
        '\u{e0b4}' | '\u{e0b6}' => m.shade(|x, y| {
            let x = if c == '\u{e0b4}' { x } else { fw - x };
            let (dx, dy) = (x / fw, 2.0 * y / fh - 1.0);
            (1.0 - dx.hypot(dy)) * fw.min(fh / 2.0) + 0.5
        }),
        '\u{e0b8}' => m.shade(|x, y| fw * y / fh - x + 0.5),
        '\u{e0ba}' => m.shade(|x, y| x - fw * (1.0 - y / fh) + 0.5),
        '\u{e0bc}' => m.shade(|x, y| fw * (1.0 - y / fh) - x + 0.5),
        '\u{e0be}' => m.shade(|x, y| x - fw * y / fh + 0.5),
        '╭' | '╮' | '╯' | '╰' => {
            let (right, down) = (matches!(c, '╭' | '╰'), matches!(c, '╭' | '╮'));
            // Same line centers as the straight pieces, so the joins are exact.
            let t = stroke as f32;
            let (cx, cy) = (((w - stroke) / 2) as f32 + t / 2.0, ((h - stroke) / 2) as f32 + t / 2.0);
            let (ex, ey) = (if right { fw - cx } else { cx }, if down { fh - cy } else { cy });
            let r = ex.min(ey);
            m.shade(|x, y| {
                // Distance from the line center, measured toward the two open sides.
                let dx = if right { x - cx } else { cx - x };
                let dy = if down { y - cy } else { cy - y };
                let d = if dx < r && dy < r { ((r - dx).hypot(r - dy) - r).abs() }
                    else if dx >= r { dy.abs() } else { dx.abs() };
                t / 2.0 + 0.5 - d
            });
        }
        _ => {
            let [l, r, u, d] = arms(c)?;
            let size = |k: u8| match k { 0 => 0, 2 => stroke * 2 + 1, _ => stroke };
            if l.max(r).max(u).max(d) == 3 {
                let (g, t) = (stroke + stroke.div_ceil(2), stroke);
                let (cx, cy) = ((w - t) / 2, (h - t) / 2);
                let (xl, xr, yt, yb) = (cx.saturating_sub(g), cx + g, cy.saturating_sub(g), cy + g);
                // A rail stops at the near corner when an arm leaves on its side, else runs to the far one.
                for (y, side) in [(yt, u), (yb, d)] {
                    if l != 0 { m.rect(0, y, if side != 0 { xl } else { xr } + t, y + t, 255); }
                    if r != 0 { m.rect(if side != 0 { xr } else { xl }, y, w, y + t, 255); }
                }
                for (x, side) in [(xl, l), (xr, r)] {
                    if u != 0 { m.rect(x, 0, x + t, if side != 0 { yt } else { yb } + t, 255); }
                    if d != 0 { m.rect(x, if side != 0 { yb } else { yt }, x + t, h, 255); }
                }
            } else {
                let (tv, th) = (size(u.max(d)), size(l.max(r)));
                let (cx, cy) = (w.saturating_sub(stroke) / 2, h.saturating_sub(stroke) / 2);
                // Horizontal arms reach past the center by the vertical thickness, and vice versa.
                let (vx, hy) = (|t: usize| w.saturating_sub(t) / 2, |t: usize| h.saturating_sub(t) / 2);
                let (jx0, jx1) = if tv > 0 { (vx(tv), vx(tv) + tv) } else { (cx, cx + stroke) };
                let (jy0, jy1) = if th > 0 { (hy(th), hy(th) + th) } else { (cy, cy + stroke) };
                if l != 0 { let t = size(l); m.rect(0, hy(t), jx1, hy(t) + t, 255); }
                if r != 0 { let t = size(r); m.rect(jx0, hy(t), w, hy(t) + t, 255); }
                if u != 0 { let t = size(u); m.rect(vx(t), 0, vx(t) + t, jy1, 255); }
                if d != 0 { let t = size(d); m.rect(vx(t), jy0, vx(t) + t, h, 255); }
            }
        }
    }
    Some(Glyph { left: 0, top: baseline, w, h, color: false, data: m.px })
}

/// Hollow box for characters no installed font has.
pub fn missing(w: usize, h: usize, baseline: i32) -> Glyph {
    let mut m = Mask { w, h, px: vec![0; w * h] };
    let (x1, y0, y1) = (w.saturating_sub(1), h / 5, h - h / 5);
    m.rect(1, y0, x1, y1, 160);
    m.rect(2, y0 + 1, x1.saturating_sub(1), y1 - 1, 0);
    Glyph { left: 0, top: baseline, w, h, color: false, data: m.px }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_box_char_is_safe_at_any_size() {
        for (w, h, s) in [(1, 2, 1), (5, 9, 1), (9, 19, 1), (20, 41, 3)] {
            for c in '\u{2500}'..='\u{259f}' { draw(c, w, h, h as i32 - 1, s); }
            missing(w, h, 1);
        }
    }
    #[test]
    fn lines_touch_cell_edges() {
        let row = |c, x: usize| { let g = draw(c, 9, 19, 15, 1).unwrap(); (0..19).map(|y| g.data[y * 9 + x]).collect::<Vec<_>>() };
        for c in ['─', '╭', '╰', '┌', '┼'] { 
            let off = row(c, 8).iter().zip(row('─', 0)).map(|(a, b)| a.abs_diff(b)).max();
            assert!(off < Some(16), "{c}"); // Curves may differ by a hair of antialiasing.
        }
    }
}
