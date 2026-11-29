//! 圧縮された本文の展開 (練習問題 1-9)。
//!
//! deflate の展開の実装 (miniz_oxide) に依存するのはこのファイルだけ。gzip のヘッダと末尾
//! (RFC 1952) は、ここで読む。呼び出し側には「圧縮の形式」と「展開したバイト列」としてだけ見せる。
//!
//! 圧縮されたデータはもうメモリにあるので、少しずつ読みながら展開するのではなく、一度に展開する。
//! - 展開先の領域そのものを、deflate が前のデータを参照するための辞書として使える。
//!   少しずつ展開する方法では、別に 32 KiB の辞書が要る
//! - gzip の末尾にある元の大きさを目安に、展開先の領域を最初に一度で確保できる。
//!   足りなくなるたびに倍に伸ばすと、古い領域と新しい領域が重なる分だけメモリを使う

use std::error::Error;
use std::fmt;

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_PARSE_ZLIB_HEADER, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

/// deflate で理論上いちばん縮んだときの比 (約 1032 倍)。
/// 申告された元の大きさを、展開先の領域の目安に使うときの上限にする。
const MAX_DEFLATE_RATIO: usize = 1032;

/// 展開先の領域の最初の大きさの下限。小さすぎる領域から倍に伸ばす回数を減らす。
const MIN_OUTPUT_LEN: usize = 64;

/// gzip の末尾 (CRC32 と元の大きさ) の長さ。
const GZIP_FOOTER_LEN: usize = 8;

/// gzip のヘッダの FLG (RFC 1952 2.3.1 節) のビット。
const FHCRC: u8 = 0x02;
const FEXTRA: u8 = 0x04;
const FNAME: u8 = 0x08;
const FCOMMENT: u8 = 0x10;
/// 予約されたビット。立っていたらエラーにしなければならない。
const FRESERVED: u8 = 0xE0;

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

/// `data` を展開する。展開した結果が `limit` バイトを超えたら、その時点で打ち切ってエラーにする。
///
/// 大きさを数えながら展開するので、小さなデータが巨大に膨らむ「圧縮爆弾」を受け取っても、
/// 展開先の領域は `limit` より 1 バイト多い大きさまでにとどまる。ただし、目安が小さくて
/// 領域を伸ばすときや、展開した後に余りを手放すときは、古い領域と新しい領域が一時的に重なる。
pub fn decode(coding: Coding, data: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    // 本文のない圧縮レスポンス (Content-Length: 0 など) は、展開せずに空として扱う
    if data.is_empty() {
        return Ok(Vec::new());
    }
    match coding {
        Coding::Gzip => decode_gzip(data, limit),
        Coding::Deflate => decode_deflate(data, limit),
    }
}

/// gzip のデータを展開し、末尾の CRC32 と元の大きさが合っているか確かめる。
///
/// 末尾より後ろに余分なバイトが続いていても読み捨てる。複数の gzip をつないだデータは、
/// 最初の 1 つだけを展開する。
fn decode_gzip(data: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let deflated = skip_gzip_header(data).ok_or(Corruption::InvalidGzipHeader)?;
    let (decoded, used) = inflate(deflated, 0, limit, gzip_size_hint(data, deflated))?;
    let Some(&[c0, c1, c2, c3, s0, s1, s2, s3]) = deflated.get(used..used + GZIP_FOOTER_LEN) else {
        return Err(Corruption::MissingGzipFooter.into());
    };
    if u32::from_le_bytes([c0, c1, c2, c3]) != crc32(&decoded) {
        return Err(Corruption::CrcMismatch.into());
    }
    // 元の大きさ (ISIZE) は、2^32 で割った余りが書かれる
    if u32::from_le_bytes([s0, s1, s2, s3]) != decoded.len() as u32 {
        return Err(Corruption::SizeMismatch.into());
    }
    Ok(decoded)
}

/// gzip のヘッダ (RFC 1952 2.3 節) を読み飛ばし、続く deflate のデータを返す。
/// ヘッダが不正なら `None`。ヘッダの CRC (FHCRC) があれば確かめる。
fn skip_gzip_header(data: &[u8]) -> Option<&[u8]> {
    // 固定の 10 バイト: ID1 と ID2 (0x1f 0x8b)、CM (8 が deflate)、FLG、MTIME (4 バイト)、XFL、OS
    let [0x1f, 0x8b, 8, flags, _, _, _, _, _, _, rest @ ..] = data else {
        return None;
    };
    if flags & FRESERVED != 0 {
        return None;
    }
    let mut rest = rest;
    if flags & FEXTRA != 0 {
        let [low, high, extra @ ..] = rest else {
            return None;
        };
        rest = extra.get(usize::from(u16::from_le_bytes([*low, *high]))..)?;
    }
    // ファイル名とコメントは、0 で終わる文字列
    for field in [FNAME, FCOMMENT] {
        if flags & field != 0 {
            let end = rest.iter().position(|&b| b == 0)?;
            rest = &rest[end + 1..];
        }
    }
    if flags & FHCRC != 0 {
        // ここまでのヘッダの CRC32 の下位 16 ビット
        let header = &data[..data.len() - rest.len()];
        let [low, high, deflated @ ..] = rest else {
            return None;
        };
        if [*low, *high] != crc32(header).to_le_bytes()[..2] {
            return None;
        }
        rest = deflated;
    }
    Some(rest)
}

