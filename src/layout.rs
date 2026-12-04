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

/// 段落の区切り (空白だけの行) で、行の間隔に足す量 (練習問題 2-1)。
/// 段落の間は `VSTEP` の 1.5 倍になる。
const PARAGRAPH_GAP: f32 = VSTEP / 2.0;

/// 描画の一覧の 1 項目。`(x, y)` を中心に、文字 `c` を描く
/// (本の `(cursor_x, cursor_y, c)`。中心に描くのは tkinter の `create_text` と同じ)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayItem {
    pub x: f32,
    pub y: f32,
    pub c: char,
}

/// 行をどちらに寄せるか (練習問題 2-7)。
///
/// どちらでも、行の中の文字は左から右に並べる。右から左に書く文字 (ヘブライ文字や
/// アラビア文字) の並べ方は、まだ扱わない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    /// 左から右に書く言語 (左に寄せる)。
    #[default]
    Ltr,
    /// 右から左に書く言語 (右に寄せる。コマンドラインの `--rtl`)。
    Rtl,
}

/// テキストを 1 文字ずつ左から右へ並べ、幅 `width` の右端に近づいたら次の行に折り返す。
/// 改行では次の行に移り、空白だけの行は段落の区切りとして少し空ける (練習問題 2-1)。
///
/// 項目は文字の数だけ作るので、最初に文字の数を数えて、その大きさの領域を一度で確保する
/// (伸ばしながら追加すると、最大で 2 倍近い領域を使うため)。改行も描かない項目として残し、
/// 並べ直すときに使う。
pub fn layout(text: &str, width: f32, direction: Direction) -> Vec<DisplayItem> {
    let mut display_list = Vec::with_capacity(text.chars().count());
    display_list.extend(text.chars().map(|c| DisplayItem { x: 0.0, y: 0.0, c }));
    relayout(&mut display_list, width, direction);
    display_list
}

/// 描画の一覧を、幅 `width` で並べ直す (練習問題 2-3)。`layout` も、これで位置を決める。
///
/// 本はテキストをもう一度 `layout` に渡すが、一覧の項目は文字の順に並び、文字そのものも持っている
/// ので、位置だけを付け直せば同じ結果になる。並べる前のテキストを持ち続けずに済み、
/// 領域も確保し直さない。
pub fn relayout(display_list: &mut [DisplayItem], width: f32, direction: Direction) {
    let mut cursor = Cursor::new(width);
    for item in display_list.iter_mut() {
        (item.x, item.y) = cursor.advance(item.c);
    }
    if direction == Direction::Rtl {
        align_right(display_list, width);
    }
}

/// 行ごとに、見える文字の右端が、右端から `HSTEP` のところに来るようにずらす (練習問題 2-7)。
///
/// 左に寄せたときの左の余白と同じ幅を、右に空ける。行末の空白は、寄せる幅に数えない。
/// 一覧は上の行から順に並び、同じ行の項目は同じ `y` を持つ。
fn align_right(display_list: &mut [DisplayItem], width: f32) {
    for line in display_list.chunk_by_mut(|a, b| a.y == b.y) {
        let right = line
            .iter()
            .rev()
            .find(|item| !item.c.is_whitespace() && !item.c.is_control())
            .map(|item| item.x);
        // 空白だけの行は、見えるものがないので動かさない
        let Some(right) = right else {
            continue;
        };
        // 極端に狭い画面で左にはみ出さないよう、左には動かさない
        let shift = (width - HSTEP - right).max(0.0);
        for item in line {
            item.x += shift;
        }
    }
}

/// 次の文字を置く位置 (本の `cursor_x, cursor_y`) と、改行の扱いに使う行の状態。
struct Cursor {
    x: f32,
    y: f32,
    width: f32,
    /// 今の行 (前の改行から後) に、空白以外の文字がある。
    line_has_text: bool,
    /// 今の段 (画面の上の 1 行。折り返すと次の段に移る) に、空白以外の文字がある。
    row_has_text: bool,
    /// 前の文字のある行のあとに、段落の区切りの間隔をもう空けた (ページの最初も空けない)。
    gap_added: bool,
}

