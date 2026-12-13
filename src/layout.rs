//! テキストの配置 (本の `Layout`)。単語をどこに、どのフォントで描くかを決め、描画の一覧を作る。
//!
//! 第3章で、1 文字ずつ同じ間隔で並べる方法から、単語ごとに幅を測って並べる方法に変える。
//! 第4章で、トークンの列ではなく HTML の木 (`html::Tree`) をたどって並べるように変える。
//! 幅と高さはフォントで測るが、測り方 (`Measure`) は外から受け取るので、フォントのない環境 (CI)
//! でも固定の幅でテストできる。座標は、画面の拡大率を掛ける前の大きさ (論理ピクセル) で表す。

use unicode_linebreak::linebreaks;

use crate::html::{Element, Tree, Visit};
use crate::lex::is_space;

/// ウィンドウを開くときの幅と高さ (本の `WIDTH, HEIGHT`)。開いたあとは大きさを変えられる
/// (練習問題 2-3)。
pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 600.0;

/// 左右の余白と、ページの上下の余白・段落の間隔 (本の `HSTEP, VSTEP`)。
pub const HSTEP: f32 = 13.0;
pub const VSTEP: f32 = 18.0;

/// 本文の文字の大きさ (ポイント。本の `self.size = 12`)。
const BASE_SIZE: i32 = 12;

/// `<small>` と `<big>` で文字の大きさを変える量 (ポイント。本と同じ)。
const SMALL_STEP: i32 = 2;
const BIG_STEP: i32 = 4;

/// 描く文字の大きさの範囲 (ポイント)。`<big>` や `<small>` を何重にしても、この範囲に収める。
/// 細工されたページの巨大な字形で、描くのが極端に遅くなったり、メモリを使ったりしないように。
const MIN_SIZE: u8 = 1;
const MAX_SIZE: u8 = 96;

/// 1 ポイントのピクセル数。tkinter は、画面が 96 dpi のとき 1 ポイントを 96 / 72 ピクセルとして
/// 描く (本の画面の大きさ)。本文の 12 ポイントは 16 ピクセルになる。
const PIXELS_PER_POINT: f32 = 96.0 / 72.0;

/// 行の高さを、アセントとディセントの何倍にするか (本の `1.25`)。
const LEADING: f32 = 1.25;

/// 行をどちらに寄せるか (練習問題 2-7)。
///
/// どちらでも、行の中の単語は左から右に並べる。右から左に書く文字 (ヘブライ文字や
/// アラビア文字) の並べ方は、まだ扱わない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    /// 左から右に書く言語 (左に寄せる)。
    #[default]
    Ltr,
    /// 右から左に書く言語 (右に寄せる。コマンドラインの `--rtl`)。
    Rtl,
}

/// 文字の太さ (本の `weight`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Weight {
    #[default]
    Normal,
    Bold,
}

/// 文字の傾き (本の `style`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// 傾けない (本の `"roman"`)。
    #[default]
    Roman,
    Italic,
}

/// 単語を描くフォントの大きさ・太さ・傾き (本の `tkinter.font.Font` の引数)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Font {
    /// 大きさ (ポイント)。
    pub size: u8,
    pub weight: Weight,
    pub style: Style,
    /// 等幅のフォントで描くか (`<pre>` の中。練習問題 3-5)。
    pub monospace: bool,
}

impl Font {
    /// 1 em の大きさ (論理ピクセル)。
    pub fn pixels(self) -> f32 {
        f32::from(self.size) * PIXELS_PER_POINT
    }
}

/// フォントのアセントとディセント (本の `font.metrics()`)。どちらもベースラインからの距離で、
/// 正の値 (論理ピクセル)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
}

/// 文字の幅と高さを測る (本の `font.measure` と `font.metrics`)。
pub trait Measure {
    /// `text` を `font` で描いたときの幅 (論理ピクセル)。
    fn measure(&self, text: &str, font: Font) -> f32;
    /// `font` のアセントとディセント。
    fn metrics(&self, font: Font) -> Metrics;
}

/// 描画の一覧 (本の `display_list`)。
///
/// 本の一覧の項目は `(x, y, 単語, フォント)` で、単語ごとに文字列を作る。日本語は 1 文字ずつが
/// 単語になるので、そのままでは大きなページで文字列が数万個になる (ja.wikipedia の「日本」で
/// 約 +9 MB の見積もり)。そこで単語の文字は 1 本の文字列 `text` に順につなげて持ち、項目には
/// 位置と範囲とフォントだけを持たせる。
///
/// ウィンドウの大きさを変えたら、この一覧の単語を並べ直す (練習問題 2-3。HTML の木は持ち続け
/// ない)。読み込んだページの本文より長く使うので、借用ではなく所有する。
#[derive(Debug, Default)]
pub struct DisplayList {
    /// 単語の文字を、並べる順につなげたもの (単語の間の空白は含まない)。
    text: String,
    items: Vec<DisplayItem>,
    /// 最後の単語のあとにあった区切り (並べ直すときに、ページの高さを同じにするため)。
    end: Gap,
    /// ページ全体の高さ。
    height: f32,
}

impl DisplayList {
    /// 項目と、その単語を、並べた順に返す。
    pub fn iter(&self) -> impl Iterator<Item = (&DisplayItem, &str)> {
        (0..self.items.len()).map(|i| (&self.items[i], word(&self.text, &self.items, i)))
    }

    /// 項目の一覧。上の行から順に並んでいる (同じ行の中は左から順)。
    pub fn items(&self) -> &[DisplayItem] {
        &self.items
    }

    /// ページ全体の高さ。最後の行の下にも、最初の行の上と同じ `VSTEP` の余白を空ける。
    pub fn height(&self) -> f32 {
        self.height
    }
}

/// 描画の一覧の 1 項目。左上が `(x, y)` になるように (本の `anchor='nw'`)、単語を `font()` で描く。
///
/// 日本語のページでは項目が数万個になるので、16 バイトに収める。フォントの太さと傾きは、
/// 上付き・中央寄せの印と一緒に 1 バイトのビット (`Flags`) にまとめ、`font()` で組み立てる。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayItem {
    pub x: f32,
    pub y: f32,
    /// 一覧の `text` の中で、単語が始まる位置。単語は次の項目の始まり (最後なら `text` の終わり)
    /// まで続く。
    start: u32,
    /// 文字の大きさ (ポイント)。
    size: u8,
    flags: Flags,
    /// 前の単語とのあいだにあった区切り。
    gap: Gap,
}

impl DisplayItem {
    /// 単語を描くフォント。
    pub fn font(&self) -> Font {
        Font {
            size: self.size,
            weight: if self.flags.has(Flags::BOLD) {
                Weight::Bold
            } else {
                Weight::Normal
            },
            style: if self.flags.has(Flags::ITALIC) {
                Style::Italic
            } else {
                Style::Roman
            },
            monospace: self.flags.has(Flags::MONOSPACE),
        }
    }

    /// `<sup>` の中の深さ (練習問題 3-2)。上付き文字でなければ 0。
    fn superscript(&self) -> u8 {
        self.flags.superscript()
    }

    /// 中央に寄せる題名の中の単語か (練習問題 3-1)。
    fn centered(&self) -> bool {
        self.flags.has(Flags::CENTER)
    }

    /// 単語の後ろ (行末) にハイフンを描くか (練習問題 3-3)。ソフトハイフンのところで折り返した
    /// 行の、最後の単語だけ。
    pub fn hyphenated(&self) -> bool {
        self.flags.has(Flags::HYPHENATED)
    }

    /// 行の高さを決めるときに使う、ベースラインから上端と下端までの距離。
    ///
    /// 上付き文字は、上端をふつうの文字 (`<sup>` の外のフォント) の上端にそろえ、行の高さも
    /// ふつうの文字で決める (上付き文字だけの行も、ふつうの行と同じ高さにする)。入れ子の上付き文字
    /// も、外側の上付き文字と同じく、ふつうの文字の上端にそろえる。上付き文字の下端がふつうの文字の
    /// 下端より下に出るときだけ、そこまでを下端とする。
    fn extent(&self, measure: &impl Measure) -> Metrics {
        let own = measure.metrics(self.font());
        let depth = self.superscript();
        if depth == 0 {
            return own;
        }
        let outer = measure.metrics(outer(self.font(), depth));
        Metrics {
            ascent: outer.ascent,
            descent: outer.descent.max(own.ascent + own.descent - outer.ascent),
        }
    }
}

/// 深さ `depth` の上付き文字 `font` の、`<sup>` の外のふつうの文字のフォント (1 段ごとに大きさが
/// 2 倍)。上付き文字の大きさは端数を切り捨てているので、元の大きさとは 1 ポイントほど違うことがある。
fn outer(font: Font, depth: u8) -> Font {
    let size = (u32::from(font.size) << depth).min(u32::from(MAX_SIZE));
    Font {
        size: u8::try_from(size).expect("u8 の範囲に収めた"),
        ..font
    }
}