/// gzip の末尾にある元の大きさ (ISIZE) から、展開先の領域の大きさを見積もる。
///
/// ISIZE は送ってきた側の申告なので信用しきれない。deflate で理論上いちばん縮んだ場合の
/// 大きさまでにとどめる。そこまでなら、本物の圧縮爆弾でも同じだけ確保させられるので、
/// 申告を偽られても使うメモリは増えない。
fn gzip_size_hint(data: &[u8], deflated: &[u8]) -> usize {
    // ISIZE はデータの最後の 4 バイト。後ろに余分なバイトが続いていると読み違えるが、
    // 目安なので構わない (足りなければ伸ばし、余れば手放す)
    let size = match data {
        [.., a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]) as usize,
        _ => 0,
    };
    if size == 0 {
        // 申告がなければ、圧縮データの 2 倍から始める
        return deflated.len().saturating_mul(2);
    }
    size.min(deflated.len().saturating_mul(MAX_DEFLATE_RATIO))
}

/// deflate のデータ (zlib 形式なら zlib 形式として) を展開する。
///
/// 仕様では zlib 形式だが、zlib のヘッダを付けずに生の deflate で送るサーバーもある。
/// zlib 形式として読んで壊れていたら、生の deflate として読み直す。
fn decode_deflate(data: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let hint = data.len().saturating_mul(2);
    match inflate(data, TINFL_FLAG_PARSE_ZLIB_HEADER, limit, hint) {
        Err(DecodeError::Corrupt(_)) => Ok(inflate(data, 0, limit, hint)?.0),
        result => Ok(result?.0),
    }
}

/// deflate のデータを、最初は `hint` バイトの領域に展開する。
/// 戻り値は、展開したデータと、読んだ入力のバイト数 (gzip の末尾の位置を知るため)。
///
/// `flags` に `TINFL_FLAG_PARSE_ZLIB_HEADER` を渡すと zlib 形式として読み、
/// 末尾の Adler-32 も確かめる。
fn inflate(
    input: &[u8],
    flags: u32,
    limit: usize,
    hint: usize,
) -> Result<(Vec<u8>, usize), DecodeError> {
    // 展開先の領域を、前のデータを参照するための辞書としても使う
    let flags = flags | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    // 上限ちょうどで終わるデータと上限を超えるデータを見分けるため、領域は上限より
    // 1 バイト多い大きさまで伸ばす
    let max_len = limit.saturating_add(1);
    let mut output = vec![0; hint.max(MIN_OUTPUT_LEN).min(max_len)];
    // 展開器の状態 (約 11 KiB) は、スタックに置くには大きいので Box に入れる
    let mut decompressor = Box::<DecompressorOxide>::default();
    let mut read = 0;
    let mut written = 0;
    loop {
        let (status, consumed, produced) = decompress(
            &mut decompressor,
            &input[read..],
            &mut output,
            written,
            flags,
        );
        read += consumed;
        written += produced;
        if written > limit {
            return Err(DecodeError::TooLarge);
        }
        match status {
            TINFLStatus::Done => {
                output.truncate(written);
                // 目安が大きすぎたときや、倍に伸ばしたときに余った領域を手放す
                output.shrink_to_fit();
                return Ok((output, read));
            }
            // 領域が足りない。倍に伸ばすが、上限より 1 バイト多い大きさまでにとどめる
            TINFLStatus::HasMoreOutput => {
                let new_len = output.len().saturating_mul(2).min(max_len);
                // ふつうは領域が埋まったときだけ返るので、その大きさならもう上でエラーになっている。
                // 伸ばせないまま同じ呼び出しを繰り返さないよう、念のため打ち切る
                if new_len == output.len() {
                    return Err(DecodeError::TooLarge);
                }
                output.resize(new_len, 0);
            }
            // 壊れている、途中で切れている、zlib の Adler-32 が合わない、など
            _ => return Err(Corruption::InvalidDeflate.into()),
        }
    }
}

