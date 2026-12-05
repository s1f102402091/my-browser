//! 文字を描くためのフォントを、OS のフォントから探して読み込む。文字の幅と高さも、ここで測る。
//!
//! フォントのファイルは大きい (Yu Gothic は 13 MB ほど) ので、読み込まずにメモリに割り当てる
//! (メモリマップ)。読み込むとその分がまるごとこのプロセスのメモリになるが、割り当てれば
//! 描くときに使う部分だけを OS がファイルから読み、ほかのプロセスとも共有できる。
//! メモリマップには `unsafe` が要るので、このファイルの `map_file` に閉じ込める。
//!
//! 本文のフォントにない文字 (絵文字・簡体字・ヘブライ文字など) は、ほかのフォントで探す
//! (フォールバック。練習問題 2-5)。絵文字のフォントの色 (COLR 表の v0 の部分と CPAL 表) も読む。
//! 太字と斜体 (第3章) は、同じファミリーの太字・斜体のフォントを使う。斜体のフォントがない
//! ファミリー (HackGen や Yu Gothic など、日本語のフォントの多く) は、字形を傾けて描く。
//!
//! フォントのファイルは、ユーザーが自分で入れたもの (書き換えられうるもの) もあるので、
//! 中身を信用しない。字形を読むのは `unsafe` を禁止した ttf-parser (ab_glyph の中) で、
//! 色の表も範囲を確かめながら読む。読めないフォントは飛ばして、次の候補を使う。

use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::PathBuf;

use ab_glyph::{Font as _, FontRef, GlyphId, PxScale, ScaleFont as _};
use memmap2::Mmap;

use crate::layout::{Font, Measure, Metrics, Style, Weight};
use crate::terminal::for_terminal;

/// 本文のフォントの候補 (先にあるものほど優先する)。
///
/// 先頭はユーザーのお気に入りの HackGen Console NF (OS には入っていないので、なければ次を使う)。
/// その後は、日本語を描けるものを並べる。
const FAMILIES: [fontdb::Family<'_>; 6] = [
    fontdb::Family::Name("HackGen Console NF"),
    fontdb::Family::Name("Yu Gothic"),
    fontdb::Family::Name("Meiryo"),
    fontdb::Family::Name("Noto Sans CJK JP"),
    fontdb::Family::Name("Noto Sans JP"),
    fontdb::Family::SansSerif,
];

/// `<pre>` の中を描く等幅のフォントの候補 (練習問題 3-5。先にあるものほど優先する)。
///
/// 日本語も幅がそろうよう、日本語の等幅のフォントを先に並べる。本文と同じ HackGen Console NF なら、
/// 本文のフォントをそのまま使う (読み込むフォントは増えない)。
const MONOSPACE_FAMILIES: [fontdb::Family<'_>; 5] = [
    fontdb::Family::Name("HackGen Console NF"),
    fontdb::Family::Name("BIZ UDGothic"),
    fontdb::Family::Name("MS Gothic"),
    fontdb::Family::Name("Noto Sans Mono CJK JP"),
    fontdb::Family::Monospace,
];

/// 本文のフォントにない文字を探すフォント (先にあるものほど優先する)。見つからないものは使わない。
const FALLBACK_FAMILIES: [&str; 6] = [
    // 絵文字 (Linux の Noto Emoji は白黒の輪郭だけの版。色付きの Noto Color Emoji は画像か
    // COLR v1 の形式で、まだ描けない)
    "Segoe UI Emoji",
    "Noto Emoji",
    // 簡体字
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    // ヘブライ文字・アラビア文字や記号など
    "Segoe UI",
    "Segoe UI Symbol",
];

/// 太さと傾きの組。`Fonts` と `Faces` は、この順にフォントの一覧を持つ。
const VARIANTS: [(Weight, Style); 4] = [
    (Weight::Normal, Style::Roman),
    (Weight::Bold, Style::Roman),
    (Weight::Normal, Style::Italic),
    (Weight::Bold, Style::Italic),
];

/// 太さと傾きの組が、`VARIANTS` の何番目か。
fn variant(weight: Weight, style: Style) -> usize {
    usize::from(weight == Weight::Bold) + 2 * usize::from(style == Style::Italic)
}

/// 1 つの色付きの字形で描く層の数の上限。Segoe UI Emoji の絵文字は多くても 120 層。
const MAX_COLOR_LAYERS: usize = 512;

/// 前の文字を絵文字として表示する印 (異体字セレクタ 16、U+FE0F)。例: ☀️ は ☀ と U+FE0F。
const EMOJI_PRESENTATION: char = '\u{FE0F}';

/// 太さと傾きの組 (`VARIANTS` の順) ごとの、使うフォントの一覧。
type Variants<T> = [Vec<T>; 4];