/// 項目の太さ・傾き・中央寄せの印と、上付き文字の深さ (1 バイト)。
///
/// 下の 3 ビットが印、その上の 2 ビットが `<sup>` の深さ (0〜3。4 段より深い入れ子も 3 とする)、
/// その上の 2 ビットがソフトハイフンの印 (練習問題 3-3)、最上位のビットが等幅のフォントの印
/// (練習問題 3-5)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Flags(u8);

impl Flags {
    const BOLD: u8 = 0b001;
    const ITALIC: u8 = 0b010;
    /// 中央に寄せる題名の中 (練習問題 3-1)。
    const CENTER: u8 = 0b100;
    const SUPERSCRIPT_SHIFT: u32 = 3;
    /// 単語がソフトハイフン (U+00AD) で終わる (後ろで折り返すなら、ハイフンを描く)。
    const SOFT_HYPHEN: u8 = 0b010_0000;
    /// ソフトハイフンのところで折り返したので、行末にハイフンを描く。ウィンドウの幅で変わるので、
    /// 並べるたびに付け直す。
    const HYPHENATED: u8 = 0b100_0000;
    /// `<pre>` の中なので、等幅のフォントで描く (練習問題 3-5)。
    const MONOSPACE: u8 = 0b1000_0000;
    /// 数えられる `<sup>` の深さ。
    const MAX_SUPERSCRIPT: u8 = 3;

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    fn with(self, flag: u8, on: bool) -> Self {
        if on {
            Self(self.0 | flag)
        } else {
            Self(self.0 & !flag)
        }
    }

    fn superscript(self) -> u8 {
        (self.0 >> Self::SUPERSCRIPT_SHIFT) & Self::MAX_SUPERSCRIPT
    }

    /// `<sup>` の深さを `depth` にする (3 より深ければ 3)。
    fn with_superscript(self, depth: u32) -> Self {
        let depth =
            u8::try_from(depth.min(u32::from(Self::MAX_SUPERSCRIPT))).expect("3 以下に収めた");
        Self(self.0 | depth << Self::SUPERSCRIPT_SHIFT)
    }
}

/// 一覧の `i` 番目の単語。
fn word<'t>(text: &'t str, items: &[DisplayItem], i: usize) -> &'t str {
    let start = items[i].start as usize;
    let end = items
        .get(i + 1)
        .map_or(text.len(), |next| next.start as usize);
    &text[start..end]
}

/// 単語の前にあった区切り。並べ直すときにも同じところで空白を入れ、行を変えるために持つ。
///
/// 項目を 16 バイトに収めるため、1 バイトに詰める。最下位のビットが空白、次のビットが改行
/// (`<br>` か `</p>`)、その次が「ここでは折り返さない」の印、残りの 5 ビットが段落の終わり
/// (`</p>`) の数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Gap(u8);

impl Gap {
    const SPACE: u8 = 0b001;
    const LINE_BREAK: u8 = 0b010;
    /// 前の単語との間では折り返さない (スモールキャップで分けた単語の途中や、`<pre>` の行の途中。
    /// 練習問題 3-4・3-5)。
    const NO_BREAK: u8 = 0b100;
    const PARAGRAPH_SHIFT: u32 = 3;
    /// 数えられる段落の終わりの数。これより多く続いても、空ける間隔は増やさない。
    const MAX_PARAGRAPHS: u8 = u8::MAX >> Self::PARAGRAPH_SHIFT;

    fn space(self) -> bool {
        self.0 & Self::SPACE != 0
    }

    fn line_break(self) -> bool {
        self.0 & Self::LINE_BREAK != 0
    }

    fn paragraphs(self) -> u8 {
        self.0 >> Self::PARAGRAPH_SHIFT
    }

    fn with_space(self) -> Self {
        Self(self.0 | Self::SPACE)
    }

    fn with_line_break(self) -> Self {
        Self(self.0 | Self::LINE_BREAK)
    }

    fn no_break(self) -> bool {
        self.0 & Self::NO_BREAK != 0
    }

    fn with_no_break(self) -> Self {
        Self(self.0 | Self::NO_BREAK)
    }

    /// 段落の終わり (`</p>`) を足す。本と同じく、行を変えてから `VSTEP` だけ空ける。
    fn with_paragraph(self) -> Self {
        let count = (self.paragraphs() + 1).min(Self::MAX_PARAGRAPHS);
        Self(self.0 | Self::LINE_BREAK).with_paragraphs(count)
    }

    fn with_paragraphs(self, count: u8) -> Self {
        let flags = self.0 & (Self::SPACE | Self::LINE_BREAK | Self::NO_BREAK);
        Self(flags | count << Self::PARAGRAPH_SHIFT)
    }
}

/// HTML の木の単語を並べて、描画の一覧を作る (本の `Layout(tree).display_list`)。
///
/// 文字の幅と高さは `measure` で測り、幅 `width` の右端の手前で折り返す。
///
/// 木は 2 回たどる。1 回目で単語の数と文字の量を数え、その大きさの領域を一度で確保してから、
/// 2 回目で並べる (伸ばしながら足すと、最大で 2 倍近い領域を使うため。第2章と同じ考え方)。
/// 1 回目もタグの状態を含めて同じ `Layout` でたどるので、`<abbr>` や `<pre>` で単語の分け方が
/// 変わっても数が合う。
pub fn layout<M: Measure>(
    tree: &Tree<'_>,
    measure: &M,
    width: f32,
    direction: Direction,
) -> DisplayList {
    let mut counter = Layout::new(measure, width, direction);
    counter.count = Some(Count::default());
    counter.recurse(tree);
    let count = counter.count.unwrap_or_default();
    let mut layout = Layout::new(measure, width, direction);
    layout.display_list.items.reserve_exact(count.words);
    layout.display_list.text.reserve_exact(count.bytes);
    layout.recurse(tree);
    layout.finish()
}

/// 1 回目に数える、単語の数と、単語の文字のバイト数。
///
/// 単語の中の空白をまとめる分 (`push_collapsed`) は差し引かないので、バイト数は多めになりうる。
#[derive(Debug, Clone, Copy, Default)]
struct Count {
    words: usize,
    bytes: usize,
}

/// テキストを、折り返せる位置で区切った 1 区間。
struct Segment<'t> {
    /// 区間の前後の空白を除いたもの (空白だけの区間なら空)。
    word: &'t str,
    space_before: bool,
    space_after: bool,
}

/// テキストを、折り返せる位置ごとの区間に分ける。
///
/// 本は空白で単語に分ける (`text.split()`) が、日本語には空白がないので、Unicode の改行の規則
/// (UAX #14) で折り返せる位置ごとに分ける。英語などでは空白のあとが折り返せる位置なので、
/// 本と同じく単語ごとになる。
fn segments(text: &str) -> impl Iterator<Item = Segment<'_>> {
    let mut start = 0;
    linebreaks(text).map(move |(end, _)| {
        let segment = &text[start..end];
        start = end;
        Segment {
            word: segment.trim_matches(is_space),
            space_before: segment.starts_with(is_space),
            space_after: segment.ends_with(is_space),
        }
    })
}

/// 描画の一覧を、幅 `width` で並べ直す (練習問題 2-3)。
///
/// 本はトークンをもう一度 `Layout` に渡すが、一覧の項目は並べた順に単語とフォントと区切りを
/// 持っているので、位置だけを付け直せば同じ結果になる。
pub fn relayout<M: Measure>(
    display_list: &mut DisplayList,
    measure: &M,
    width: f32,
    direction: Direction,
) {
    let DisplayList {
        text,
        items,
        end,
        height,
    } = display_list;
    let mut lines = Lines::new(measure, width, direction);
    for i in 0..items.len() {
        lines.place(text, items, i);
    }
    *height = lines.finish(items, *end);
}

/// HTML の木をたどって単語に分け、描画の一覧に足す (本の `Layout` の、タグとテキストを
/// 読む部分)。行に並べるのは `Lines` に任せる。
struct Layout<'m, M> {
    display_list: DisplayList,
    lines: Lines<'m, M>,
    weight: Weight,
    style: Style,
    /// 文字の大きさ (ポイント)。閉じタグで元に戻せるよう、範囲に収める前の値を持つ。
    size: i32,
    /// `<sup>` の中の深さ (練習問題 3-2)。1 段ごとに大きさを半分にする。
    superscript: u32,
    /// `<h1 class="title">` の中か (練習問題 3-1)。
    title: bool,
    /// `<abbr>` の中か (練習問題 3-4)。
    abbr: bool,
    /// `<pre>` の中の状態 (練習問題 3-5)。`<pre>` の外なら `None`。
    pre: Option<Pre>,
    /// 次の単語の前にある区切り。
    gap: Gap,
    /// 表示しない要素 (`HIDDEN_TAGS`) の中の深さ。0 でなければ、中のテキストもタグも無視する。
    hidden: usize,
    /// 単語を並べずに数えるだけのとき (`layout` の 1 回目) の数。
    count: Option<Count>,
}