/// CRC-32 (gzip が使う多項式 0xEDB88320) を求める。表を 1 バイトずつ引く、いちばん簡単な方法。
fn crc32(data: &[u8]) -> u32 {
    let crc = data.iter().fold(!0, |crc: u32, &b| {
        CRC_TABLE[usize::from(crc.to_le_bytes()[0] ^ b)] ^ (crc >> 8)
    });
    !crc
}

/// CRC-32 の表 (RFC 1952 8 節のサンプルコードと同じもの)。コンパイル時に計算する。
const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 0 {
                c >> 1
            } else {
                0xEDB8_8320 ^ (c >> 1)
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

/// テスト用に gzip で圧縮する。
#[cfg(test)]
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gzipped = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    gzipped.extend(miniz_oxide::deflate::compress_to_vec(data, 6));
    gzipped.extend(crc32(data).to_le_bytes());
    gzipped.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
    gzipped
}

/// 展開に失敗した理由。
#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// 展開すると上限より大きくなる。
    TooLarge,
    /// データが壊れている。
    Corrupt(Corruption),
}

impl From<Corruption> for DecodeError {
    fn from(corruption: Corruption) -> Self {
        Self::Corrupt(corruption)
    }
}

/// 圧縮されたデータのどこが壊れていたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corruption {
    InvalidGzipHeader,
    /// deflate のデータが壊れている、途中で切れている、または zlib の Adler-32 が合わない。
    InvalidDeflate,
    MissingGzipFooter,
    CrcMismatch,
    SizeMismatch,
}

impl fmt::Display for Corruption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGzipHeader => write!(f, "gzip のヘッダが不正です"),
            Self::InvalidDeflate => write!(f, "deflate のデータが壊れているか、途中で切れています"),
            Self::MissingGzipFooter => {
                write!(f, "gzip の末尾 (CRC32 と元の大きさ) がありません")
            }
            Self::CrcMismatch => write!(f, "gzip の CRC32 が、展開したデータと合いません"),
            Self::SizeMismatch => {
                write!(f, "gzip の元の大きさが、展開したデータと合いません")
            }
        }
    }
}

