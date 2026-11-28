//! 圧縮された本文の展開 (練習問題 1-9)。
//!
//! 展開の実装 (flate2。中身は Rust 製の miniz_oxide) に依存するのはこのファイルだけ。
//! 呼び出し側には「圧縮の形式」と「展開したバイト列を読める `Read`」としてだけ見せるので、
//! 実装を差し替えるときはこのファイルの中を書き換えれば済む。
//! 展開した大きさの上限は、読む側 (`http` モジュール) が数える。

use std::io::{self, Read};

// 入力はメモリにある `&[u8]` なので、`bufread` 版を使う。`read` 版は入力を読むための
// 32 KiB のバッファを別に確保する
use flate2::bufread::{DeflateDecoder, GzDecoder, ZlibDecoder};

/// 展開できる圧縮の形式 (Content-Encoding や Transfer-Encoding に書かれる名前)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    /// `gzip` (昔の書き方の `x-gzip` も含む)。形式は RFC 1952。
    Gzip,
    /// `deflate`。仕様では zlib 形式 (RFC 1950) だが、zlib のヘッダを付けずに
    /// 生の deflate (RFC 1951) で送るサーバーもあるので、両方を受け付ける。
    Deflate,
}

impl Coding {
    /// 形式の名前から `Coding` を決める (大文字・小文字は区別しない)。未対応の形式なら `None`。
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
            Some(Self::Gzip)
        } else if name.eq_ignore_ascii_case("deflate") {
            Some(Self::Deflate)
        } else {
            None
        }
    }
}

/// `data` を展開しながら読む `Read`。
///
/// データが壊れていたり途中で切れていたりすると、読むときに `io::Error` を返す。
pub enum Decoder<'a> {
    /// 本文のない圧縮レスポンス (Content-Length: 0 など)。展開せずに空として扱う。
    Empty,
    Gzip(GzDecoder<&'a [u8]>),
    Zlib(ZlibDecoder<&'a [u8]>),
    Deflate(DeflateDecoder<&'a [u8]>),
}

impl<'a> Decoder<'a> {
    pub fn new(coding: Coding, data: &'a [u8]) -> Self {
        if data.is_empty() {
            return Self::Empty;
        }
        match coding {
            // gzip のデータの後ろに余分なバイトが続いていても、最初のデータだけを読む (Chrome と同じ)
            Coding::Gzip => Self::Gzip(GzDecoder::new(data)),
            Coding::Deflate if has_zlib_header(data) => Self::Zlib(ZlibDecoder::new(data)),
            // zlib のヘッダがなければ、生の deflate として読む (一般的なブラウザと同じ)
            Coding::Deflate => Self::Deflate(DeflateDecoder::new(data)),
        }
    }
}

impl Read for Decoder<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Empty => Ok(0),
            Self::Gzip(decoder) => decoder.read(buf),
            Self::Zlib(decoder) => decoder.read(buf),
            Self::Deflate(decoder) => decoder.read(buf),
        }
    }
}

/// zlib 形式のヘッダ (RFC 1950 2.2 節) で始まっているか。
///
/// 1 バイト目の下位 4 ビットが圧縮方式 (8 が deflate)。先頭の 2 バイトを 16 ビットの数とみると
/// 31 で割り切れるように作られている。
fn has_zlib_header(data: &[u8]) -> bool {
    match data {
        [cmf, flg, ..] => (cmf & 0x0F) == 8 && ((u16::from(*cmf) << 8) | u16::from(*flg)) % 31 == 0,
        _ => false,
    }
}

/// テスト用に gzip で圧縮する。
#[cfg(test)]
pub fn gzip(data: &[u8]) -> Vec<u8> {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::{DeflateEncoder, ZlibEncoder};
    use std::io::Write;

    const TEXT: &[u8] = "<p>こんにちは、gzip</p>".as_bytes();

    fn decode(coding: Coding, data: &[u8]) -> io::Result<Vec<u8>> {
        let mut decoded = Vec::new();
        Decoder::new(coding, data).read_to_end(&mut decoded)?;
        Ok(decoded)
    }

    #[test]
    fn parses_coding_names() {
        assert_eq!(Coding::from_name("gzip"), Some(Coding::Gzip));
        assert_eq!(Coding::from_name("X-GZIP"), Some(Coding::Gzip));
        assert_eq!(Coding::from_name("Deflate"), Some(Coding::Deflate));
        assert_eq!(Coding::from_name("br"), None);
        assert_eq!(Coding::from_name("identity"), None);
    }

    #[test]
    fn decodes_gzip() {
        assert_eq!(decode(Coding::Gzip, &gzip(TEXT)).unwrap(), TEXT);
    }

    #[test]
    fn ignores_bytes_after_gzip_data() {
        let mut data = gzip(TEXT);
        data.extend_from_slice(b"garbage");
        assert_eq!(decode(Coding::Gzip, &data).unwrap(), TEXT);
    }

    #[test]
    fn decodes_both_forms_of_deflate() {
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(TEXT).unwrap();
        let zlib = zlib.finish().unwrap();
        assert!(has_zlib_header(&zlib));
        assert_eq!(decode(Coding::Deflate, &zlib).unwrap(), TEXT);

        let mut raw = DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(TEXT).unwrap();
        let raw = raw.finish().unwrap();
        assert!(!has_zlib_header(&raw));
        assert_eq!(decode(Coding::Deflate, &raw).unwrap(), TEXT);
    }

    #[test]
    fn empty_body_stays_empty() {
        assert_eq!(decode(Coding::Gzip, b"").unwrap(), b"");
    }

    #[test]
    fn rejects_corrupt_data() {
        assert!(decode(Coding::Gzip, b"not gzip").is_err());
        // 途中で切れたデータ
        let data = gzip(TEXT);
        assert!(decode(Coding::Gzip, &data[..data.len() - 4]).is_err());
    }
}