/// 中身を表示しない要素 (#25)。`<head>` の中の `<title>` や、`<script>` の JavaScript、`<style>` の
/// CSS が本文に並ばないようにする (本では練習問題 5-2 と 6-6 で扱う)。JavaScript を動かさないので、
/// `<body>` の中の `<noscript>` は表示する (`<head>` の中のものは、`<head>` ごと表示しない)。
const HIDDEN_TAGS: [&str; 3] = ["head", "script", "style"];

/// `<pre>` の中の状態 (練習問題 3-5)。
#[derive(Debug, Clone, Copy)]
struct Pre {
    /// `<pre>` の直後で、まだ何も読んでいない (直後の改行は 1 つだけ無視する。HTML の決まり)。
    at_start: bool,
    /// 今の行に、まだ単語を置いていない (空行は、空の単語を置いて 1 行分空ける)。
    line_empty: bool,
    /// 今の行の、何文字目まで来たか (タブを次の 8 の倍数の位置まで空白で埋めるため)。
    column: usize,
}

impl Pre {
    fn new() -> Self {
        Self {
            at_start: true,
            line_empty: true,
            column: 0,
        }
    }
}

/// タブを空白で埋める間隔 (`<pre>` の中。ブラウザの既定の `tab-size: 8` と同じ)。
const TAB_SIZE: usize = 8;

/// スモールキャップの小文字を描く大きさの割合 (練習問題 3-4)。Chrome が、フォントにスモールキャップが
/// ないときに使う割合と同じ。
const SMALL_CAPS_PERCENT: i32 = 70;

impl<'m, M: Measure> Layout<'m, M> {
    fn new(measure: &'m M, width: f32, direction: Direction) -> Self {
        Self {
            display_list: DisplayList::default(),
            lines: Lines::new(measure, width, direction),
            weight: Weight::Normal,
            style: Style::Roman,
            size: BASE_SIZE,
            superscript: 0,
            title: false,
            abbr: false,
            pre: None,
            gap: Gap::default(),
            hidden: 0,
            count: None,
        }
    }

    /// 木をたどって、要素とテキストを順に読む (本の `Layout.recurse`)。
    ///
    /// 本は再帰でたどるが、深い入れ子でスタックがあふれないよう、`walk` で再帰せずに同じ順番で
    /// たどる (`open_tag`・子・`close_tag` の順)。
    fn recurse(&mut self, tree: &Tree<'_>) {
        for visit in tree.root().walk() {
            match visit {
                Visit::Open(element) => self.open_tag(element),
                Visit::Text(text) => self.text(text),
                Visit::Close(element) => self.close_tag(element),
            }
        }
    }

    /// テキストを単語に分けて並べる (本の `recurse` の、`Text` の節を読む部分)。
    fn text(&mut self, text: &str) {
        if self.hidden > 0 {
            return;
        }
        if self.pre.is_some() {
            self.preformatted(text);
            return;
        }
        for segment in segments(text) {
            self.segment(&segment);
        }
    }

    /// 開きタグで、文字の太さ・傾き・大きさを変えたり、行を変えたりする (本の `open_tag`)。
    ///
    /// 対応するのは本と同じタグと、練習問題の `<h1 class="title">`・`<sup>`・`<abbr>`・`<pre>` だけ。
    /// ほかのタグは無視する。
    fn open_tag(&mut self, element: Element<'_>) {
        self.end_pre_start();
        if self.hidden > 0 || HIDDEN_TAGS.iter().any(|tag| element.is(tag)) {
            self.hidden += 1;
            return;
        }
        let mut buffer = [0; NAME_BUFFER];
        match lowercase(element.tag(), &mut buffer) {
            b"i" => self.style = Style::Italic,
            b"b" => self.weight = Weight::Bold,
            b"small" => self.size = self.size.saturating_sub(SMALL_STEP),
            b"big" => self.size = self.size.saturating_add(BIG_STEP),
            b"br" => self.gap = self.gap.with_line_break(),
            b"sup" => self.superscript = self.superscript.saturating_add(1),
            // 本と同じく、属性がちょうど `class="title"` の `<h1>` だけを中央に寄せる。
            // `<h1>` で行が変わるのは第5章からなので、題名の前後で行を変え、題名だけの行にする
            b"h1" => {
                self.title = is_title(element);
                if self.title {
                    self.gap = self.gap.with_line_break();
                }
            }
            b"abbr" => self.abbr = true,
            // `<pre>` で行が変わるのも第5章からなので、`<pre>` の前後で行を変える
            b"pre" => {
                self.gap = self.gap.with_line_break();
                self.pre = Some(Pre::new());
            }
            _ => {}
        }
    }

    /// 閉じタグで、開きタグで変えたものを元に戻す (本の `close_tag`)。
    ///
    /// 木をたどるので、閉じタグを省いた要素も、親が閉じるところで閉じる。
    fn close_tag(&mut self, element: Element<'_>) {
        self.end_pre_start();
        if self.hidden > 0 {
            self.hidden -= 1;
            return;
        }
        let mut buffer = [0; NAME_BUFFER];
        match lowercase(element.tag(), &mut buffer) {
            b"i" => self.style = Style::Roman,
            b"b" => self.weight = Weight::Normal,
            b"small" => self.size = self.size.saturating_add(SMALL_STEP),
            b"big" => self.size = self.size.saturating_sub(BIG_STEP),
            b"p" => self.gap = self.gap.with_paragraph(),
            b"sup" => self.superscript = self.superscript.saturating_sub(1),
            b"h1" => {
                if self.title {
                    self.gap = self.gap.with_line_break();
                }
                self.title = false;
            }
            b"abbr" => self.abbr = false,
            // `<pre>` の中だったときだけ、行を変える
            b"pre" if self.pre.take().is_some() => self.gap = self.gap.with_line_break(),
            _ => {}
        }
    }

    /// `<pre>` の直後の改行を無視するのは、間にタグがないときだけ (練習問題 3-5)。
    fn end_pre_start(&mut self) {
        if let Some(pre) = &mut self.pre {
            pre.at_start = false;
        }
    }

    /// 折り返せる位置で区切った、テキストの 1 区間を読む。
    ///
    /// 前後の空白は単語の間の空白とし、本と同じく、いくつ続いても 1 つの空白にする
    /// (改行も空白として扱う)。空白は、元の HTML で空白があったところにだけ入れる (本は単語の
    /// たびに入れるので、「詳しくは<a>日本</a>を参照」の前後に空白ができてしまう)。
    fn segment(&mut self, segment: &Segment<'_>) {
        if segment.space_before {
            self.gap = self.gap.with_space();
        }
        if segment.word.is_empty() {
            return;
        }
        self.word(segment.word);
        if segment.space_after {
            self.gap = self.gap.with_space();
        }
    }

    /// `<pre>` の中のテキストを読む (練習問題 3-5)。空白はまとめずに残し、改行で行を変える。
    /// 行の途中では折り返さない。
    fn preformatted(&mut self, text: &str) {
        let Some(mut pre) = self.pre else {
            return;
        };
        let mut text = text;
        if pre.at_start {
            pre.at_start = false;
            text = text
                .strip_prefix("\r\n")
                .or_else(|| text.strip_prefix('\n'))
                .unwrap_or(text);
        }
        for (n, line) in text.split('\n').enumerate() {
            if n > 0 {
                // 空行は、空の単語を置いて 1 行分空ける (改行が続いても `flush` は空けないため)
                if pre.line_empty {
                    self.pre = Some(pre);
                    self.word("");
                }
                self.gap = self.gap.with_line_break();
                pre.line_empty = true;
                pre.column = 0;
            }
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            let line = expand_tabs(line, &mut pre.column);
            if !pre.line_empty {
                self.gap = self.gap.with_no_break();
            }
            pre.line_empty = false;
            self.pre = Some(pre);
            self.word(&line);
        }
        self.pre = Some(pre);
    }

    /// 単語を一覧に足して、行に並べる (本の `Layout.word`)。
    ///
    /// `<abbr>` の中では、小文字の部分を、小さい太字の大文字のスモールキャップにする
    /// (練習問題 3-4)。小文字の部分とそれ以外を別の項目にし、その間では折り返さない。
    fn word(&mut self, word: &str) {
        // 空の単語 (`<pre>` の空行) は、分けずにそのまま置く
        if !self.abbr || word.is_empty() {
            self.push_word(word, self.font());
            return;
        }
        let font = self.font();
        let small = Font {
            size: shrink(font.size, SMALL_CAPS_PERCENT),
            weight: Weight::Bold,
            ..font
        };
        let mut rest = word;
        let mut first = true;
        while let Some(c) = rest.chars().next() {
            let lower = c.is_lowercase();
            let end = rest
                .find(|c: char| c.is_lowercase() != lower)
                .unwrap_or(rest.len());
            let (run, after) = rest.split_at(end);
            if !first {
                self.gap = self.gap.with_no_break();
            }
            first = false;
            if lower {
                self.push_word(&run.to_uppercase(), small);
            } else {
                self.push_word(run, font);
            }
            rest = after;
        }
    }