impl Error for Corruption {}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::{compress_to_vec, compress_to_vec_zlib};

    const TEXT: &[u8] = "<p>こんにちは、gzip</p>".as_bytes();

    fn decode_gzip_text(data: &[u8]) -> Result<Vec<u8>, DecodeError> {
        decode(Coding::Gzip, data, 1024)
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
    fn computes_crc32() {
        // CRC-32 の検査用の値
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn decodes_gzip() {
        assert_eq!(decode_gzip_text(&gzip(TEXT)).unwrap(), TEXT);
    }

    #[test]
    fn skips_optional_header_fields() {
        // FEXTRA・FNAME・FCOMMENT・FHCRC をすべて付けたヘッダ
        let mut data = vec![
            0x1f,
            0x8b,
            8,
            FEXTRA | FNAME | FCOMMENT | FHCRC,
            0,
            0,
            0,
            0,
            0,
            3,
        ];
        data.extend([2, 0, b'x', b'y']);
        data.extend(b"page.html\0");
        data.extend(b"comment\0");
        let header_crc = crc32(&data).to_le_bytes();
        data.extend(&header_crc[..2]);
        let mut with_body = data.clone();
        with_body.extend(&gzip(TEXT)[10..]);
        assert_eq!(decode_gzip_text(&with_body).unwrap(), TEXT);

        // ヘッダの CRC が合わない
        let crc_at = data.len() - 2;
        with_body[crc_at] ^= 0xFF;
        assert_eq!(
            decode_gzip_text(&with_body),
            Err(Corruption::InvalidGzipHeader.into())
        );
    }

    #[test]
    fn rejects_invalid_headers() {
        let gzipped = gzip(TEXT);
        // 予約されたビットが立っている
        let mut reserved = gzipped.clone();
        reserved[3] = 0x20;
        // 圧縮方式が deflate (8) ではない
        let mut method = gzipped.clone();
        method[2] = 7;
        for data in [&b"not gzip"[..], &reserved, &method, &gzipped[..5]] {
            assert_eq!(
                decode_gzip_text(data),
                Err(Corruption::InvalidGzipHeader.into())
            );
        }
    }

    #[test]
    fn verifies_crc32_and_size() {
        let gzipped = gzip(TEXT);
        let footer = gzipped.len() - GZIP_FOOTER_LEN;

        let mut crc = gzipped.clone();
        crc[footer] ^= 0x01;
        assert_eq!(decode_gzip_text(&crc), Err(Corruption::CrcMismatch.into()));

        let mut size = gzipped.clone();
        size[footer + 4] ^= 0x01;
        assert_eq!(
            decode_gzip_text(&size),
            Err(Corruption::SizeMismatch.into())
        );

        assert_eq!(
            decode_gzip_text(&gzipped[..footer + 4]),
            Err(Corruption::MissingGzipFooter.into())
        );
    }

    #[test]
    fn rejects_broken_deflate_data() {
        let gzipped = gzip(TEXT);
        // deflate のデータの途中で切れている
        assert_eq!(
            decode_gzip_text(&gzipped[..12]),
            Err(Corruption::InvalidDeflate.into())
        );
        // 中身を書き換えると、展開できないか CRC32 が合わない
        let mut broken = gzipped;
        broken[12] ^= 0xFF;
        assert!(matches!(
            decode_gzip_text(&broken),
            Err(DecodeError::Corrupt(_))
        ));
    }

    #[test]
    fn ignores_bytes_after_gzip_data() {
        let mut data = gzip(TEXT);
        data.extend_from_slice(b"garbage");
        assert_eq!(decode_gzip_text(&data).unwrap(), TEXT);
    }

    #[test]
    fn decodes_both_forms_of_deflate() {
        let zlib = compress_to_vec_zlib(TEXT, 6);
        assert_eq!(decode(Coding::Deflate, &zlib, 1024).unwrap(), TEXT);
        let raw = compress_to_vec(TEXT, 6);
        assert_eq!(decode(Coding::Deflate, &raw, 1024).unwrap(), TEXT);

        // zlib の Adler-32 が合わなければ、生の deflate としても読めないのでエラー
        let mut broken = zlib;
        let last = broken.len() - 1;
        broken[last] ^= 0x01;
        assert_eq!(
            decode(Coding::Deflate, &broken, 1024),
            Err(Corruption::InvalidDeflate.into())
        );
    }

    #[test]
    fn empty_body_stays_empty() {
        assert_eq!(decode_gzip_text(b"").unwrap(), b"");
    }

    #[test]
    fn stops_at_limit() {
        let zeros = vec![0; 100_000];
        let gzipped = gzip(&zeros);
        assert_eq!(
            decode(Coding::Gzip, &gzipped, zeros.len() - 1),
            Err(DecodeError::TooLarge)
        );
        // ちょうど上限の大きさなら受け付け、余った領域も残さない
        let decoded = decode(Coding::Gzip, &gzipped, zeros.len()).unwrap();
        assert_eq!(decoded, zeros);
        assert_eq!(decoded.capacity(), zeros.len());
        // 申告された大きさ (ISIZE) を偽っていても、上限で止まる
        let mut lying = gzip(&zeros);
        let isize_at = lying.len() - 4;
        lying[isize_at..].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            decode(Coding::Gzip, &lying, zeros.len() - 1),
            Err(DecodeError::TooLarge)
        );
    }

    #[test]
    fn grows_output_when_hint_is_too_small() {
        // 目安のない deflate (最初は圧縮データの 2 倍) を、何度も伸ばして展開する
        let text = "繰り返すテキスト。".repeat(10_000).into_bytes();
        let raw = compress_to_vec(&text, 6);
        assert!(raw.len() * 2 < text.len());
        let decoded = decode(Coding::Deflate, &raw, text.len()).unwrap();
        assert_eq!(decoded, text);
        assert_eq!(decoded.capacity(), text.len());

        // ISIZE を小さく偽った gzip も、伸ばしながら展開してから、大きさが合わないと分かる
        let mut lying = gzip(&text);
        let isize_at = lying.len() - 4;
        lying[isize_at..].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            decode(Coding::Gzip, &lying, text.len()),
            Err(Corruption::SizeMismatch.into())
        );
    }

    #[test]
    fn size_hint_is_bounded_by_deflate_ratio() {
        let gzipped = gzip(TEXT);
        let deflated = skip_gzip_header(&gzipped).unwrap();
        // 正直な申告なら、そのまま使う
        assert_eq!(gzip_size_hint(&gzipped, deflated), TEXT.len());
        // 大きすぎる申告は、圧縮データの 1032 倍までにとどめる
        let mut lying = gzipped.clone();
        let isize_at = lying.len() - 4;
        lying[isize_at..].copy_from_slice(&u32::MAX.to_le_bytes());
        let deflated = skip_gzip_header(&lying).unwrap();
        assert_eq!(
            gzip_size_hint(&lying, deflated),
            deflated.len() * MAX_DEFLATE_RATIO
        );
        // 最後の 4 バイトを大きく読み違えても (末尾の後ろに余分なバイトがある)、
        // 展開した後に余った領域は手放す
        let mut trailing = gzipped.clone();
        trailing.extend(u32::MAX.to_le_bytes());
        let decoded = decode_gzip_text(&trailing).unwrap();
        assert_eq!(decoded, TEXT);
        assert_eq!(decoded.capacity(), TEXT.len());
    }
}
