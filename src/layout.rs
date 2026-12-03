//! テキストの配置 (本の `layout`)。どの文字をどこに描くかを決め、描画の一覧を作る。
//!
//! ウィンドウや描画とは切り離してあるので、画面のない環境 (CI) でもテストできる。
//! 座標は、画面の拡大率を掛ける前の大きさ (論理ピクセル) で表す。

/// ウィンドウを開くときの幅と高さ (本の `WIDTH, HEIGHT`)。開いたあとは大きさを変えられる
/// (練習問題 2-3)。
pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 600.0;

/// 文字を並べる間隔 (本の `HSTEP, VSTEP`)。横は 1 文字ごと、縦は 1 行ごとに進む量。
pub const HSTEP: f32 = 13.0;
pub const VSTEP: f32 = 18.0;

/// 描画の一覧の 1 項目。`(x, y)` を中心に、文字 `c` を描く
/// (本の `(cursor_x, cursor_y, c)`。中心に描くのは tkinter の `create_text` と同じ)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayItem {
    pub x: f32,
    pub y: f32,
    pub c: char,
}

/// テキストを 1 文字ずつ左から右へ並べ、幅 `width` の右端に近づいたら次の行に折り返す。
///
/// 項目は文字の数だけ作るので、最初に文字の数を数えて、その大きさの領域を一度で確保する
/// (伸ばしながら追加すると、最大で 2 倍近い領域を使うため)。
pub fn layout(text: &str, width: f32) -> Vec<DisplayItem> {
    let mut display_list = Vec::with_capacity(text.chars().count());
    let mut cursor = Cursor::new(width);
    for c in text.chars() {
        let (x, y) = cursor.advance();
        display_list.push(DisplayItem { x, y, c });
    }
    display_list
}

/// 描画の一覧を、幅 `width` で並べ直す (練習問題 2-3)。
///
/// 本はテキストをもう一度 `layout` に渡すが、一覧の項目は文字の順に並び、文字そのものも持っている
/// ので、位置だけを付け直せば同じ結果になる。並べる前のテキストを持ち続けずに済み、
/// 領域も確保し直さない。
pub fn relayout(display_list: &mut [DisplayItem], width: f32) {
    let mut cursor = Cursor::new(width);
    for item in display_list {
        (item.x, item.y) = cursor.advance();
    }
}

/// 次の文字を置く位置 (本の `cursor_x, cursor_y`)。
struct Cursor {
    x: f32,
    y: f32,
    width: f32,
}

impl Cursor {
    /// 幅 `width` の画面の、左上の最初の位置。
    fn new(width: f32) -> Self {
        Self {
            x: HSTEP,
            y: VSTEP,
            width,
        }
    }

    /// 今の位置を返し、次の文字の位置に進める。右端に近づいたら次の行に折り返す。
    fn advance(&mut self) -> (f32, f32) {
        let position = (self.x, self.y);
        self.x += HSTEP;
        if self.x >= self.width - HSTEP {
            self.y += VSTEP;
            self.x = HSTEP;
        }
        position
    }
}

/// ページ全体の高さ。最後の行の下にも、最初の行の上と同じ `VSTEP` の余白を空ける。
///
/// 項目は上の行から順に並んでいるので、最後の項目がいちばん下にある。
pub fn page_height(display_list: &[DisplayItem]) -> f32 {
    display_list.last().map_or(0.0, |item| item.y + VSTEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(x: f32, y: f32, c: char) -> DisplayItem {
        DisplayItem { x, y, c }
    }

    #[test]
    fn places_characters_from_left_to_right() {
        assert_eq!(
            layout("日本a", WIDTH),
            [
                item(HSTEP, VSTEP, '日'),
                item(HSTEP * 2.0, VSTEP, '本'),
                item(HSTEP * 3.0, VSTEP, 'a'),
            ]
        );
    }

    #[test]
    fn wraps_before_right_edge() {
        // 1 行に入るのは、x が WIDTH - HSTEP に届く手前まで (13, 26, ..., 780 の 60 文字)
        let per_line = ((WIDTH - HSTEP) / HSTEP).ceil() as usize - 1;
        assert_eq!(per_line, 60);
        let display_list = layout(&"あ".repeat(per_line + 1), WIDTH);
        assert_eq!(display_list[per_line - 1], item(HSTEP * 60.0, VSTEP, 'あ'));
        assert_eq!(display_list[per_line], item(HSTEP, VSTEP * 2.0, 'あ'));
    }

    #[test]
    fn wraps_at_the_given_width() {
        // 幅 100 なら x が 87 に届く手前まで (13, 26, ..., 78 の 6 文字)
        let display_list = layout(&"a".repeat(7), 100.0);
        assert_eq!(display_list[5], item(HSTEP * 6.0, VSTEP, 'a'));
        assert_eq!(display_list[6], item(HSTEP, VSTEP * 2.0, 'a'));
        // 極端に狭くても止まらず、1 行に 1 文字ずつ並ぶ
        assert_eq!(
            layout("ab", 0.0),
            [item(HSTEP, VSTEP, 'a'), item(HSTEP, VSTEP * 2.0, 'b')]
        );
    }

    #[test]
    fn treats_newline_as_a_character_like_the_book() {
        // 改行で行を変えるのは練習問題 2-1 で扱う
        assert_eq!(layout("a\nb", WIDTH)[1], item(HSTEP * 2.0, VSTEP, '\n'));
    }

    #[test]
    fn allocates_exactly_one_item_per_character() {
        let display_list = layout("日本語のテキスト", WIDTH);
        assert_eq!(display_list.len(), 8);
        assert_eq!(display_list.capacity(), 8);
        assert!(layout("", WIDTH).is_empty());
    }

    #[test]
    fn relayout_gives_the_same_result_as_layout() {
        let text = "日本語のテキストと text".repeat(20);
        let mut display_list = layout(&text, WIDTH);
        relayout(&mut display_list, 200.0);
        assert_eq!(display_list, layout(&text, 200.0));
        // 幅 200 なら 1 行に 14 文字 (13, 26, ..., 182) なので、280 文字は 20 行
        assert_eq!(display_list.last().map(|item| item.y), Some(VSTEP * 20.0));
        relayout(&mut display_list, WIDTH);
        assert_eq!(display_list, layout(&text, WIDTH));
    }

    #[test]
    fn measures_page_height_with_bottom_margin() {
        assert_eq!(page_height(&[]), 0.0);
        let display_list = layout(&"a".repeat(7), 100.0);
        // 2 行目の中心 (36) の下に VSTEP の余白
        assert_eq!(page_height(&display_list), VSTEP * 3.0);
    }
}
