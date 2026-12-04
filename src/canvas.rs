//! ウィンドウの画素に直接描く、小さなキャンバス (本の tkinter の `Canvas` に相当)。
//!
//! 第2章で描くのは文字とスクロールバーなので、画面を塗りつぶすこと、字形を 1 つ描くこと
//! (色付きの絵文字を含む)、長方形を塗ることだけを用意する。
//! 画素の領域はウィンドウ (softbuffer) のものを借りて直接書き込み、別の領域は持たない。
//! 座標と大きさは、画面の拡大率を掛けた後の、実際の画素で表す。

use ab_glyph::{Font as _, FontRef, Glyph, GlyphId, PxScale, ScaleFont, point};

use crate::font::Face;

/// 描く字形の大きさの上限 (文字の大きさの何倍まで)。ふつうの字形は 1〜2 倍に収まる。
/// 横に長い記号 (U+FDFD など) も描けるよう、余裕を持たせる。
const MAX_GLYPH_EXTENT: f32 = 8.0;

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

    /// フォント `face` の字形 `id` を、`(x, y)` を中心にして描く (tkinter の `create_text` の
    /// 既定の置き方)。
    ///
    /// 中心は、字形の送り幅と、フォントの高さ (アセントからディセントまで) の真ん中。
    /// 色付きの字形 (絵文字。練習問題 2-5) は、層ごとに色を付けて下から重ねる。
    pub fn draw_glyph(
        &mut self,
        face: &Face<'_>,
        id: GlyphId,
        x: f32,
        y: f32,
        size: f32,
        color: u32,
    ) {
        let scaled = face.font.as_scaled(PxScale::from(size));
        let left = x - scaled.h_advance(id) / 2.0;
        // ディセントは負の値なので、高さ (height) はアセントとディセントの差になる
        let baseline = y - scaled.height() / 2.0 + scaled.ascent();
        let glyph = id.with_scale_and_position(size, point(left, baseline));
        let Some(layers) = face.color_layers(id) else {
            self.draw_outline(&face.font, glyph, color, 1.0);
            return;
        };
        for layer in layers {
            // 層の色の不透明度は、塗る割合に掛ける。色のない層は文字の色で塗る
            let (rgb, opacity) = layer.color.map_or((color, 1.0), |argb| {
                (argb & 0x00FF_FFFF, f32::from((argb >> 24) as u8) / 255.0)
            });
            let layer_glyph = Glyph {
                id: layer.glyph,
                ..glyph.clone()
            };
            self.draw_outline(&face.font, layer_glyph, rgb, opacity);
        }
    }

    /// 字形の輪郭を、`color` で `opacity` (0.0〜1.0) の濃さに塗る。
    fn draw_outline(&mut self, font: &FontRef<'_>, glyph: Glyph, color: u32, opacity: f32) {
        let size = glyph.scale.y;
        // 空白のように輪郭のない文字は、描くものがない
        let Some(outline) = font.outline_glyph(glyph) else {
            return;
        };
        let bounds = outline.px_bounds();
        // 塗るときは字形を囲む長方形の大きさの領域を確保するので、壊れた (または細工された)
        // フォントの巨大な字形で大量のメモリを使わないよう、大きすぎる字形は描かない
        let limit = size * MAX_GLYPH_EXTENT;
        if bounds.width() > limit || bounds.height() > limit {
            return;
        }
        let (left, top) = (bounds.min.x as i32, bounds.min.y as i32);
        outline.draw(|gx, gy, coverage| {
            self.blend(left + gx as i32, top + gy as i32, color, coverage * opacity);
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

    // フォントの有無は環境によるので、Segoe UI Emoji がある Windows でだけ確かめる
    #[cfg(windows)]
    #[test]
    fn draws_color_emoji() {
        use crate::font::{Fonts, find_glyph};

        let fonts = Fonts::load().unwrap();
        let faces = fonts.faces();
        let (face, id) = find_glyph(&faces, '😀', false).unwrap();
        let mut pixels = vec![WHITE; 40 * 40];
        let mut canvas = Canvas::new(&mut pixels, 40, 40);
        canvas.draw_glyph(face, id, 20.0, 20.0, 32.0, BLACK);
        // 文字の色 (黒) だけでなく、顔の黄色 (赤と緑が強く、青が弱い色) が塗られている
        let yellow = |pixel: &u32| {
            let (red, green, blue) = ((pixel >> 16) & 0xFF, (pixel >> 8) & 0xFF, pixel & 0xFF);
            red > 200 && green > 150 && blue < 100
        };
        assert!(pixels.iter().any(yellow));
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