    /// 単語 `word` をフォント `font` の項目にして一覧に足し、行に並べる。
    fn push_word(&mut self, word: &str, font: Font) {
        let gap = std::mem::take(&mut self.gap);
        if let Some(count) = &mut self.count {
            count.words += 1;
            count.bytes += word.len();
            return;
        }
        let DisplayList { text, items, .. } = &mut self.display_list;
        // 項目の始まりは 4 バイトで持つので、4 GiB を超えた先の単語は並べない
        // (本文は 32 MiB までなので、ふつうは起こらない)
        let Ok(start) = u32::try_from(text.len()) else {
            return;
        };
        // `<pre>` の中の空白はまとめない (練習問題 3-5)
        if font.monospace {
            text.push_str(word);
        } else {
            push_collapsed(text, word);
        }
        let flags = Flags::default()
            .with(Flags::BOLD, font.weight == Weight::Bold)
            .with(Flags::ITALIC, font.style == Style::Italic)
            .with(Flags::CENTER, self.title)
            .with(Flags::SOFT_HYPHEN, word.ends_with(SOFT_HYPHEN))
            .with(Flags::MONOSPACE, font.monospace)
            .with_superscript(self.superscript);
        items.push(DisplayItem {
            x: 0.0,
            y: 0.0,
            start,
            size: font.size,
            flags,
            gap,
        });
        let i = items.len() - 1;
        self.lines.place(text, items, i);
    }

    /// 今の太さ・傾き・大きさのフォント (本の `get_font(self.size, self.weight, self.style)`)。
    ///
    /// 上付き文字は、`<sup>` の深さごとに大きさを半分にする (ポイントの端数は切り捨て)。
    fn font(&self) -> Font {
        let size = self.size.clamp(i32::from(MIN_SIZE), i32::from(MAX_SIZE));
        let size = size
            .checked_shr(self.superscript)
            .unwrap_or(0)
            .max(i32::from(MIN_SIZE));
        Font {
            size: u8::try_from(size).expect("u8 の範囲に収めた"),
            weight: self.weight,
            style: self.style,
            monospace: self.pre.is_some(),
        }
    }

    /// 最後の行を並べて、描画の一覧を返す。
    fn finish(mut self) -> DisplayList {
        let list = &mut self.display_list;
        list.height = self.lines.finish(&mut list.items, self.gap);
        list.end = self.gap;
        self.display_list
    }
}

/// 単語を行に並べる (本の `Layout` の `cursor_x`・`cursor_y`・`line` と `flush`)。
/// 最初に並べるときと、並べ直すときの両方で使う。
struct Lines<'m, M> {
    measure: &'m M,
    width: f32,
    direction: Direction,
    cursor_x: f32,
    cursor_y: f32,
    /// 今の行の最初の項目 (本の `self.line` の代わり。同じ行の項目は、一覧の中で続いている)。
    line_start: usize,
    /// 今の行の最後の単語の右端 (右に寄せるときに使う)。
    line_right: f32,
}

impl<'m, M: Measure> Lines<'m, M> {
    fn new(measure: &'m M, width: f32, direction: Direction) -> Self {
        Self {
            measure,
            width,
            direction,
            cursor_x: HSTEP,
            cursor_y: VSTEP,
            line_start: 0,
            line_right: HSTEP,
        }
    }

    /// `items[i]` の単語を今の行に置く。右端を超えるなら、次の行に送る (本の `word`)。
    /// 縦の位置は、行が終わったとき (`flush`) に決める。`text` は描画の一覧の単語の文字。
    fn place(&mut self, text: &str, items: &mut [DisplayItem], i: usize) {
        let (font, gap) = (items[i].font(), items[i].gap);
        // 前に並べたときのハイフンの印は消す (行末に来たら、`wrap` で付け直す)
        items[i].flags = items[i].flags.with(Flags::HYPHENATED, false);
        if gap.line_break() {
            self.flush(items, i);
        }
        self.cursor_y += VSTEP * f32::from(gap.paragraphs());
        let w = self.measure.measure(word(text, items, i), font);
        let mut x = self.cursor_x;
        // 空白の幅は、本と同じく前の単語のフォントで測る。行の最初には空白を入れない
        if gap.space() && i > self.line_start {
            x += self.measure.measure(" ", items[i - 1].font());
        }
        // ソフトハイフンまで戻って単語を次の行に移したときは (`wrap`)、そのあとに続けても
        // 入らないことがあるので、行の最初に来るまで折り返しを繰り返す。`wrap` のたびに行の
        // 始まりは後ろに進むので、必ず終わる
        // 折り返せる位置が行の中にないとき (`<pre>` の行や、スモールキャップの単語) は、はみ出したまま置く
        while x + w > self.width - HSTEP && self.line_start < i {
            if !self.wrap(text, items, i) {
                break;
            }
            x = self.cursor_x;
        }
        items[i].x = x;
        self.cursor_x = x + w;
        self.line_right = self.cursor_x;
    }

    /// `items[i]` が今の行に入らないので、行を終えて次の行に移る。
    ///
    /// ふつうは `items[i]` の前で行を終える。ソフトハイフンのところで終えるときは、行末に
    /// ハイフンを描く (練習問題 3-3)。ハイフンが右端に入らなければ、1 つ前のソフトハイフンまで
    /// 戻って行を終え、そこから後ろの単語を次の行に移す。どこまで戻っても入らないときは、
    /// ハイフンがはみ出すのを許して `items[i]` の前で終える。
    ///
    /// 折り返さない印 (`Gap::NO_BREAK`。練習問題 3-4・3-5) のある単語の前では行を終えず、さらに
    /// 前に戻る。行の中に終えられる位置がなければ、何もせずに `false` を返す。
    fn wrap(&mut self, text: &str, items: &mut [DisplayItem], i: usize) -> bool {
        let measure = self.measure;
        let limit = self.width - HSTEP;
        let right = |items: &[DisplayItem], k: usize| {
            items[k].x + measure.measure(word(text, items, k), items[k].font())
        };
        let hyphen = |items: &[DisplayItem], k: usize| measure.measure("-", items[k].font());
        // 行を終える位置 (この項目から次の行に移す)
        let mut end = i;
        while end > self.line_start {
            let last = end - 1;
            let hyphen_overflows = continues_after_soft_hyphen(items, end)
                && right(items, last) + hyphen(items, last) > limit;
            if !items[end].gap.no_break() && !hyphen_overflows {
                break;
            }
            end = last;
        }
        if end == self.line_start {
            if items[i].gap.no_break() {
                return false;
            }
            end = i;
        }
        if end > self.line_start {
            let last = end - 1;
            self.line_right = right(items, last);
            if continues_after_soft_hyphen(items, end) {
                items[last].flags = items[last].flags.with(Flags::HYPHENATED, true);
                self.line_right += hyphen(items, last);
            }
        }
        let moved = items.get(end).map(|item| item.x);
        let old_right = self.cursor_x;
        self.flush(items, end);
        // 戻った分の単語 (ソフトハイフンか折り返さない印でつながっているので、間に空白はない) を、
        // 新しい行の左端からに移す
        if end < i
            && let Some(moved) = moved
        {
            let shift = self.cursor_x - moved;
            for item in &mut items[end..i] {
                item.x += shift;
            }
            self.cursor_x = old_right + shift;
            self.line_right = self.cursor_x;
        }
        true
    }

    /// 今の行 (`items[self.line_start..end]`) の単語を、同じベースラインにそろえて置き、
    /// 次の行に移る (本の `flush`)。上付き文字は、上端を外側の文字の上端にそろえる (練習問題 3-2)。
    fn flush(&mut self, items: &mut [DisplayItem], end: usize) {
        let line = &mut items[self.line_start..end];
        if line.is_empty() {
            return;
        }
        let measure = self.measure;
        let max_ascent = line
            .iter()
            .map(|item| item.extent(measure).ascent)
            .fold(0.0, f32::max);
        let baseline = self.cursor_y + LEADING * max_ascent;
        for item in line.iter_mut() {
            item.y = baseline - item.extent(measure).ascent;
        }
        let max_descent = line
            .iter()
            .map(|item| item.extent(measure).descent)
            .fold(0.0, f32::max);
        self.cursor_y = baseline + LEADING * max_descent;
        // 行をずらす量。題名の行は、左右の余白の間の真ん中に寄せる (練習問題 3-1。`--rtl` でも)。
        // 右に寄せるときは、行の右端が、右端から `HSTEP` のところに来るようにする (練習問題 2-7)。
        // 極端に狭い画面で左にはみ出さないよう、どちらも左には動かさない
        let space = (self.width - HSTEP - self.line_right).max(0.0);
        let shift = if line[0].centered() {
            space / 2.0
        } else if self.direction == Direction::Rtl {
            space
        } else {
            0.0
        };
        if shift > 0.0 {
            for item in line.iter_mut() {
                item.x += shift;
            }
        }
        self.cursor_x = HSTEP;
        self.line_start = end;
    }