/// 文字を描くフォント。太さと傾きの組ごとに、本文のフォントとフォールバックの一覧を持つ。
pub struct Fonts {
    /// 読み込んだフォントのファイル。同じファイルは 1 回だけ読み込む。
    files: Vec<FontFile>,
    /// 太さと傾きの組ごとに使うフォント。最初が本文のフォント。
    variants: Variants<FaceSource>,
    /// `<pre>` の中で使うフォント (練習問題 3-5)。最初が等幅のフォントで、残りは本文の一覧と同じ。
    /// 等幅のフォントが本文のフォントと同じ (または見つからない) なら `None` で、本文の一覧を使う。
    monospace: Option<Variants<FaceSource>>,
}

/// 太さと傾きの組の一覧で使う、1 つのフォント。
#[derive(Debug, Clone, Copy)]
struct FaceSource {
    /// `Fonts::files` の何番目か。
    file: usize,
    /// 斜体のフォントがないので、字形を傾けて描く。
    oblique: bool,
}

impl Fonts {
    /// 本文のフォントと、フォールバックのフォントを、太さと傾きの組ごとに読み込む。
    ///
    /// 本文のフォントは、候補を順に試して、普通の太さのフォントが最初に読めたファミリーを使う
    /// (候補のファイルが壊れていても、次の候補で動けるように)。フォールバックは、読めたものだけを使う。
    pub fn load() -> Result<Self, FontError> {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        let mut loader = Loader {
            database: &database,
            files: Vec::new(),
        };
        let mut variants = Variants::default();
        for family in &FAMILIES {
            match loader.add_family(family, false, &mut variants) {
                Ok(()) => break,
                Err(err) => warn(&err),
            }
        }
        let Some(body) = variants[0]
            .first()
            .map(|source| loader.files[source.file].id)
        else {
            return Err(FontError::NotFound);
        };
        // 等幅のフォントは、本文のフォールバックを足す前に決める (本文の一覧と重なるかを見るため)
        let mut monospace = Variants::default();
        for family in &MONOSPACE_FAMILIES {
            if loader.query(family, Weight::Normal, Style::Roman) == Some(body) {
                break;
            }
            match loader.add_family(family, false, &mut monospace) {
                Ok(()) => break,
                Err(err) => warn(&err),
            }
        }
        for name in FALLBACK_FAMILIES {
            if let Err(err) = loader.add_family(&fontdb::Family::Name(name), true, &mut variants) {
                warn(&err);
            }
        }
        // 等幅のフォントにない文字 (絵文字など) は、本文の一覧で探す
        let monospace = (!monospace[0].is_empty()).then(|| {
            for (mono, body) in monospace.iter_mut().zip(&variants) {
                mono.extend_from_slice(body);
            }
            monospace
        });
        Ok(Self {
            files: loader.files,
            variants,
            monospace,
        })
    }

    /// 描くときと測るときに使うフォント。フォントのデータを借用するだけで、コピーはしない。
    pub fn faces(&self) -> Faces<'_> {
        let faces = |variants: &Variants<FaceSource>| {
            variants.each_ref().map(|sources| {
                sources
                    .iter()
                    .map(|source| self.files[source.file].face(source.oblique))
                    .collect()
            })
        };
        Faces {
            variants: faces(&self.variants),
            monospace: self.monospace.as_ref().map(faces),
        }
    }
}

/// フォントを読み込む途中の状態。OS のフォントの一覧 (`database`) は、読み込み終えたら捨てる。
struct Loader<'d> {
    database: &'d fontdb::Database,
    /// 読み込んだフォントのファイル (`Fonts::files` になる)。
    files: Vec<FontFile>,
}

