use tauri::image::Image;

const ORDER: &str = "0123456789.BKMG↑↓";
const ATLAS: &[u8] = include_bytes!("../icons/tray/glyphs.bin");
const GLYPH_W: usize = 12;
const GLYPH_H: usize = 17;
const NUMBER_CELLS: usize = 5;
const TEXT_CELLS: usize = NUMBER_CELLS + 1;
const GAP: usize = 6;

pub fn compose(base: &Image<'_>, up: &str, down: &str) -> Image<'static> {
    let (base_w, height) = (base.width() as usize, base.height() as usize);
    let width = base_w + GAP + TEXT_CELLS * GLYPH_W;
    let mut rgba = vec![0u8; width * height * 4];

    for y in 0..height {
        let src = y * base_w * 4;
        let dst = y * width * 4;
        rgba[dst..dst + base_w * 4].copy_from_slice(&base.rgba()[src..src + base_w * 4]);
    }

    let top = height.saturating_sub(GLYPH_H * 2) / 2;
    let origin_x = base_w + GAP;
    draw_row(&mut rgba, width, origin_x, top, '↑', up);
    draw_row(&mut rgba, width, origin_x, top + GLYPH_H, '↓', down);
    Image::new_owned(rgba, width as u32, height as u32)
}

/// A decimal point only needs half a cell; the rest of the glyphs are fixed-width.
fn advance(c: char) -> usize {
    if c == '.' { GLYPH_W / 2 } else { GLYPH_W }
}

fn draw_row(rgba: &mut [u8], width: usize, x: usize, y: usize, arrow: char, number: &str) {
    draw_glyph(rgba, width, x, y, arrow);
    let number: Vec<char> = number.chars().take(NUMBER_CELLS).collect();
    let text_w: usize = number.iter().map(|&c| advance(c)).sum();
    let mut pen = x + GLYPH_W + NUMBER_CELLS * GLYPH_W - text_w;
    for c in number {
        let at = if c == '.' { pen.saturating_sub(GLYPH_W / 4) } else { pen };
        draw_glyph(rgba, width, at, y, c);
        pen += advance(c);
    }
}

fn draw_glyph(rgba: &mut [u8], width: usize, x: usize, y: usize, c: char) {
    let Some(index) = ORDER.chars().position(|known| known == c) else { return };
    let glyph = &ATLAS[index * GLYPH_W * GLYPH_H..(index + 1) * GLYPH_W * GLYPH_H];
    for row in 0..GLYPH_H {
        for col in 0..GLYPH_W {
            if x + col >= width {
                continue;
            }
            let alpha = glyph[row * GLYPH_W + col];
            let pixel = ((y + row) * width + x + col) * 4;
            if let Some(a) = rgba.get_mut(pixel + 3) {
                *a = (*a).max(alpha);
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/speed_icon.rs"]
mod tests;