impl Cursor {
    /// 幅 `width` の画面の、左上の最初の位置。
    fn new(width: f32) -> Self {
        Self {
            x: HSTEP,
            y: VSTEP,
            width,
            line_has_text: false,
            row_has_text: false,
            gap_added: true,
        }
    }

    /// 文字 `c` を置く位置を返し、次の文字の位置に進める。右端に近づいたら次の行に折り返す。
    fn advance(&mut self, c: char) -> (f32, f32) {
        let position = (self.x, self.y);
        match c {
            '\n' => self.end_line(),
            // CR は幅を取らない (CRLF の改行を、LF と同じに見せる)
            '\r' => {}
            // 異体字セレクタやゼロ幅接合子なども、幅を取らない (練習問題 2-5)
            c if is_zero_width(c) => {}
            _ => {
                if !c.is_whitespace() {
                    self.line_has_text = true;
                    self.row_has_text = true;
                }
                self.x += HSTEP;
                if self.x >= self.width - HSTEP {
                    // 空白だけの行は高さを取らないので、右端まで来ても下げずに左端に戻るだけ
                    if self.line_has_text {
                        self.y += VSTEP;
                        self.row_has_text = false;
                    }
                    self.x = HSTEP;
                }
            }
        }
        position
    }

    /// 改行で行を終え、次の行の左端に移る (練習問題 2-1)。
    ///
    /// 空白だけの行は高さを取らず、いくつ続いても、まとめて段落の区切りとして
    /// `PARAGRAPH_GAP` だけ空ける (HTML のタグの間の改行や字下げで、大きな空きができないように)。
    fn end_line(&mut self) {
        if self.line_has_text {
            // 折り返した直後 (次の段に空白しか置いていない) なら、もう次の行にいる
            if self.row_has_text {
                self.y += VSTEP;
            }
            self.gap_added = false;
        } else if !self.gap_added {
            self.y += PARAGRAPH_GAP;
            self.gap_added = true;
        }
        self.x = HSTEP;
        self.line_has_text = false;
        self.row_has_text = false;
    }
}

/// 前の文字を絵文字として表示する印 (異体字セレクタ 16、U+FE0F)。例: ☀️ は ☀ と U+FE0F。
pub const EMOJI_PRESENTATION: char = '\u{FE0F}';