impl Loader<'_> {
    /// ファミリー `family` のフォントを、太さと傾きの組ごとに読み込んで、一覧 `variants` の最後に足す。
    ///
    /// 普通の太さのフォントが見つからない、または読めなければ `Err`。太字や斜体のフォントが
    /// ない、または読めなければ、普通の太さのフォントで代える (斜体は傾けて描く)。
    /// `fallback` なら、描けないフォント (`FontFile::usable_as_fallback`) と、もう一覧にある
    /// フォントは足さない。
    fn add_family(
        &mut self,
        family: &fontdb::Family<'_>,
        fallback: bool,
        variants: &mut Variants<FaceSource>,
    ) -> Result<(), FontError> {
        let regular_id = self
            .query(family, Weight::Normal, Style::Roman)
            .ok_or(FontError::NotFound)?;
        let files = &self.files;
        if variants[0]
            .iter()
            .any(|source| files[source.file].id == regular_id)
        {
            return Ok(());
        }
        let Some(regular) = self.open(regular_id, fallback)? else {
            return Ok(());
        };
        // 傾けないフォント (普通の太さと太字)。`VARIANTS` は傾けない組が先なので、斜体の組を
        // 読むときには決まっている
        let mut roman = [regular; 2];
        for (i, &(weight, style)) in VARIANTS.iter().enumerate() {
            let file = match self.query(family, weight, style) {
                Some(id) if id != regular_id => match self.open(id, fallback) {
                    Ok(file) => file.unwrap_or(regular),
                    Err(err) => {
                        warn(&err);
                        regular
                    }
                },
                _ => regular,
            };
            let weight = usize::from(weight == Weight::Bold);
            if style == Style::Roman {
                roman[weight] = file;
            }
            let base = roman[weight];
            let has_italic = style == Style::Italic && file != base && self.is_italic(file);
            let sources = &mut variants[i];
            if style == Style::Roman || has_italic {
                sources.push(FaceSource {
                    file,
                    oblique: false,
                });
            }
            // 斜体のフォントがなければ、傾けないフォントを傾けて描く。斜体のフォントがあっても、
            // そこにない文字 (Segoe UI の斜体には、ヘブライ文字やアラビア文字がない) は、
            // 同じファミリーの傾けないフォントを傾けて描く
            if style == Style::Italic {
                sources.push(FaceSource {
                    file: base,
                    oblique: true,
                });
            }
        }
        Ok(())
    }

    /// ファミリー `family` の中で、太さと傾きがいちばん近いフォント (CSS のフォントの選び方)。
    /// 太字や斜体のフォントがなければ、普通の太さや傾けないフォントを返す。
    fn query(
        &self,
        family: &fontdb::Family<'_>,
        weight: Weight,
        style: Style,
    ) -> Option<fontdb::ID> {
        self.database.query(&fontdb::Query {
            families: std::slice::from_ref(family),
            weight: match weight {
                Weight::Normal => fontdb::Weight::NORMAL,
                Weight::Bold => fontdb::Weight::BOLD,
            },
            style: match style {
                Style::Roman => fontdb::Style::Normal,
                Style::Italic => fontdb::Style::Italic,
            },
            ..fontdb::Query::default()
        })
    }

    /// `Fonts::files` の `file` 番目が、斜体 (または斜めの) フォントか。
    fn is_italic(&self, file: usize) -> bool {
        self.database
            .face(self.files[file].id)
            .is_some_and(|face| face.style != fontdb::Style::Normal)
    }

    /// フォント `id` を読み込み、`Fonts::files` の何番目かを返す。読み込み済みなら、それを使う。
    /// `fallback` で、描けないフォントなら `None`。
    fn open(&mut self, id: fontdb::ID, fallback: bool) -> Result<Option<usize>, FontError> {
        let files = &mut self.files;
        if let Some(i) = files.iter().position(|file| file.id == id) {
            return Ok(Some(i));
        }
        let file = FontFile::open(self.database, id)?;
        if fallback && !file.usable_as_fallback() {
            return Ok(None);
        }
        files.push(file);
        Ok(Some(files.len() - 1))
    }
}

/// 見つかったのに読めなかったフォントを知らせる (ファイルが壊れている、差し替えられた、など)。
/// 見つからないだけのフォントは、入っていないのがふつうなので知らせない。
fn warn(err: &FontError) {
    if !matches!(err, FontError::NotFound) {
        eprintln!(
            "警告: {} (このフォントは使いません)",
            for_terminal(&err.to_string())
        );
    }
}

/// 描くときと測るときに使うフォント。太さと傾きの組ごとに、本文のフォントとフォールバックの一覧。
pub struct Faces<'a> {
    variants: Variants<Face<'a>>,
    /// `<pre>` の中で使うフォント (練習問題 3-5)。`None` なら本文と同じ。
    monospace: Option<Variants<Face<'a>>>,
}

impl<'a> Faces<'a> {
    /// `font` の太さと傾きで使うフォントの一覧。最初が本文 (`<pre>` の中なら等幅) のフォント。
    pub fn get(&self, font: Font) -> &[Face<'a>] {
        let variants = match &self.monospace {
            Some(monospace) if font.monospace => monospace,
            _ => &self.variants,
        };
        &variants[variant(font.weight, font.style)]
    }

    /// `text` を `font` で描く字形を、左から順に返す。フォントと字形と、左端からの位置 (論理ピクセル)。
    ///
    /// 改行などの制御文字と、異体字セレクタなど幅のない文字は描かない (「該当する文字なし」の
    /// 四角になるため)。どのフォントにもない文字は、本文のフォントの「該当する文字なし」の四角を描く。
    pub fn glyphs<'b>(
        &'b self,
        text: &'b str,
        font: Font,
    ) -> impl Iterator<Item = (&'b Face<'a>, GlyphId, f32)> + 'b {
        let faces = self.get(font);
        let pixels = font.pixels();
        let mut chars = text.chars().peekable();
        let mut x = 0.0;
        std::iter::from_fn(move || {
            loop {
                let c = chars.next()?;
                if c.is_control() || is_zero_width(c) {
                    continue;
                }
                // U+FE0F (絵文字として表示) が続く文字は、絵文字のフォントを先に探す (練習問題 2-5)
                let emoji = chars.peek() == Some(&EMOJI_PRESENTATION);
                let (face, id) = find_glyph(faces, c, emoji).unwrap_or((&faces[0], GlyphId(0)));
                let at = x;
                x += face.advance(id, pixels);
                return Some((face, id, at));
            }
        })
    }
}

