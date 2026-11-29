//! 文字を描くためのフォントを、OS のフォントから探して読み込む。
//!
//! フォントのファイルは大きい (Yu Gothic は 13 MB ほど) ので、読み込まずにメモリに割り当てる
//! (メモリマップ)。読み込むとその分がまるごとこのプロセスのメモリになるが、割り当てれば
//! 描くときに使う部分だけを OS がファイルから読み、ほかのプロセスとも共有できる。
//! メモリマップには `unsafe` が要るので、このファイルの `map_file` に閉じ込める。

use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::PathBuf;

use ab_glyph::FontRef;
use memmap2::Mmap;

/// 探すフォントの名前 (先にあるものほど優先する)。日本語を描けるものを先に並べる。
const FAMILIES: [fontdb::Family<'_>; 5] = [
    fontdb::Family::Name("Yu Gothic"),
    fontdb::Family::Name("Meiryo"),
    fontdb::Family::Name("Noto Sans CJK JP"),
    fontdb::Family::Name("Noto Sans JP"),
    fontdb::Family::SansSerif,
];

/// メモリに割り当てたフォントのファイル。
pub struct Font {
    data: Mmap,
    /// フォントのコレクション (`.ttc`) の中の何番目のフォントか。
    index: u32,
}

impl Font {
    /// OS のフォントから、日本語を描けるものを探して読み込む。
    pub fn load() -> Result<Self, FontError> {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        let query = fontdb::Query {
            families: &FAMILIES,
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
        Ok(Self { data, index })
    }

    /// 描くときに使うフォント。フォントのデータを借用するだけで、コピーはしない。
    pub fn face(&self) -> FontRef<'_> {
        FontRef::try_from_slice_and_index(&self.data, self.index)
            .expect("load で読めることを確かめたフォント")
    }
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

    // フォントの有無は環境によるので、フォントが必ずある Windows でだけ確かめる
    #[cfg(windows)]
    #[test]
    fn loads_a_system_font() {
        use ab_glyph::Font as _;

        let font = Font::load().unwrap();
        assert_ne!(font.face().glyph_id('A').0, 0);
    }

    #[test]
    fn reports_path_of_unreadable_font() {
        let err = FontError::Invalid(PathBuf::from("broken.ttf"));
        assert!(err.to_string().contains("broken.ttf"));
    }
}