/// 幅を取らず、描かない文字か (練習問題 2-5)。
///
/// 異体字セレクタ (U+FE00〜U+FE0F・U+E0100〜U+E01EF)、ゼロ幅の空白や接合子 (U+200B〜U+200F)、
/// 見えない演算子など (U+2060〜U+2064)、バイト順マーク (U+FEFF)。どれも前後の文字の見た目を
/// 変えるための文字で、それだけを描くと「該当する文字なし」の四角になる。
pub fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{2060}'..='\u{2064}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0100}'..='\u{E01EF}'
    )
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

    /// 左に寄せて並べる。
    fn ltr(text: &str, width: f32) -> Vec<DisplayItem> {
        layout(text, width, Direction::Ltr)
    }

    /// 文字 `c` が最初に出てくる項目。
    fn find(display_list: &[DisplayItem], c: char) -> DisplayItem {
        *display_list.iter().find(|item| item.c == c).unwrap()
    }

    #[test]
    fn places_characters_from_left_to_right() {
        assert_eq!(
            ltr("日本a", WIDTH),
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
        let display_list = ltr(&"あ".repeat(per_line + 1), WIDTH);
        assert_eq!(display_list[per_line - 1], item(HSTEP * 60.0, VSTEP, 'あ'));
        assert_eq!(display_list[per_line], item(HSTEP, VSTEP * 2.0, 'あ'));
    }

    #[test]
    fn wraps_at_the_given_width() {
        // 幅 100 なら x が 87 に届く手前まで (13, 26, ..., 78 の 6 文字)
        let display_list = ltr(&"a".repeat(7), 100.0);
        assert_eq!(display_list[5], item(HSTEP * 6.0, VSTEP, 'a'));
        assert_eq!(display_list[6], item(HSTEP, VSTEP * 2.0, 'a'));
        // 極端に狭くても止まらず、1 行に 1 文字ずつ並ぶ
        assert_eq!(
            ltr("ab", 0.0),
            [item(HSTEP, VSTEP, 'a'), item(HSTEP, VSTEP * 2.0, 'b')]
        );
    }

    #[test]
    fn starts_new_line_at_newline() {
        let display_list = ltr("ab\ncd", WIDTH);
        // 改行は描かない項目として、行の終わりに残る
        assert_eq!(display_list[2], item(HSTEP * 3.0, VSTEP, '\n'));
        assert_eq!(display_list[3], item(HSTEP, VSTEP * 2.0, 'c'));
        assert_eq!(display_list.len(), 5);
    }

    #[test]
    fn turns_blank_lines_into_one_paragraph_gap() {
        // 空行が 1 つでも 3 つでも、段落の間は VSTEP の 1.5 倍
        let one = ltr("a\n\nb", WIDTH);
        let three = ltr("a\n\n\n\nb", WIDTH);
        assert_eq!(
            find(&one, 'b'),
            item(HSTEP, VSTEP * 2.0 + PARAGRAPH_GAP, 'b')
        );
        assert_eq!(find(&three, 'b'), find(&one, 'b'));
        // 空白やタブだけの行も空行として扱う (字下げされた HTML のタグの間など)
        let indented = ltr("a\n  \t\n   \nb", WIDTH);
        assert_eq!(find(&indented, 'b'), find(&one, 'b'));
        // 1 つの改行では間を空けない
        assert_eq!(
            find(&ltr("a\nb", WIDTH), 'b'),
            item(HSTEP, VSTEP * 2.0, 'b')
        );
    }

    #[test]
    fn does_not_leave_gap_at_top() {
        assert_eq!(
            find(&ltr("\n\n  \nab", WIDTH), 'a'),
            item(HSTEP, VSTEP, 'a')
        );
    }

    #[test]
    fn newline_right_after_wrapping_does_not_add_empty_line() {
        // 1 行にちょうど 60 文字並べて折り返した直後の改行では、もう 1 行下げない
        let display_list = ltr(&format!("{}\nb", "a".repeat(60)), WIDTH);
        assert_eq!(find(&display_list, 'b'), item(HSTEP, VSTEP * 2.0, 'b'));
    }

    #[test]
    fn trailing_spaces_after_wrapping_do_not_add_empty_line() {
        // 折り返した次の段に空白しかないまま改行しても、空の段を作らない
        let display_list = ltr(&format!("{}  \nb", "a".repeat(60)), WIDTH);
        assert_eq!(find(&display_list, 'b'), item(HSTEP, VSTEP * 2.0, 'b'));
    }

    #[test]
    fn long_blank_lines_take_no_height() {
        // 幅 200 (1 行 14 文字) より長い字下げだけの行も、高さを取らない
        let display_list = ltr(
            &format!("a\n{}\n{}b", " ".repeat(30), " ".repeat(20)),
            200.0,
        );
        let b = find(&display_list, 'b');
        assert_eq!(b.y, VSTEP * 2.0 + PARAGRAPH_GAP);
        // 行頭の長い空白は、右端まで来たら左端に戻る (20 個なら 14 個目で戻り、b は 7 文字目)
        assert_eq!(b.x, HSTEP * 7.0);
    }

    #[test]
    fn zero_width_characters_take_no_space() {
        // ☀️ (☀ + U+FE0F) の次の文字は、☀ だけのときと同じ位置
        assert_eq!(
            find(&ltr("☀\u{FE0F}a", WIDTH), 'a'),
            find(&ltr("☀a", WIDTH), 'a')
        );
        // 👨‍👩 (👨 + ゼロ幅接合子 + 👩) は 2 文字分
        assert_eq!(
            find(&ltr("👨\u{200D}👩", WIDTH), '👩'),
            item(HSTEP * 2.0, VSTEP, '👩')
        );
        // バイト順マークで始まるファイルでも、最初の文字は左端
        assert_eq!(find(&ltr("\u{FEFF}a", WIDTH), 'a'), item(HSTEP, VSTEP, 'a'));
        assert!(is_zero_width(EMOJI_PRESENTATION));
        assert!(!is_zero_width(' '));
        assert!(!is_zero_width('😀'));
    }

    #[test]
    fn carriage_return_takes_no_space() {
        // CRLF の改行は、LF だけのときと同じ位置になる
        let crlf = ltr("ab\r\ncd\r\n\r\ne", WIDTH);
        let lf = ltr("ab\ncd\n\ne", WIDTH);
        for c in ['c', 'd', 'e'] {
            assert_eq!(find(&crlf, c), find(&lf, c));
        }
        assert_eq!(
            find(&ltr("a\rb", WIDTH), 'b'),
            item(HSTEP * 2.0, VSTEP, 'b')
        );
    }

    #[test]
    fn aligns_lines_to_the_right_for_rtl() {
        let display_list = layout("ab\ncd e  \n", 200.0, Direction::Rtl);
        // 行の最後の見える文字の中心が、右端から HSTEP (200 - 13 = 187) に来る
        assert_eq!(find(&display_list, 'a'), item(174.0, VSTEP, 'a'));
        assert_eq!(find(&display_list, 'b'), item(187.0, VSTEP, 'b'));
        // 行の中は左から右のまま。行末の空白は寄せる幅に数えない
        assert_eq!(find(&display_list, 'c'), item(148.0, VSTEP * 2.0, 'c'));
        assert_eq!(find(&display_list, 'e'), item(187.0, VSTEP * 2.0, 'e'));
    }

    #[test]
    fn aligns_wrapped_lines_to_the_right_for_rtl() {
        // 幅 200 なら 1 行に 14 文字。折り返した行も、それぞれ右に寄せる
        let display_list = layout(&"a".repeat(15), 200.0, Direction::Rtl);
        assert_eq!(display_list[13], item(187.0, VSTEP, 'a'));
        assert_eq!(display_list[0], item(187.0 - HSTEP * 13.0, VSTEP, 'a'));
        assert_eq!(display_list[14], item(187.0, VSTEP * 2.0, 'a'));
    }

    #[test]
    fn never_shifts_left_in_tiny_windows_for_rtl() {
        // 幅 20 では 1 行 1 文字で、右に寄せる余地がない
        let display_list = layout("ab", 20.0, Direction::Rtl);
        assert_eq!(display_list[0], item(HSTEP, VSTEP, 'a'));
        assert_eq!(display_list[1], item(HSTEP, VSTEP * 2.0, 'b'));
    }

    #[test]
    fn allocates_exactly_one_item_per_character() {
        let display_list = ltr("日本語の\nテキスト", WIDTH);
        assert_eq!(display_list.len(), 9);
        assert_eq!(display_list.capacity(), 9);
        assert!(ltr("", WIDTH).is_empty());
    }

    #[test]
    fn relayout_gives_the_same_result_as_layout() {
        let text = "日本語のテキストと text\n\n  詩の行\r\n".repeat(20);
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut display_list = layout(&text, WIDTH, direction);
            relayout(&mut display_list, 200.0, direction);
            assert_eq!(display_list, layout(&text, 200.0, direction));
            relayout(&mut display_list, WIDTH, direction);
            assert_eq!(display_list, layout(&text, WIDTH, direction));
        }
        // 幅 200 なら 1 行に 14 文字 (13, 26, ..., 182) なので、280 文字は 20 行
        let display_list = ltr(&"日本語のテキストと text".repeat(20), 200.0);
        assert_eq!(display_list.last().map(|item| item.y), Some(VSTEP * 20.0));
    }

    #[test]
    fn measures_page_height_with_bottom_margin() {
        assert_eq!(page_height(&[]), 0.0);
        let display_list = ltr(&"a".repeat(7), 100.0);
        // 2 行目の中心 (36) の下に VSTEP の余白
        assert_eq!(page_height(&display_list), VSTEP * 3.0);
    }
}