impl Measure for Faces<'_> {
    /// 字形の送り幅を足したもの。字詰め (カーニング) やリガチャは扱わない (#13)。
    fn measure(&self, text: &str, font: Font) -> f32 {
        self.glyphs(text, font)
            .last()
            .map_or(0.0, |(face, id, x)| x + face.advance(id, font.pixels()))
    }

    /// 本文のフォントのアセントとディセント (フォールバックのフォントの文字も、本文のフォントの
    /// ベースラインにそろえて描く)。
    fn metrics(&self, font: Font) -> Metrics {
        let face = &self.get(font)[0];
        let scaled = face.font.as_scaled(face.scale(font.pixels()));
        Metrics {
            ascent: scaled.ascent(),
            descent: -scaled.descent(),
        }
    }
}

/// 描くときに使うフォント。字形と、あれば色の情報。
pub struct Face<'a> {
    pub font: FontRef<'a>,
    color: Option<ColorTable<'a>>,
    /// 斜体のフォントがないので、字形を傾けて描く。
    pub oblique: bool,
}

impl Face<'_> {
    /// 字形 `id` が色付きなら、下から順に重ねる層を返す。
    pub fn color_layers(&self, id: GlyphId) -> Option<impl Iterator<Item = Layer> + '_> {
        self.color.as_ref()?.layers(id)
    }

    /// 1 em が `pixels` ピクセルになる大きさ。
    ///
    /// ab_glyph の大きさ (`PxScale`) は 1 em ではなく、アセントからディセントまでの高さで表すので、
    /// フォントごとに直す (フォールバックのフォントの文字も、本文と同じ大きさにそろう)。
    pub fn scale(&self, pixels: f32) -> PxScale {
        let units_per_em = self
            .font
            .units_per_em()
            .expect("読み込むときに 1 em の大きさを確かめたフォント");
        PxScale::from(pixels * self.font.height_unscaled() / units_per_em)
    }

    /// 字形 `id` の送り幅 (1 em が `pixels` ピクセルのとき)。
    fn advance(&self, id: GlyphId, pixels: f32) -> f32 {
        self.font.as_scaled(self.scale(pixels)).h_advance(id)
    }

    /// 色の情報を持つか (絵文字のフォントか)。
    fn has_colors(&self) -> bool {
        self.color.is_some()
    }

    /// 傾けて描くかだけを変えた写し (テストで、斜体のフォントがあるかどうかによらず確かめるため)。
    /// 使うのは Windows だけで動くテストなので、ほかの環境では作らない (使わない関数の警告になる)。
    #[cfg(all(test, windows))]
    pub fn clone_with_oblique(&self, oblique: bool) -> Self {
        Self {
            font: self.font.clone(),
            color: self.color,
            oblique,
        }
    }
}

/// 色付きの字形の 1 つの層。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    /// 層の形の字形。
    pub glyph: GlyphId,
    /// 塗る色 (`0xAARRGGBB`。AA は不透明度)。`None` なら文字の色で塗る。
    pub color: Option<u32>,
}

/// `faces` の中から、文字 `c` の字形を持つフォントと、その字形を探す。
///
/// `prefer_color` なら (U+FE0F「絵文字として表示」が続く文字)、色の情報を持つフォントを先に探す。
pub fn find_glyph<'a, 'b>(
    faces: &'b [Face<'a>],
    c: char,
    prefer_color: bool,
) -> Option<(&'b Face<'a>, GlyphId)> {
    let glyph = |face: &'b Face<'a>| {
        let id = face.font.glyph_id(c);
        (id.0 != 0).then_some((face, id))
    };
    let colored = prefer_color
        .then(|| {
            faces
                .iter()
                .filter(|face| face.has_colors())
                .find_map(glyph)
        })
        .flatten();
    colored.or_else(|| faces.iter().find_map(glyph))
}

/// 幅を取らず、描かない文字か (練習問題 2-5)。
///
/// 異体字セレクタ (U+FE00〜U+FE0F・U+E0100〜U+E01EF)、ゼロ幅の空白や接合子 (U+200B〜U+200F)、
/// 見えない演算子など (U+2060〜U+2064)、バイト順マーク (U+FEFF)。どれも前後の文字の見た目を
/// 変えるための文字で、それだけを描くと「該当する文字なし」の四角になる。
///
/// ソフトハイフン (U+00AD) も、折り返さないところでは見せない (練習問題 3-3。行末で折り返したとき
/// だけ、並べる側がハイフンを描く)。
fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2060}'..='\u{2064}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// メモリに割り当てたフォントのファイル。
struct FontFile {
    data: Mmap,
    /// フォントのコレクション (`.ttc`) の中の何番目のフォントか。
    index: u32,
    /// fontdb の中での番号 (同じフォントを 2 回読み込まないために使う)。
    id: fontdb::ID,
}

