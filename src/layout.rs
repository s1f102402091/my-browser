//! テキストの配置 (本の `layout`)。どの文字をどこに描くかを決め、描画の一覧を作る。
//!
//! ウィンドウや描画とは切り離してあるので、画面のない環境 (CI) でもテストできる。
//! 座標は、画面の拡大率を掛ける前の大きさ (論理ピクセル) で表す。

/// ウィンドウの幅と高さ (本の `WIDTH, HEIGHT`)。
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

/// テキストを 1 文字ずつ左から右へ並べ、右端に近づいたら次の行に折り返す。
///
/// 項目は文字の数だけ作るので、最初に文字の数を数えて、その大きさの領域を一度で確保する
/// (伸ばしながら追加すると、最大で 2 倍近い領域を使うため)。
pub fn layout(text: &str) -> Vec<DisplayItem> {
    let mut display_list = Vec::with_capacity(text.chars().count());
    let mut cursor_x = HSTEP;
    let mut cursor_y = VSTEP;
    for c in text.chars() {
        display_list.push(DisplayItem {
            x: cursor_x,
            y: cursor_y,
            c,
        });
        cursor_x += HSTEP;
        if cursor_x >= WIDTH - HSTEP {
            cursor_y += VSTEP;
            cursor_x = HSTEP;
        }
    }
    display_list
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
            layout("日本a"),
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
        let display_list = layout(&"あ".repeat(per_line + 1));
        assert_eq!(display_list[per_line - 1], item(HSTEP * 60.0, VSTEP, 'あ'));
        assert_eq!(display_list[per_line], item(HSTEP, VSTEP * 2.0, 'あ'));
    }

    #[test]
    fn treats_newline_as_a_character_like_the_book() {
        // 改行で行を変えるのは練習問題 2-1 で扱う
        assert_eq!(layout("a\nb")[1], item(HSTEP * 2.0, VSTEP, '\n'));
    }

    #[test]
    fn allocates_exactly_one_item_per_character() {
        let display_list = layout("日本語のテキスト");
        assert_eq!(display_list.len(), 8);
        assert_eq!(display_list.capacity(), 8);
        assert!(layout("").is_empty());
    }
}