    /// 最後の行を並べ、ページ全体の高さを返す。`end` は最後の単語のあとにあった区切り。
    fn finish(&mut self, items: &mut [DisplayItem], end: Gap) -> f32 {
        self.flush(items, items.len());
        self.cursor_y += VSTEP * f32::from(end.paragraphs());
        self.cursor_y + VSTEP
    }
}

/// ソフトハイフン (U+00AD、`&shy;`。練習問題 3-3)。
const SOFT_HYPHEN: char = '\u{AD}';

/// `items[i]` が、前の単語の末尾のソフトハイフンに空白なしで続いているか (その間で折り返すなら、
/// 行末にハイフンを描く)。ソフトハイフンのすぐ後ろに空白があったり、`<br>` などで行を変えたり
/// するときは、ハイフンを描かない。
fn continues_after_soft_hyphen(items: &[DisplayItem], i: usize) -> bool {
    i > 0
        && items[i - 1].flags.has(Flags::SOFT_HYPHEN)
        && !items[i].gap.space()
        && !items[i].gap.line_break()
}

/// 大きさ `size` (ポイント) を `percent` % にする (端数は切り捨て、1 ポイント未満にはしない)。
fn shrink(size: u8, percent: i32) -> u8 {
    let size = (i32::from(size) * percent / 100).max(i32::from(MIN_SIZE));
    u8::try_from(size).expect("元の大きさより小さい")
}

/// `<pre>` の 1 行の一部 `line` のタブを、次の `TAB_SIZE` の倍数の位置まで空白で埋める
/// (練習問題 3-5)。`column` は行の何文字目まで来たかで、`line` の分だけ進める。
/// 全角の文字も 1 文字と数える。タブがなければ借用のまま返す。
fn expand_tabs<'t>(line: &'t str, column: &mut usize) -> std::borrow::Cow<'t, str> {
    if !line.contains('\t') {
        *column += line.chars().count();
        return std::borrow::Cow::Borrowed(line);
    }
    let mut expanded = String::with_capacity(line.len() + TAB_SIZE);
    for c in line.chars() {
        if c == '\t' {
            let spaces = TAB_SIZE - *column % TAB_SIZE;
            expanded.extend(std::iter::repeat_n(' ', spaces));
            *column += spaces;
        } else {
            expanded.push(c);
            *column += 1;
        }
    }
    std::borrow::Cow::Owned(expanded)
}

/// 単語 `word` を `text` に足す。単語の中の空白 (「( a」のように、規則で折り返せない空白) は
/// 1 つの空白にまとめる。
fn push_collapsed(text: &mut String, word: &str) {
    let mut rest = word;
    while let Some(at) = rest.find(is_space) {
        text.push_str(&rest[..at]);
        text.push(' ');
        rest = rest[at..].trim_start_matches(is_space);
    }
    text.push_str(rest);
}

/// 対応するタグの名前の、いちばん長い文字数 (`small`)。
const NAME_BUFFER: usize = 5;

/// タグの名前 `name` を小文字にして `buffer` に写す (大文字・小文字を区別せずに比べるため)。
/// `buffer` に入らない長さの名前は、対応するタグではないので空を返す。
fn lowercase<'b>(name: &str, buffer: &'b mut [u8; NAME_BUFFER]) -> &'b [u8] {
    let Some(lower) = buffer.get_mut(..name.len()) else {
        return &[];
    };
    lower.copy_from_slice(name.as_bytes());
    lower.make_ascii_lowercase();
    lower
}