impl FontFile {
    /// OS のフォントの一覧から、番号 `id` のフォントを読み込む。
    fn open(database: &fontdb::Database, id: fontdb::ID) -> Result<Self, FontError> {
        let (source, index) = database
            .face_source(id)
            .expect("一覧で見つかったフォントには、読み込み元がある");
        // OS のフォントは、ファイルから読み込んだものしかない
        let (fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _)) = source else {
            return Err(FontError::NotFound);
        };
        let data = File::open(&path)
            .and_then(|file| map_file(&file))
            .map_err(|source| FontError::Io {
                path: path.clone(),
                source,
            })?;
        // 描くたびに確かめずに済むよう、読めるフォントかどうかを先に確かめておく。
        // 大きさを決めるのに使う 1 em の大きさと高さが正でないフォントも、壊れているものとする
        // (幅が無限大や NaN になり、並べられないため)
        let usable = FontRef::try_from_slice_and_index(&data, index).is_ok_and(|font| {
            font.units_per_em().is_some_and(|units| units > 0.0) && font.height_unscaled() > 0.0
        });
        if !usable {
            return Err(FontError::Invalid(path));
        }
        Ok(Self { data, index, id })
    }

    /// フォールバックに使えるか。
    ///
    /// 字形の輪郭 (TrueType の glyf、または CFF) のないフォント (画像だけの絵文字のフォントなど) と、
    /// 色の情報が COLR v1 だけのフォント (絵文字の字形そのものには輪郭がない) は、絵文字を
    /// 見つけても描けず、空白になってしまうので使わない。
    fn usable_as_fallback(&self) -> bool {
        let has_outlines = [*b"glyf", *b"CFF ", *b"CFF2"]
            .into_iter()
            .any(|tag| find_table(&self.data, self.index, tag).is_some());
        let has_colr = find_table(&self.data, self.index, *b"COLR").is_some();
        has_outlines && (!has_colr || ColorTable::parse(&self.data, self.index).is_some())
    }

    /// 描くときに使うフォント。フォントのデータを借用するだけで、コピーはしない。
    fn face(&self, oblique: bool) -> Face<'_> {
        Face {
            font: FontRef::try_from_slice_and_index(&self.data, self.index)
                .expect("open で読めることを確かめたフォント"),
            color: ColorTable::parse(&self.data, self.index),
            oblique,
        }
    }
}

/// 色付きの字形の情報 (OpenType の COLR 表の v0 の部分と、CPAL 表の最初の色の組)。
///
/// v0 は、字形ごとに「形 (別の字形) と色」の層を下から重ねる形式。COLR v1 (グラデーションなど)
/// にはまだ対応しないが、v1 の表にも v0 の部分があれば、それを使う。
#[derive(Debug, Clone, Copy)]
struct ColorTable<'a> {
    /// COLR 表の BaseGlyphRecord の並び (字形の番号の順)。1 つ 6 バイト。
    base_glyphs: &'a [u8],
    /// COLR 表の LayerRecord の並び。1 つ 4 バイト。
    layers: &'a [u8],
    /// CPAL 表の最初の色の組。1 つ 4 バイト (青・緑・赤・不透明度)。
    palette: &'a [u8],
}

impl<'a> ColorTable<'a> {
    /// フォントのデータから COLR と CPAL を探して読む。どちらかがない、または壊れていれば `None`。
    fn parse(data: &'a [u8], index: u32) -> Option<Self> {
        Self::from_tables(
            find_table(data, index, *b"COLR")?,
            find_table(data, index, *b"CPAL")?,
        )
    }

    /// COLR 表と CPAL 表の中身から読む。v0 の色付きの字形が 1 つもなければ None。
    fn from_tables(colr: &'a [u8], cpal: &'a [u8]) -> Option<Self> {
        let base_glyphs = slice(colr, read_u32(colr, 4)?, usize::from(read_u16(colr, 2)?), 6)?;
        if base_glyphs.is_empty() {
            return None;
        }
        let layers = slice(
            colr,
            read_u32(colr, 8)?,
            usize::from(read_u16(colr, 12)?),
            4,
        )?;
        let entries = usize::from(read_u16(cpal, 2)?);
        let records = usize::try_from(read_u32(cpal, 8)?).ok()?;
        // 最初の色の組が、色の記録の何番目から始まるか
        let first = usize::from(read_u16(cpal, 12)?);
        let start = records.checked_add(first.checked_mul(4)?)?;
        let palette = slice(cpal, u32::try_from(start).ok()?, entries, 4)?;
        Some(Self {
            base_glyphs,
            layers,
            palette,
        })
    }

    /// 字形 `id` の層。色付きの字形でなければ `None`。
    fn layers(&self, id: GlyphId) -> Option<impl Iterator<Item = Layer> + '_> {
        // BaseGlyphRecord は字形の番号の順に並んでいるので、二分探索で探す
        let (records, _) = self.base_glyphs.as_chunks::<6>();
        let at = records
            .binary_search_by_key(&id.0, |record| u16::from_be_bytes([record[0], record[1]]))
            .ok()?;
        let record = &records[at];
        let first = usize::from(u16::from_be_bytes([record[2], record[3]]));
        // 細工されたフォントで描くのが極端に遅くならないよう、層の数に上限を設ける
        let count = usize::from(u16::from_be_bytes([record[4], record[5]])).min(MAX_COLOR_LAYERS);
        Some((first..first + count).filter_map(|layer| {
            let glyph = read_u16(self.layers, layer.checked_mul(4)?)?;
            let palette_index = read_u16(self.layers, layer * 4 + 2)?;
            Some(Layer {
                glyph: GlyphId(glyph),
                color: self.color(palette_index),
            })
        }))
    }

    /// 色の組の `index` 番目の色 (`0xAARRGGBB`)。0xFFFF (文字の色で塗る) や範囲の外なら `None`。
    fn color(&self, index: u16) -> Option<u32> {
        let start = usize::from(index) * 4;
        let [blue, green, red, alpha] = self.palette.get(start..start + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes([alpha, red, green, blue]))
    }
}

