//! 文字を描くためのフォントを、OS のフォントから探して読み込む。
//!
//! フォントのファイルは大きい (Yu Gothic は 13 MB ほど) ので、読み込まずにメモリに割り当てる
//! (メモリマップ)。読み込むとその分がまるごとこのプロセスのメモリになるが、割り当てれば
//! 描くときに使う部分だけを OS がファイルから読み、ほかのプロセスとも共有できる。
//! メモリマップには `unsafe` が要るので、このファイルの `map_file` に閉じ込める。
//!
//! 本文のフォントにない文字 (絵文字・簡体字・ヘブライ文字など) は、ほかのフォントで探す
//! (フォールバック。練習問題 2-5)。絵文字のフォントの色 (COLR 表の v0 の部分と CPAL 表) も読む。
//!
//! フォントのファイルは、ユーザーが自分で入れたもの (書き換えられうるもの) もあるので、
//! 中身を信用しない。字形を読むのは `unsafe` を禁止した ttf-parser (ab_glyph の中) で、
//! 色の表も範囲を確かめながら読む。読めないフォントは飛ばして、次の候補を使う。

use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::PathBuf;

use ab_glyph::{Font as _, FontRef, GlyphId};
use memmap2::Mmap;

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

/// 1 つの色付きの字形で描く層の数の上限。Segoe UI Emoji の絵文字は多くても 120 層。
const MAX_COLOR_LAYERS: usize = 512;

/// 文字を描くフォントの一覧。最初のものが本文のフォントで、残りはフォールバック。
pub struct Fonts {
    list: Vec<Font>,
}

impl Fonts {
    /// 本文のフォントと、フォールバックのフォントを読み込む。
    ///
    /// 本文のフォントは、候補を順に試して最初に読めたものを使う (候補のファイルが壊れていても、
    /// 次の候補で動けるように)。フォールバックは、読めたものだけを使う。
    pub fn load() -> Result<Self, FontError> {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        let mut primary = None;
        for family in &FAMILIES {
            if let Ok(font) = Font::find(&database, family).inspect_err(warn) {
                primary = Some(font);
                break;
            }
        }
        let mut list = vec![primary.ok_or(FontError::NotFound)?];
        for name in FALLBACK_FAMILIES {
            let Some(font) = Font::find(&database, &fontdb::Family::Name(name))
                .inspect_err(warn)
                .ok()
            else {
                continue;
            };
            if font.usable_as_fallback() && !list.iter().any(|known| known.id == font.id) {
                list.push(font);
            }
        }
        Ok(Self { list })
    }

    /// 描くときに使うフォントの一覧。フォントのデータを借用するだけで、コピーはしない。
    pub fn faces(&self) -> Vec<Face<'_>> {
        self.list.iter().map(Font::face).collect()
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

/// 描くときに使うフォント。字形と、あれば色の情報。
pub struct Face<'a> {
    pub font: FontRef<'a>,
    color: Option<ColorTable<'a>>,
}

impl Face<'_> {
    /// 字形 `id` が色付きなら、下から順に重ねる層を返す。
    pub fn color_layers(&self, id: GlyphId) -> Option<impl Iterator<Item = Layer> + '_> {
        self.color.as_ref()?.layers(id)
    }

    /// 色の情報を持つか (絵文字のフォントか)。
    fn has_colors(&self) -> bool {
        self.color.is_some()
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

/// メモリに割り当てたフォントのファイル。
struct Font {
    data: Mmap,
    /// フォントのコレクション (`.ttc`) の中の何番目のフォントか。
    index: u32,
    /// fontdb の中での番号 (同じフォントを 2 回読み込まないために使う)。
    id: fontdb::ID,
}

impl Font {
    /// OS のフォントから `family` を探して読み込む。
    fn find(database: &fontdb::Database, family: &fontdb::Family<'_>) -> Result<Self, FontError> {
        let query = fontdb::Query {
            families: std::slice::from_ref(family),
            ..fontdb::Query::default()
        };
        let id = database.query(&query).ok_or(FontError::NotFound)?;
        let (source, index) = database
            .face_source(id)
            .expect("query で見つかったフォントには、読み込み元がある");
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
        // 描くたびに確かめずに済むよう、読めるフォントかどうかを先に確かめておく
        if FontRef::try_from_slice_and_index(&data, index).is_err() {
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
    fn face(&self) -> Face<'_> {
        Face {
            font: FontRef::try_from_slice_and_index(&self.data, self.index)
                .expect("find で読めることを確かめたフォント"),
            color: ColorTable::parse(&self.data, self.index),
        }
    }
}

/// 色付きの字形の情報 (OpenType の COLR 表の v0 の部分と、CPAL 表の最初の色の組)。
///
/// v0 は、字形ごとに「形 (別の字形) と色」の層を下から重ねる形式。COLR v1 (グラデーションなど)
/// にはまだ対応しないが、v1 の表にも v0 の部分があれば、それを使う。
#[derive(Debug)]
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

    // フォントの有無は環境によるので、フォントが必ずある Windows でだけ確かめる
    #[cfg(windows)]
    #[test]
    fn loads_system_fonts_with_fallbacks() {
        let fonts = Fonts::load().unwrap();
        let faces = fonts.faces();
        assert!(find_glyph(&faces, 'A', false).is_some());
        // 絵文字は、色の情報を持つフォント (Segoe UI Emoji) で見つかる
        let (face, id) = find_glyph(&faces, '😀', false).unwrap();
        assert!(face.color_layers(id).is_some());
        // ☀ は本文のフォントにもあるが、U+FE0F が続くときは絵文字のフォントを使う
        let (face, id) = find_glyph(&faces, '☀', true).unwrap();
        assert!(face.color_layers(id).is_some());
    }

    #[test]
    fn reports_path_of_unreadable_font() {
        let err = FontError::Invalid(PathBuf::from("broken.ttf"));
        assert!(err.to_string().contains("broken.ttf"));
    }
}
