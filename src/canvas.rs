//! ウィンドウの画素に直接描く、小さなキャンバス (本の tkinter の `Canvas` に相当)。
//!
//! 第2章で描くのは文字とスクロールバーなので、画面を塗りつぶすこと、文字を 1 つ描くこと、
//! 長方形を塗ることだけを用意する。
//! 画素の領域はウィンドウ (softbuffer) のものを借りて直接書き込み、別の領域は持たない。
//! 座標と大きさは、画面の拡大率を掛けた後の、実際の画素で表す。

use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont, point};

/// 色 (`0x00RRGGBB`。softbuffer の画素と同じ並び)。
pub const WHITE: u32 = 0x00FF_FFFF;
pub const BLACK: u32 = 0x0000_0000;
/// tkinter の `"blue"` と同じ色。
pub const BLUE: u32 = 0x0000_00FF;

/// 画素の領域に描くキャンバス。
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
}

impl<'a> Canvas<'a> {
    /// `pixels` は、幅 `width`、高さ `height` の画素を、上の行から順に並べたもの。
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize) -> Self {
        assert_eq!(pixels.len(), width * height, "画素の数が幅と高さに合わない");
        Self {
            pixels,
            width,
            height,
        }
    }

    /// 全体を `color` で塗りつぶす (本の `canvas.delete("all")` に相当)。
    pub fn clear(&mut self, color: u32) {
        self.pixels.fill(color);
    }

    /// 文字 `c` を、`(x, y)` を中心にして描く (tkinter の `create_text` の既定の置き方)。
    ///
    /// 中心は、文字の送り幅と、フォントの高さ (アセントからディセントまで) の真ん中。
    pub fn draw_char(
        &mut self,
        font: &FontRef<'_>,
        c: char,
        x: f32,
        y: f32,
        size: f32,
        color: u32,
    ) {
        // 改行などの制御文字は描かない (フォントの「該当する文字なし」の四角が描かれるため)
        if c.is_control() {
            return;
        }
        let scaled = font.as_scaled(PxScale::from(size));
        let id = scaled.glyph_id(c);
        let left = x - scaled.h_advance(id) / 2.0;
        // ディセントは負の値なので、高さ (height) はアセントとディセントの差になる
        let baseline = y - scaled.height() / 2.0 + scaled.ascent();
        let glyph = id.with_scale_and_position(size, point(left, baseline));
        // 空白のように輪郭のない文字は、描くものがない
        let Some(outline) = font.outline_glyph(glyph) else {
            return;
        };
        let bounds = outline.px_bounds();
        let (left, top) = (bounds.min.x as i32, bounds.min.y as i32);
        outline.draw(|gx, gy, coverage| {
            self.blend(left + gx as i32, top + gy as i32, color, coverage);
        });
    }

    /// 左上が `(left, top)`、右下が `(right, bottom)` の長方形を `color` で塗る
    /// (tkinter の `create_rectangle` で、塗りだけにしたもの)。
    ///
    /// 端は最も近い画素の境目に丸める。領域からはみ出した部分は描かない。
    pub fn fill_rect(&mut self, left: f32, top: f32, right: f32, bottom: f32, color: u32) {
        let (x0, x1) = (to_pixel(left, self.width), to_pixel(right, self.width));
        let (y0, y1) = (to_pixel(top, self.height), to_pixel(bottom, self.height));
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            let row = y * self.width;
            self.pixels[row + x0..row + x1].fill(color);
        }
    }

    /// `(x, y)` の画素に、`color` を `coverage` (0.0〜1.0) の割合で重ねる。領域の外は無視する。
    fn blend(&mut self, x: i32, y: i32, color: u32, coverage: f32) {
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        if x >= self.width || y >= self.height {
            return;
        }
        let pixel = &mut self.pixels[y * self.width + x];
        *pixel = mix(*pixel, color, coverage);
    }
}

/// 座標 `value` を最も近い画素の境目に丸め、0 から `limit` の範囲に収める。
fn to_pixel(value: f32, limit: usize) -> usize {
    // `as` は範囲の外を端の値に、NaN を 0 にする
    (value.round() as usize).min(limit)
}

/// 背景 `background` に `color` を `coverage` の割合で混ぜた色。
fn mix(background: u32, color: u32, coverage: f32) -> u32 {
    let alpha = (coverage.clamp(0.0, 1.0) * 255.0).round() as u32;
    let channel = |shift: u32| {
        let back = (background >> shift) & 0xFF;
        let front = (color >> shift) & 0xFF;
        // 255 で割るときに四捨五入する
        ((back * (255 - alpha) + front * alpha + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_colors_by_coverage() {
        assert_eq!(mix(WHITE, BLACK, 1.0), BLACK);
        assert_eq!(mix(WHITE, BLACK, 0.0), WHITE);
        // 0.5 は 255 段階の 128 (127.5 を四捨五入) なので、前景が 128、背景が 127 の割合になる
        assert_eq!(mix(WHITE, BLACK, 0.5), 0x007F_7F7F);
        assert_eq!(mix(0x00FF_0000, 0x0000_00FF, 0.5), 0x007F_0080);
        // 範囲の外の値は 0.0〜1.0 に収める
        assert_eq!(mix(WHITE, BLACK, 2.0), BLACK);
    }

    #[test]
    fn clears_and_ignores_pixels_outside() {
        let mut pixels = vec![0; 6];
        let mut canvas = Canvas::new(&mut pixels, 3, 2);
        canvas.clear(WHITE);
        canvas.blend(2, 1, BLACK, 1.0);
        canvas.blend(3, 0, BLACK, 1.0);
        canvas.blend(-1, 0, BLACK, 1.0);
        canvas.blend(0, 2, BLACK, 1.0);
        assert_eq!(pixels, [WHITE, WHITE, WHITE, WHITE, WHITE, BLACK]);
    }

    #[test]
    fn fills_rectangles_within_bounds() {
        const W: u32 = WHITE;
        let mut pixels = vec![W; 12];
        let mut canvas = Canvas::new(&mut pixels, 4, 3);
        // 端は最も近い画素の境目に丸める (1.4 → 1、2.6 → 3)
        canvas.fill_rect(1.4, 0.0, 2.6, 2.0, BLUE);
        assert_eq!(pixels, [W, BLUE, BLUE, W, W, BLUE, BLUE, W, W, W, W, W]);

        // はみ出した部分は描かない
        let mut pixels = vec![W; 12];
        let mut canvas = Canvas::new(&mut pixels, 4, 3);
        canvas.fill_rect(3.0, -5.0, 10.0, 1.0, BLUE);
        canvas.fill_rect(-3.0, 2.0, -1.0, 3.0, BLUE);
        canvas.fill_rect(2.0, 2.0, 1.0, 3.0, BLUE);
        assert_eq!(pixels, [W, W, W, BLUE, W, W, W, W, W, W, W, W]);
    }
}