/// `data` の `offset` から、1 つ `size` バイトの記録が `count` 個並んだ部分。範囲の外なら `None`。
fn slice(data: &[u8], offset: u32, count: usize, size: usize) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(count.checked_mul(size)?)?;
    data.get(start..end)
}

/// フォントのファイルから、表 `tag` の中身を探す。`.ttc` なら `index` 番目のフォントの表。
fn find_table(data: &[u8], index: u32, tag: [u8; 4]) -> Option<&[u8]> {
    let start = if data.get(..4)? == b"ttcf" {
        let at = usize::try_from(index)
            .ok()?
            .checked_mul(4)?
            .checked_add(12)?;
        usize::try_from(read_u32(data, at)?).ok()?
    } else {
        0
    };
    let count = usize::from(read_u16(data, start.checked_add(4)?)?);
    let records = data.get(start.checked_add(12)?..)?;
    records
        .as_chunks::<16>()
        .0
        .iter()
        .take(count)
        .find_map(|record| {
            (record.get(..4)? == tag).then_some(())?;
            slice(
                data,
                read_u32(record, 8)?,
                usize::try_from(read_u32(record, 12)?).ok()?,
                1,
            )
        })
}

/// `data` の `at` から、ビッグエンディアンの 2 バイトの数を読む。範囲の外なら `None`。
fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

/// `data` の `at` から、ビッグエンディアンの 4 バイトの数を読む。範囲の外なら `None`。
fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// ファイルを読み取り専用でメモリに割り当てる。
///
/// 割り当てている間にファイルを書き換えられると、Rust が前提とする「借用中のデータは
/// 変わらない」が崩れるので `unsafe` になる。割り当てるのは OS のフォントのファイルだけで、
/// ふつうはブラウザの動作中に書き換えられない。Windows では、割り当て中のファイルを
/// 切り詰めることはできない。Unix で切り詰められた場合は、その部分を読んだ時点で
/// プロセスが止まる (データが黙って壊れるのではない)。
#[expect(
    unsafe_code,
    reason = "メモリマップはこのプロジェクトで唯一の unsafe。安全の前提は上の説明のとおり"
)]
fn map_file(file: &File) -> io::Result<Mmap> {
    // SAFETY: 上の doc コメントのとおり、OS のフォントのファイルは動作中に書き換えられない前提
    unsafe { Mmap::map(file) }
}

/// フォントを読み込めなかった理由。
///
/// エラーを表示するときにパスを示すので、パスは借用せず `PathBuf` で持つ。
#[derive(Debug)]
pub enum FontError {
    /// 使えるフォントが見つからない。
    NotFound,
    /// フォントのファイルを開けない、または割り当てられない。
    Io { path: PathBuf, source: io::Error },
    /// フォントとして読めない。
    Invalid(PathBuf),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "文字を描くためのフォントが見つかりません"),
            Self::Io { path, .. } => {
                write!(f, "フォントのファイルを開けません: {}", path.display())
            }
            Self::Invalid(path) => {
                write!(f, "フォントとして読めません: {}", path.display())
            }
        }
    }
}