/// 本と同じく、属性がちょうど `class="title"` の `<h1>` か (練習問題 3-1)。第3章と同じく、
/// 属性を読まずにタグの文字のまま比べる (`class='title'` などは題名にしない)。
fn is_title(element: Element<'_>) -> bool {
    let mut attributes = element.raw().split_ascii_whitespace().skip(1);
    attributes.next() == Some(r#"class="title""#) && attributes.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::{parse, source};

    /// テスト用の測り方。英数字は 1 em の半分、ほかの文字は 1 em の幅 (ソフトハイフンは幅なし)。
    /// アセントは 1 em の 3/4、ディセントは 1/4。
    struct Fixed;

    impl Measure for Fixed {
        fn measure(&self, text: &str, font: Font) -> f32 {
            let em = font.pixels();
            text.chars()
                .filter(|&c| c != SOFT_HYPHEN)
                .map(|c| if c.is_ascii() { em / 2.0 } else { em })
                .sum()
        }

        fn metrics(&self, font: Font) -> Metrics {
            Metrics {
                ascent: font.pixels() * 0.75,
                descent: font.pixels() * 0.25,
            }
        }
    }

    /// 本文のフォント (12 ポイント = 16 ピクセル)。英数字 8、日本語 16、アセント 12、ディセント 4。
    const NORMAL: Font = Font {
        size: 12,
        weight: Weight::Normal,
        style: Style::Roman,
        monospace: false,
    };

    /// 本文のフォントの 1 行目と 2 行目の上端 (y)。行の高さは (12 + 4) × 1.25 = 20。
    const LINE1: f32 = VSTEP + 15.0 - 12.0;
    const LINE2: f32 = LINE1 + 20.0;

    fn lay(html: &str, width: f32) -> DisplayList {
        layout(&parse(html), &Fixed, width, Direction::Ltr)
    }

    /// 並べた単語と、その左上。
    fn words(display_list: &DisplayList) -> Vec<(f32, f32, &str)> {
        display_list
            .iter()
            .map(|(item, word)| (item.x, item.y, word))
            .collect()
    }

    fn find<'a>(display_list: &'a DisplayList, word: &str) -> &'a DisplayItem {
        display_list
            .iter()
            .find(|(_, w)| *w == word)
            .map(|(item, _)| item)
            .unwrap()
    }

    #[test]
    fn places_words_from_left_to_right() {
        // "Hello" は 40、空白は 8
        assert_eq!(
            words(&lay("Hello world", WIDTH)),
            [(HSTEP, LINE1, "Hello"), (HSTEP + 48.0, LINE1, "world")]
        );
        assert!(lay("", WIDTH).iter().next().is_none());
    }

    #[test]
    fn wraps_words_before_right_edge() {
        // 幅 100 なら右端は 87。"aaaa" (32) を 3 つ並べると、3 つ目は 93 + 32 で入らない
        assert_eq!(
            words(&lay("aaaa bbbb cccc", 100.0)),
            [
                (HSTEP, LINE1, "aaaa"),
                (53.0, LINE1, "bbbb"),
                (HSTEP, LINE2, "cccc")
            ]
        );
        // 1 語で右端を超える単語は、途中で切らずにはみ出したまま置く
        assert_eq!(
            words(&lay("a supercalifragilistic", 100.0)),
            [(HSTEP, LINE1, "a"), (HSTEP, LINE2, "supercalifragilistic")]
        );
    }

    #[test]
    fn breaks_japanese_between_characters() {
        // 日本語は 1 文字 16。幅 100 なら 1 行に 4 文字 (13, 29, 45, 61)
        assert_eq!(
            words(&lay("日本語の文章", 100.0)),
            [
                (HSTEP, LINE1, "日"),
                (29.0, LINE1, "本"),
                (45.0, LINE1, "語"),
                (61.0, LINE1, "の"),
                (HSTEP, LINE2, "文"),
                (29.0, LINE2, "章"),
            ]
        );
    }

    #[test]
    fn keeps_closing_punctuation_off_line_start() {
        // 「。」は行頭に置かない (行頭禁則) ので、前の文字と一緒に次の行に送る
        let display_list = lay("あいうえ。", 100.0);
        assert_eq!(
            words(&display_list),
            [
                (HSTEP, LINE1, "あ"),
                (29.0, LINE1, "い"),
                (45.0, LINE1, "う"),
                (HSTEP, LINE2, "え。"),
            ]
        );
        // 「「」のあとでは折り返さない
        assert_eq!(lay("「あ」", WIDTH).items().len(), 1);
    }

    #[test]
    fn does_not_break_at_no_break_space_or_inside_emoji() {
        assert_eq!(lay("a\u{A0}b", WIDTH).items().len(), 1);
        // 組み合わせの絵文字 (ゼロ幅接合子でつなぐ) や、U+FE0F の付いた絵文字は分けない
        assert_eq!(lay("👨\u{200D}👩", WIDTH).items().len(), 1);
        assert_eq!(lay("☀\u{FE0F}", WIDTH).items().len(), 1);
    }

    #[test]
    fn adds_spaces_only_where_html_has_them() {
        // タグの前後に空白がなければ、空白を入れない
        let display_list = lay("詳しくは<a>日本</a>を参照", WIDTH);
        assert_eq!(find(&display_list, "日").x, HSTEP + 16.0 * 4.0);
        assert_eq!(find(&display_list, "を").x, HSTEP + 16.0 * 6.0);
        assert_eq!(find(&lay("a<b>b</b>", WIDTH), "b").x, HSTEP + 8.0);
        // 空白があれば、タグをまたいでも 1 つだけ入れる
        assert_eq!(find(&lay("a <b> b</b>", WIDTH), "b").x, HSTEP + 16.0);
    }

    #[test]
    fn collapses_whitespace_and_newlines() {
        let expected = lay("a b c", WIDTH);
        let expected = words(&expected);
        assert_eq!(words(&lay("  a\n\n  b\t\r\nc  ", WIDTH)), expected);
        // 規則で折り返せない空白 (「(」のあと) も、1 つにまとめて単語の中に残す
        assert_eq!(words(&lay("(  a)", WIDTH)), [(HSTEP, LINE1, "( a)")]);
    }

    #[test]
    fn switches_fonts_by_tags() {
        let display_list = lay(
            "<b>a</b><i>b</i><small>c</small><big>d</big><B class=x>e</b> f",
            WIDTH,
        );
        let font = |word| find(&display_list, word).font();
        assert_eq!(
            font("a"),
            Font {
                weight: Weight::Bold,
                ..NORMAL
            }
        );
        assert_eq!(
            font("b"),
            Font {
                style: Style::Italic,
                ..NORMAL
            }
        );
        assert_eq!(font("c"), Font { size: 10, ..NORMAL });
        assert_eq!(font("d"), Font { size: 16, ..NORMAL });
        // タグの名前は大文字・小文字を区別せず、属性は無視する
        assert_eq!(
            font("e"),
            Font {
                weight: Weight::Bold,
                ..NORMAL
            }
        );
        assert_eq!(font("f"), NORMAL);
    }

    #[test]
    fn keeps_font_size_within_limits() {
        let html = format!(
            "{}a{}b{}c{}d",
            "<small>".repeat(20),
            "</small>".repeat(20),
            "<big>".repeat(30),
            "</big>".repeat(30)
        );
        let display_list = lay(&html, WIDTH);
        let size = |word| find(&display_list, word).font().size;
        assert_eq!(size("a"), MIN_SIZE);
        // 範囲に収める前の値で戻すので、閉じタグで元の大きさに戻る
        assert_eq!(size("b"), 12);
        assert_eq!(size("c"), MAX_SIZE);
        assert_eq!(size("d"), 12);
    }

    #[test]
    fn breaks_lines_at_br_and_end_of_paragraph() {
        // </p> では行を変えて VSTEP 空ける
        let display_list = lay("<p>a<br>b</p>c", WIDTH);
        assert_eq!(find(&display_list, "a").y, LINE1);
        assert_eq!(find(&display_list, "b").y, LINE2);
        assert_eq!(find(&display_list, "c").y, LINE2 + 20.0 + VSTEP);
        // 空の行は作らないので、<br> が続いても 1 回だけ行を変える (本と同じ)
        assert_eq!(find(&lay("a<br><br/><BR>b", WIDTH), "b").y, LINE2);
        // 段落の終わりが続くと、そのたびに VSTEP 空ける
        assert_eq!(
            find(&lay("<p>a</p><p></p>b", WIDTH), "b").y,
            LINE2 + VSTEP * 2.0
        );
        // 閉じタグを省いた <p> も、親が閉じるところで閉じる。開いていない </p> は無視する
        assert_eq!(find(&lay("<div><p>a</div>b", WIDTH), "b").y, LINE2 + VSTEP);
        assert_eq!(find(&lay("a</p>b", WIDTH), "b").y, LINE1);
        // 次の <p> の開きタグでも閉じるので、段落の間を空ける (練習問題 4-2)。<p> の開きタグでは
        // 行を変えないので、最初の段落の前の "x" は "hello" と同じ行
        let display_list = lay("x<p>hello<p>world</p>", WIDTH);
        assert_eq!(find(&display_list, "hello").y, LINE1);
        assert_eq!(find(&display_list, "world").y, LINE2 + VSTEP);
        // 行の最初に空白は入れない
        assert_eq!(find(&lay("a<br> b", WIDTH), "b").x, HSTEP);
    }

    #[test]
    fn aligns_words_on_common_baseline() {
        let display_list = lay("a<big>b</big>", WIDTH);
        let big = find(&display_list, "b").font();
        // 行でいちばん大きいアセントから、ベースラインを決める
        let baseline = VSTEP + LEADING * Fixed.metrics(big).ascent;
        assert_eq!(find(&display_list, "a").y, baseline - 12.0);
        assert_eq!(
            find(&display_list, "b").y,
            baseline - Fixed.metrics(big).ascent
        );
    }

    #[test]
    fn aligns_lines_to_the_right_for_rtl() {
        let display_list = layout(&parse("ab cd<br>e"), &Fixed, 200.0, Direction::Rtl);
        // 行の右端が、右端から HSTEP (200 - 13 = 187) に来る
        assert_eq!(find(&display_list, "ab").x, 187.0 - 40.0);
        assert_eq!(find(&display_list, "cd").x, 187.0 - 16.0);
        assert_eq!(find(&display_list, "e").x, 187.0 - 8.0);
        // 極端に狭い画面でも、左にははみ出さない
        let display_list = layout(&parse("abcdef"), &Fixed, 20.0, Direction::Rtl);
        assert_eq!(find(&display_list, "abcdef").x, HSTEP);
    }

    #[test]
    fn relayout_gives_the_same_result_as_layout() {
        let html = "<h1 class=\"title\">題名の行</h1><p>x<sup>2</sup> super&shy;cali&shy;fragilistic&shy;expi&shy;ali&shy;docious <abbr>Html5 abbr</abbr><pre>  pre\n\tline <b>x</b></pre> と日本語の<b>テキスト</b>と text、<i>italic</i> <big>大きな</big>字。<br>\n</p>"
            .repeat(20);
        let tree = parse(&html);
        for direction in [Direction::Ltr, Direction::Rtl] {
            let mut display_list = layout(&tree, &Fixed, WIDTH, direction);
            for width in [200.0, 50.0, WIDTH] {
                relayout(&mut display_list, &Fixed, width, direction);
                let expected = layout(&tree, &Fixed, width, direction);
                assert_eq!(words(&display_list), words(&expected));
                assert_eq!(display_list.height(), expected.height());
            }
        }
    }

    #[test]
    fn measures_page_height_with_bottom_margin() {
        assert_eq!(lay("", WIDTH).height(), VSTEP * 2.0);
        // 1 行 (高さ 20) の下に VSTEP の余白
        assert_eq!(lay("a", WIDTH).height(), VSTEP + 20.0 + VSTEP);
        // 最後の段落の終わりの分も空ける
        assert_eq!(lay("<p>a</p>", WIDTH).height(), VSTEP + 20.0 + VSTEP * 2.0);
    }

    #[test]
    fn view_source_keeps_lines() {
        let display_list = layout(&source("<p>a</p>\n<b>b</b>"), &Fixed, WIDTH, Direction::Ltr);
        let line = |y| {
            display_list
                .iter()
                .filter(|(item, _)| item.y == y)
                .map(|(_, word)| word)
                .collect::<String>()
        };
        assert_eq!(line(LINE1), "<p>a</p>");
        assert_eq!(line(LINE2), "<b>b</b>");
        // ソースの中のタグでは、フォントを変えない
        assert!(
            display_list
                .items()
                .iter()
                .all(|item| item.font() == NORMAL)
        );
    }

    #[test]
    fn allocates_display_list_once() {
        let display_list = lay("日本語の <b>text</b> と  (  a)<br>&lt;", WIDTH);
        assert_eq!(display_list.items.len(), 8);
        assert_eq!(display_list.items.capacity(), display_list.items.len());
        // 単語の中の空白をまとめた分 (1 バイト) だけ、文字の領域は多めに確保する
        assert_eq!(display_list.text.capacity(), display_list.text.len() + 1);
    }

    #[test]
    fn centers_title_lines() {
        // 題名の行は、左右の余白の間の真ん中に寄せる。"Formatting Text" は 80 + 8 + 32 で、
        // 右端が 133。幅 400 なら右に (400 - 13 - 133) / 2 = 127 ずらす
        let display_list = lay("<h1 class=\"title\">Formatting Text</h1><br>body", 400.0);
        assert_eq!(find(&display_list, "Formatting").x, HSTEP + 127.0);
        assert_eq!(find(&display_list, "Text").x, HSTEP + 127.0 + 88.0);
        assert_eq!(find(&display_list, "body").x, HSTEP);
        // 折り返した題名は、1 行ずつ寄せる。幅 100 では "Formatting" (80) だけで右端を超えるので
        // 動かさず、"Text" (32) は (100 - 13 - 45) / 2 = 21 ずらす
        let display_list = lay("<h1 class=\"title\">Formatting Text</h1>", 100.0);
        assert_eq!(find(&display_list, "Formatting").x, HSTEP);
        assert_eq!(find(&display_list, "Text").x, HSTEP + 21.0);
        // タグの名前は大文字・小文字を区別しない。右に寄せるときも、題名は中央に寄せる
        let display_list = layout(
            &parse("<H1 class=\"title\">ab</H1>"),
            &Fixed,
            400.0,
            Direction::Rtl,
        );
        assert_eq!(
            find(&display_list, "ab").x,
            HSTEP + (400.0 - HSTEP - 29.0) / 2.0
        );
    }

    #[test]
    fn centers_only_title_h1() {
        // 本と同じく、属性がちょうど class="title" の <h1> だけ
        for html in [
            "<h1>ab</h1>",
            "<h1 id=\"x\">ab</h1>",
            "<h1 class=\"title main\">ab</h1>",
            "<h1 class='title'>ab</h1>",
            "<h1 class=\"title\" id=\"x\">ab</h1>",
        ] {
            assert_eq!(find(&lay(html, 400.0), "ab").x, HSTEP, "{html}");
        }
        // 題名の前後で行を変え、題名だけを寄せる
        let display_list = lay("a <h1 class=\"title\">b</h1> c", 400.0);
        assert_eq!(find(&display_list, "a").x, HSTEP);
        let b = find(&display_list, "b");
        assert_eq!((b.x, b.y), (HSTEP + (400.0 - HSTEP - 21.0) / 2.0, LINE2));
        let c = find(&display_list, "c");
        assert_eq!((c.x, c.y), (HSTEP, LINE2 + 20.0));
        // ほかの <h1> では行を変えない
        assert_eq!(find(&lay("a<h1>b</h1>", 400.0), "b").y, LINE1);
    }

    #[test]
    fn draws_superscripts_half_size_at_top() {
        let display_list = lay("x<sup>2</sup> y<br>z", WIDTH);
        let x = find(&display_list, "x");
        let two = find(&display_list, "2");
        // 大きさは半分。上端は、ふつうの文字の上端にそろう
        assert_eq!(two.font().size, 6);
        assert_eq!(two.y, x.y);
        // 幅は半分の大きさで測る ("2" は 4)
        assert_eq!(find(&display_list, "y").x, HSTEP + 8.0 + 4.0 + 4.0);
        // 上付き文字があっても、行の高さは変わらない
        assert_eq!(find(&display_list, "z").y, LINE2);
    }

    #[test]
    fn nests_and_closes_superscripts() {
        let display_list = lay("<sup>a<sup>b</sup>c</sup>d<big><sup>e</sup></big>", WIDTH);
        let size = |word| find(&display_list, word).font().size;
        assert_eq!((size("a"), size("b"), size("c"), size("d")), (6, 3, 6, 12));
        // 入れ子の上付き文字も、ふつうの文字の上端にそろえる
        let y = |word| find(&display_list, word).y;
        assert_eq!((y("a"), y("b"), y("c")), (y("d"), y("d"), y("d")));
        // 大きくした文字の上付きは、その半分
        assert_eq!(size("e"), 8);
        // 上付き文字だけの行も、ふつうの行と同じ高さ
        let display_list = lay("<sup>1</sup><br>z", WIDTH);
        assert_eq!(find(&display_list, "1").y, LINE1);
        assert_eq!(find(&display_list, "z").y, LINE2);
        // 閉じタグが多くても、大きさは元のまま
        assert_eq!(find(&lay("</sup></sup>a", WIDTH), "a").font(), NORMAL);
    }

    #[test]
    fn packs_flags_and_superscript_depth() {
        let flags = Flags::default()
            .with(Flags::BOLD, true)
            .with(Flags::CENTER, true)
            .with_superscript(7);
        assert!(flags.has(Flags::BOLD) && flags.has(Flags::CENTER) && !flags.has(Flags::ITALIC));
        assert_eq!(flags.superscript(), Flags::MAX_SUPERSCRIPT);
        assert_eq!(Flags::default().with_superscript(2).superscript(), 2);
    }

    /// 単語と、行末にハイフンを描くか。
    fn hyphens(display_list: &DisplayList) -> Vec<(f32, f32, &str, bool)> {
        display_list
            .iter()
            .map(|(item, word)| (item.x, item.y, word, item.hyphenated()))
            .collect()
    }

    #[test]
    fn hides_soft_hyphens_inside_lines() {
        // 折り返さないところのソフトハイフンは、幅を取らず、ハイフンも描かない
        assert_eq!(
            hyphens(&lay("super&shy;cali", WIDTH)),
            [
                (HSTEP, LINE1, "super\u{AD}", false),
                (HSTEP + 40.0, LINE1, "cali", false)
            ]
        );
    }

    #[test]
    fn breaks_at_soft_hyphen_with_hyphen() {
        // "supercalifragilistic" は 160、"expialidocious" は 112。幅 250 (右端 237) では 285 で
        // 入らないので、ソフトハイフンのところで折り返し、行末 (173 + 8) にハイフンを描く
        let html = "supercalifragilistic&shy;expialidocious";
        assert_eq!(
            hyphens(&lay(html, 250.0)),
            [
                (HSTEP, LINE1, "supercalifragilistic\u{AD}", true),
                (HSTEP, LINE2, "expialidocious", false)
            ]
        );
        // 入るなら折り返さない
        assert!(
            hyphens(&lay(html, 300.0))
                .iter()
                .all(|&(.., hyphen)| !hyphen)
        );
    }

    #[test]
    fn backs_up_when_hyphen_does_not_fit() {
        // 幅 93 (右端 80)。"aaaa" "bbbb" (77 まで) の後ろのハイフン (85 まで) は入らないので、
        // 1 つ前のソフトハイフン ("aaaa" の後ろ、53 まで) で折り返す
        assert_eq!(
            hyphens(&lay("aaaa&shy;bbbb&shy;cccc", 93.0)),
            [
                (HSTEP, LINE1, "aaaa\u{AD}", true),
                (HSTEP, LINE2, "bbbb\u{AD}", false),
                (HSTEP + 32.0, LINE2, "cccc", false)
            ]
        );
        // 戻って移した単語のあとに続けても入らないときは、もう一度折り返す。幅 93 で "bbbb" の
        // 後ろのハイフンは入らないので "bbbb" を次の行に移し、"cccccccc" (64) はその後ろ
        // (45 から 109) に入らないので、"bbbb" の後ろで折り返す
        assert_eq!(
            hyphens(&lay("aaaa&shy;bbbb&shy;cccccccc", 93.0)),
            [
                (HSTEP, LINE1, "aaaa\u{AD}", true),
                (HSTEP, LINE2, "bbbb\u{AD}", true),
                (HSTEP, LINE2 + 20.0, "cccccccc", false)
            ]
        );
        // どこまで戻っても入らないときは、ハイフンがはみ出すのを許して折り返す
        assert_eq!(
            hyphens(&lay("aaaa&shy;bbbb", 50.0)),
            [
                (HSTEP, LINE1, "aaaa\u{AD}", true),
                (HSTEP, LINE2, "bbbb", false)
            ]
        );
    }

    #[test]
    fn draws_no_hyphen_at_spaces_or_breaks() {
        // ソフトハイフンのすぐ後ろに空白があれば、空白のところで折り返すのでハイフンは描かない
        let display_list = lay("aaaa&shy; bbbb", 93.0);
        assert_eq!(find(&display_list, "bbbb").y, LINE2);
        assert!(!find(&display_list, "aaaa\u{AD}").hyphenated());
        // <br> で行を変えたときも描かない
        let display_list = lay("aaaa&shy;<br>bbbb", WIDTH);
        assert!(!find(&display_list, "aaaa\u{AD}").hyphenated());
    }

    #[test]
    fn counts_hyphen_in_line_width_when_centering() {
        // 題名の 1 行目は "aaaa" とハイフンで、右端は 45 + 8 = 53。(93 - 13 - 53) / 2 ずらす
        let display_list = lay("<h1 class=\"title\">aaaa&shy;bbbb&shy;cccc</h1>", 93.0);
        assert_eq!(find(&display_list, "aaaa\u{AD}").x, HSTEP + 13.5);
    }

    #[test]
    fn relayout_clears_old_hyphens() {
        let html = "super&shy;cali&shy;fragilistic";
        let mut display_list = lay(html, 100.0);
        assert!(display_list.iter().any(|(item, _)| item.hyphenated()));
        relayout(&mut display_list, &Fixed, WIDTH, Direction::Ltr);
        assert!(display_list.iter().all(|(item, _)| !item.hyphenated()));
    }

    /// スモールキャップの小文字のフォント (12 ポイントの 70% で 8 ポイント、太字)。
    const SMALL_CAPS: Font = Font {
        size: 8,
        weight: Weight::Bold,
        ..NORMAL
    };

    /// `<pre>` の中のフォント。
    const MONOSPACE: Font = Font {
        monospace: true,
        ..NORMAL
    };

    #[test]
    fn draws_small_caps_in_abbr() {
        let display_list = lay("<abbr>Html5</abbr> x", WIDTH);
        let fonts: Vec<_> = display_list
            .iter()
            .map(|(item, word)| (word, item.font()))
            .collect();
        assert_eq!(
            fonts,
            [
                ("H", NORMAL),
                ("TML", SMALL_CAPS),
                ("5", NORMAL),
                ("x", NORMAL)
            ]
        );
        // 分けた単語の間には空白を入れない
        let (h, tml) = (find(&display_list, "H"), find(&display_list, "TML"));
        assert_eq!(tml.x, h.x + 8.0);
        assert_eq!(
            find(&display_list, "5").x,
            tml.x + Fixed.measure("TML", SMALL_CAPS)
        );
        // 大文字に直すと文字数が変わる文字も、そのまま直す
        assert_eq!(words(&lay("<abbr>ß</abbr>", WIDTH))[0].2, "SS");
        // </abbr> のあとは元に戻る
        assert_eq!(find(&display_list, "x").font(), NORMAL);
    }

    #[test]
    fn keeps_small_caps_word_together() {
        // 幅 60 (右端 47)。"aa" と空白のあとの "A" (37 から 45) に "BC" (小さい 2 文字) は入らないが、
        // 単語の途中では折り返さないので、"A" から次の行に移す
        let display_list = lay("aa <abbr>Abc</abbr>", 60.0);
        let a = find(&display_list, "A");
        assert_eq!((a.x, a.y), (HSTEP, LINE2));
        // "BC" は小さいので、同じベースラインにそろえると上端は下がる
        let bc = find(&display_list, "BC");
        assert_eq!(bc.x, HSTEP + 8.0);
        assert_eq!(
            bc.y + Fixed.metrics(SMALL_CAPS).ascent,
            a.y + Fixed.metrics(NORMAL).ascent
        );
        // 行の中に折り返せる位置がなければ、はみ出したまま置く
        let display_list = lay("<abbr>Abcdefgh</abbr>", 30.0);
        let baseline = |item: &DisplayItem| item.y + Fixed.metrics(item.font()).ascent;
        assert!(
            display_list
                .iter()
                .all(|(item, _)| baseline(item) == LINE1 + 12.0)
        );
    }

    #[test]
    fn keeps_spaces_and_lines_in_pre() {
        // <pre> の直後の改行は無視する。空白はまとめず、空行も残し、タブは 8 文字ごとの位置まで埋める
        let display_list = lay("a<pre>\n  b  c\n\n\td</pre>e", WIDTH);
        assert_eq!(
            words(&display_list),
            [
                (HSTEP, LINE1, "a"),
                (HSTEP, LINE2, "  b  c"),
                (HSTEP, LINE2 + 20.0, ""),
                (HSTEP, LINE2 + 40.0, "        d"),
                (HSTEP, LINE2 + 60.0, "e")
            ]
        );
        assert_eq!(find(&display_list, "  b  c").font(), MONOSPACE);
        assert_eq!(find(&display_list, "e").font(), NORMAL);
        // 直後の改行を無視するのは 1 つだけ
        let display_list = lay("<pre>\n\nx</pre>", WIDTH);
        assert_eq!(
            words(&display_list),
            [(HSTEP, LINE1, ""), (HSTEP, LINE2, "x")]
        );
        // 最後の改行のあとには、空行を作らない
        assert_eq!(lay("<pre>x\n</pre>", WIDTH).items().len(), 1);
    }

    #[test]
    fn does_not_wrap_pre_lines() {
        // 幅 50 でも、行の途中では折り返さない。中のタグも効く
        let display_list = lay("<pre>aaaa <b>bbbb</b> cccc\nd</pre>", 50.0);
        assert_eq!(
            words(&display_list),
            [
                (HSTEP, LINE1, "aaaa "),
                (HSTEP + 40.0, LINE1, "bbbb"),
                (HSTEP + 72.0, LINE1, " cccc"),
                (HSTEP, LINE2, "d")
            ]
        );
        assert_eq!(
            find(&display_list, "bbbb").font(),
            Font {
                weight: Weight::Bold,
                ..MONOSPACE
            }
        );
        // タブの位置は、タグをまたいでも行の頭から数える
        assert_eq!(
            words(&lay("<pre>ab<b>\tc</b></pre>", WIDTH))[1].2,
            "      c"
        );
    }

    #[test]
    fn expands_tabs_to_next_stop() {
        let mut column = 3;
        assert_eq!(expand_tabs("\tx", &mut column), "     x");
        assert_eq!(column, 9);
        let mut column = 0;
        assert!(matches!(
            expand_tabs("日本", &mut column),
            std::borrow::Cow::Borrowed("日本")
        ));
        assert_eq!(column, 2);
    }

    #[test]
    fn counts_words_in_abbr_and_pre() {
        let display_list = lay(
            "<title>t</title><abbr>Abc ß</abbr> <script>s</script><pre>x\n\n\ty</pre>",
            WIDTH,
        );
        assert_eq!(display_list.items.capacity(), display_list.items.len());
        assert!(display_list.text.capacity() >= display_list.text.len());
    }

    #[test]
    fn hides_head_script_and_style() {
        let html = "<!doctype html><html><head><title>題名</title><style>p { color: red }</style>\
                    <script>var x = 1;</script></head><body>a <script>if (a<b) {}</script>b\
                    <STYLE>.c {}</STYLE> <noscript>c</noscript></body></html>";
        assert_eq!(words_of(&lay(html, WIDTH)), ["a", "b", "c"]);
        // <script> の中はタグとして読まないので (練習問題 4-3)、中の `</div>` で外の <div> を
        // 閉じず、後ろの JavaScript も表示しない
        assert_eq!(
            words_of(&lay(
                "<div><script>if (a<b && c>d) w(\"</div>\");</script>e</div>",
                WIDTH
            )),
            ["e"]
        );
    }

    #[test]
    fn shows_angle_brackets_in_text_but_not_comments() {
        // タグでない `<` と、タグの外の `>` は表示する。コメントの中は表示しない (練習問題 4-1)
        assert_eq!(
            words_of(&lay("a < b<!-- c > d -->A>B", WIDTH)),
            ["a", "<", "b", "A>B"]
        );
    }

    #[test]
    fn keeps_style_of_misnested_formatting_tags() {
        // 練習問題 4-6。</b> のあとに <i> を開き直すので、"italic" は斜体のまま (太字ではない)
        let display_list = lay("<b>Bold <i>both</b> italic</i> normal", WIDTH);
        let font = |word| find(&display_list, word).font();
        let bold = Font {
            weight: Weight::Bold,
            ..NORMAL
        };
        assert_eq!(font("Bold"), bold);
        assert_eq!(
            font("both"),
            Font {
                style: Style::Italic,
                ..bold
            }
        );
        assert_eq!(
            font("italic"),
            Font {
                style: Style::Italic,
                ..NORMAL
            }
        );
        assert_eq!(font("normal"), NORMAL);
    }

    #[test]
    fn keeps_spaces_between_elements() {
        // 要素の間の空白だけのテキストも、空白として残す
        let display_list = lay("<p><b>a</b> <i>b</i></p>", WIDTH);
        assert_eq!(find(&display_list, "b").x, HSTEP + 16.0);
    }

    #[test]
    fn lays_out_deep_trees_without_recursion() {
        // 閉じていない <b> が 5 万段の入れ子になっても、スタックはあふれない
        let display_list = lay(&"<b>a".repeat(50_000), WIDTH);
        assert_eq!(display_list.items().len(), 50_000);
    }

    fn words_of(display_list: &DisplayList) -> Vec<&str> {
        display_list.iter().map(|(_, word)| word).collect()
    }

    #[test]
    fn keeps_display_items_small() {
        assert_eq!(size_of::<DisplayItem>(), 16);
    }

    #[test]
    fn counts_paragraphs_up_to_limit() {
        let mut gap = Gap::default().with_space();
        for _ in 0..100 {
            gap = gap.with_paragraph();
        }
        assert!(gap.space() && gap.line_break());
        assert_eq!(gap.paragraphs(), Gap::MAX_PARAGRAPHS);
    }

    #[test]
    fn lowercases_tag_names_that_fit() {
        let mut buffer = [0; NAME_BUFFER];
        assert_eq!(lowercase("SMALL", &mut buffer), b"small");
        assert_eq!(lowercase("strong", &mut buffer), b"");
    }
}