impl Error for FontError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NotFound | Self::Invalid(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// COLR 表 (v0) を作る。`bases` は (字形, 最初の層, 層の数)、`layers` は (字形, 色の番号)。
    fn colr(bases: &[(u16, u16, u16)], layers: &[(u16, u16)]) -> Vec<u8> {
        let base_offset = 14u32;
        let layer_offset = base_offset + 6 * bases.len() as u32;
        let mut table = Vec::new();
        table.extend(0u16.to_be_bytes());
        table.extend((bases.len() as u16).to_be_bytes());
        table.extend(base_offset.to_be_bytes());
        table.extend(layer_offset.to_be_bytes());
        table.extend((layers.len() as u16).to_be_bytes());
        for &(glyph, first, count) in bases {
            table.extend(glyph.to_be_bytes());
            table.extend(first.to_be_bytes());
            table.extend(count.to_be_bytes());
        }
        for &(glyph, palette_index) in layers {
            table.extend(glyph.to_be_bytes());
            table.extend(palette_index.to_be_bytes());
        }
        table
    }

    /// CPAL 表を作る。色の組は 1 つ。`colors` は (青, 緑, 赤, 不透明度)。
    fn cpal(colors: &[[u8; 4]]) -> Vec<u8> {
        let mut table = Vec::new();
        table.extend(0u16.to_be_bytes());
        table.extend((colors.len() as u16).to_be_bytes());
        table.extend(1u16.to_be_bytes());
        table.extend((colors.len() as u16).to_be_bytes());
        table.extend(14u32.to_be_bytes());
        table.extend(0u16.to_be_bytes());
        for color in colors {
            table.extend(color);
        }
        table
    }

    #[test]
    fn reads_color_layers() {
        // 字形 5 は 2 層 (字形 10 を赤、字形 11 を文字の色)。字形 7 は 1 層 (字形 12 を半透明の青)
        let colr = colr(&[(5, 0, 2), (7, 2, 1)], &[(10, 0), (11, 0xFFFF), (12, 1)]);
        let cpal = cpal(&[[0, 0, 255, 255], [255, 0, 0, 128]]);
        let table = ColorTable::from_tables(&colr, &cpal).unwrap();
        let layers = |glyph| {
            table
                .layers(GlyphId(glyph))
                .map(Iterator::collect::<Vec<_>>)
        };
        assert_eq!(
            layers(5),
            Some(vec![
                Layer {
                    glyph: GlyphId(10),
                    color: Some(0xFFFF_0000)
                },
                Layer {
                    glyph: GlyphId(11),
                    color: None
                },
            ])
        );
        assert_eq!(
            layers(7),
            Some(vec![Layer {
                glyph: GlyphId(12),
                color: Some(0x8000_00FF)
            }])
        );
        // 色付きでない字形
        assert_eq!(layers(6), None);
    }

    #[test]
    fn ignores_broken_color_tables() {
        let colr = colr(&[(5, 0, 2)], &[(10, 0), (11, 9)]);
        let cpal = cpal(&[[0, 0, 255, 255]]);
        // 表が途中で切れていたら、色の情報はないものとする
        assert!(ColorTable::from_tables(&colr[..colr.len() - 1], &cpal).is_none());
        assert!(ColorTable::from_tables(&colr, &cpal[..cpal.len() - 1]).is_none());
        assert!(ColorTable::from_tables(&[], &[]).is_none());
        // v0 の色付きの字形が 1 つもない (COLR v1 だけの) フォントは、色の情報がないものとする
        assert!(ColorTable::from_tables(&self::colr(&[], &[]), &cpal).is_none());
        // 色の組の外の色は、文字の色で塗る
        let table = ColorTable::from_tables(&colr, &cpal).unwrap();
        let layers: Vec<_> = table.layers(GlyphId(5)).unwrap().collect();
        assert_eq!(layers[1].color, None);
        // 層の範囲が表の外を指していたら、その層は描かない
        let colr = self::colr(&[(5, 0, 3)], &[(10, 0)]);
        let table = ColorTable::from_tables(&colr, &cpal).unwrap();
        assert_eq!(table.layers(GlyphId(5)).unwrap().count(), 1);
    }

    #[test]
    fn finds_tables_in_font_files() {
        // 表が 2 つの sfnt (表の記録は 12 バイト目から 16 バイトずつ)
        let mut font = vec![0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        for (tag, offset, length) in [(b"COLR", 44u32, 2u32), (b"CPAL", 46, 3)] {
            font.extend(tag);
            font.extend([0; 4]);
            font.extend(offset.to_be_bytes());
            font.extend(length.to_be_bytes());
        }
        font.extend([1, 2, 3, 4, 5]);
        assert_eq!(find_table(&font, 0, *b"COLR"), Some(&[1, 2][..]));
        assert_eq!(find_table(&font, 0, *b"CPAL"), Some(&[3, 4, 5][..]));
        assert_eq!(find_table(&font, 0, *b"glyf"), None);
        // 表が範囲の外を指していたら、ないものとする
        assert_eq!(find_table(&font[..47], 0, *b"CPAL"), None);
        // 壊れたファイルでも止まらない
        assert_eq!(find_table(b"ttcf", 0, *b"COLR"), None);
        assert_eq!(find_table(&[], 0, *b"COLR"), None);
    }

    #[test]
    fn detects_zero_width_characters() {
        assert!(is_zero_width(EMOJI_PRESENTATION));
        assert!(is_zero_width('\u{200D}'));
        assert!(is_zero_width('\u{FEFF}'));
        assert!(is_zero_width('\u{E0100}'));
        assert!(is_zero_width('\u{AD}'));
        assert!(!is_zero_width(' '));
        assert!(!is_zero_width('😀'));
    }

    #[test]
    fn numbers_variants_in_order() {
        for (i, &(weight, style)) in VARIANTS.iter().enumerate() {
            assert_eq!(variant(weight, style), i);
        }
    }

    /// テストで使う本文の大きさのフォント (12 ポイント = 16 ピクセル)。
    #[cfg(windows)]
    const NORMAL: Font = Font {
        size: 12,
        weight: Weight::Normal,
        style: Style::Roman,
        monospace: false,
    };

    // フォントの有無は環境によるので、フォントが必ずある Windows でだけ確かめる
    #[cfg(windows)]
    #[test]
    fn loads_system_fonts_with_fallbacks() {
        let fonts = Fonts::load().unwrap();
        let faces = fonts.faces();
        let normal = faces.get(NORMAL);
        assert!(find_glyph(normal, 'A', false).is_some());
        // 絵文字は、色の情報を持つフォント (Segoe UI Emoji) で見つかる
        let (face, id) = find_glyph(normal, '😀', false).unwrap();
        assert!(face.color_layers(id).is_some());
        // ☀ は本文のフォントにもあるが、U+FE0F が続くときは絵文字のフォントを使う
        let (face, id) = find_glyph(normal, '☀', true).unwrap();
        assert!(face.color_layers(id).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn loads_bold_and_italic_variants() {
        let fonts = Fonts::load().unwrap();
        // 本文のフォント (HackGen Console NF・Yu Gothic・Arial など) には、太字のフォントがある
        let regular = fonts.variants[0][0];
        let bold = fonts.variants[variant(Weight::Bold, Style::Roman)][0];
        assert_ne!(regular.file, bold.file);
        assert!(!regular.oblique && !bold.oblique);
        // 斜体のフォントがなければ、同じ太さのフォントを傾けて描く。あれば傾けない
        for (weight, base) in [(Weight::Normal, regular), (Weight::Bold, bold)] {
            let italic = fonts.variants[variant(weight, Style::Italic)][0];
            assert_eq!(italic.oblique, italic.file == base.file);
        }
        // 斜体の組には、傾けない組のフォントを傾けたものが、同じ順にすべてそろっている
        // (斜体のフォントにない文字も、傾けて描けるように)
        for weight in [Weight::Normal, Weight::Bold] {
            let roman = &fonts.variants[variant(weight, Style::Roman)];
            let italic = &fonts.variants[variant(weight, Style::Italic)];
            let slanted: Vec<_> = italic
                .iter()
                .filter(|s| s.oblique)
                .map(|s| s.file)
                .collect();
            let upright: Vec<_> = roman.iter().map(|s| s.file).collect();
            assert_eq!(slanted, upright);
        }
        // Segoe UI には斜体のフォントがあるが、そこにないアラビア文字は、傾けないフォントを傾けて描く。
        // 本文のフォントがアラビア文字を持つ環境 (日本語のフォントがなく Arial になったときなど) では、
        // 本文のフォントで描くので確かめない
        let faces = fonts.faces();
        if find_glyph(&faces.get(NORMAL)[..1], 'ب', false).is_none() {
            let italic = Font {
                style: Style::Italic,
                ..NORMAL
            };
            let (face, _) = find_glyph(faces.get(italic), 'ب', false).unwrap();
            assert!(face.oblique);
        }
    }

    #[cfg(windows)]
    #[test]
    fn uses_monospace_font_in_pre() {
        let fonts = Fonts::load().unwrap();
        let faces = fonts.faces();
        let monospace = Font {
            monospace: true,
            ..NORMAL
        };
        // 等幅のフォント (HackGen Console NF か BIZ UDGothic など) では、i と W の幅が同じ
        assert_eq!(faces.measure("i", monospace), faces.measure("W", monospace));
        // 日本語の等幅のフォントなら、日本語の文字は英数字の 2 倍。日本語のフォントのない環境では
        // OS の標準の等幅 (Courier New など) になり、日本語はフォールバックで描くので確かめない
        if find_glyph(&faces.get(monospace)[..1], '日', false).is_some() {
            assert_eq!(
                faces.measure("日", monospace),
                faces.measure("ii", monospace)
            );
        }
        // 等幅のフォントにない文字 (絵文字) も、本文と同じフォールバックで描ける
        let (face, id) = find_glyph(faces.get(monospace), '😀', false).unwrap();
        assert!(face.color_layers(id).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn measures_text_with_fallback_fonts() {
        let fonts = Fonts::load().unwrap();
        let faces = fonts.faces();
        let em = NORMAL.pixels();
        // 絵文字は、絵文字のフォントの送り幅で測る
        let emoji = faces.measure("😀", NORMAL);
        assert!(emoji > em * 0.5 && emoji < em * 2.0, "{emoji}");
        // 幅のない文字や改行は、幅に数えない
        assert_eq!(
            faces.measure("a\u{200B}\u{200D}\n", NORMAL),
            faces.measure("a", NORMAL)
        );
        assert_eq!(faces.measure("", NORMAL), 0.0);
        // 幅は大きさに比例する
        let double = Font { size: 24, ..NORMAL };
        let ratio = faces.measure("日本 abc", double) / faces.measure("日本 abc", NORMAL);
        assert!((ratio - 2.0).abs() < 0.001, "{ratio}");
        let metrics = faces.metrics(NORMAL);
        assert!(metrics.ascent > 0.0 && metrics.descent >= 0.0);
    }

    #[test]
    fn reports_path_of_unreadable_font() {
        let err = FontError::Invalid(PathBuf::from("broken.ttf"));
        assert!(err.to_string().contains("broken.ttf"));
    }
}
