//! 端末への表示 (第1章の表示。`--text` を付けたときに使う) と、エラーの表示。
//!
//! 端末には、制御文字 (ESC など) で画面を消したりタイトルを書き換えたりする機能がある。
//! ページやサーバーから届いた文字で端末を操作されないよう、ここで制御文字を置き換えてから出す。

use std::borrow::Cow;
use std::error::Error;
use std::io::{self, BufWriter, Write};

use crate::cache::CacheInfo;
use crate::datetime;
use crate::lex::{Token, lex};

/// ページを標準出力に表示する。
pub fn print_page(body: &str, view_source: bool) -> io::Result<()> {
    let mut out = BufWriter::new(io::stdout().lock());
    render(body, view_source, &mut out)?;
    out.flush()
}

/// ページを `out` に書き出す。
///
/// `view-source:` が付いていれば、受け取った HTML をタグも文字参照もそのまま書き出す
/// (練習問題 1-5。端末を操作する制御文字だけは置き換える)。
fn render(body: &str, view_source: bool, out: &mut impl Write) -> io::Result<()> {
    if view_source {
        return write_to_terminal(body, out);
    }
    // タグを除いたテキストだけを、続けて書き出す
    for token in lex(body) {
        if let Token::Text(text) = token {
            write_to_terminal(&text, out)?;
        }
    }
    Ok(())
}

/// テキストを端末に書き出す。
///
/// ESC などの制御文字は U+FFFD に置き換える。改行・タブ・復帰だけはそのまま残す。
fn write_to_terminal(text: &str, out: &mut impl Write) -> io::Result<()> {
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c.is_control() && !matches!(c, '\n' | '\t' | '\r') {
            out.write_all(&text.as_bytes()[start..i])?;
            out.write_all("\u{FFFD}".as_bytes())?;
            start = i + c.len_utf8();
        }
    }
    out.write_all(&text.as_bytes()[start..])
}

/// キャッシュから表示したことを知らせる文。
/// 例: `キャッシュから表示しました (2026-11-29 03:30:00 UTC、4 分 30 秒前に保存)`
pub fn cache_note(info: &CacheInfo) -> String {
    format!(
        "キャッシュから表示しました ({}、{}前に保存)",
        datetime::format_utc(info.stored_at),
        datetime::format_duration(info.age)
    )
}

/// エラーを原因までさかのぼって標準エラー出力に書き出す。
pub fn report(err: &dyn Error) {
    eprintln!("エラー: {}", for_terminal(&err.to_string()));
    let mut source = err.source();
    while let Some(cause) = source {
        eprintln!("  原因: {}", for_terminal(&cause.to_string()));
        source = cause.source();
    }
}

/// 標準エラー出力に 1 行で出す文から、制御文字 (改行やタブも含む) を U+FFFD に置き換える。
///
/// エラーの文には、サーバーが送ってきた値 (`Location` ヘッダやステータス行など) が
/// そのまま入ることがあるため。
pub fn for_terminal(text: &str) -> Cow<'_, str> {
    if text.chars().any(char::is_control) {
        Cow::Owned(
            text.chars()
                .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn rendered(body: &str, view_source: bool) -> String {
        let mut out = Vec::new();
        render(body, view_source, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn shows_text_without_tags() {
        assert_eq!(rendered("<p>A &amp; B</p>", false), "A & B");
    }

    #[test]
    fn view_source_shows_html_as_is() {
        let html = "<p>A &amp; B</p>\r\n\t";
        assert_eq!(rendered(html, true), html);
    }

    #[test]
    fn replaces_terminal_control_characters() {
        // 生の ESC も、文字参照から現れた ESC (`&#27;`) や C1 制御文字 (U+009B) も置き換える
        assert_eq!(
            rendered("a\x1b[2Jb&#27;]0;title&#7;c\u{9b}d", false),
            "a\u{FFFD}[2Jb\u{FFFD}]0;title\u{FFFD}c\u{FFFD}d"
        );
        assert_eq!(rendered("<p>\x1b[2J</p>", true), "<p>\u{FFFD}[2J</p>");
    }

    #[test]
    fn error_text_cannot_control_terminal() {
        assert_eq!(
            for_terminal("Location: \x1b]0;title\x07\r\n"),
            "Location: \u{FFFD}]0;title\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert!(matches!(for_terminal("ふつうの文"), Cow::Borrowed(_)));
    }

    #[test]
    fn notes_when_page_comes_from_cache() {
        let info = CacheInfo {
            stored_at: UNIX_EPOCH + Duration::from_secs(1_798_515_000),
            age: Duration::from_secs(270),
        };
        assert_eq!(
            cache_note(&info),
            "キャッシュから表示しました (2026-12-29 03:30:00 UTC、4 分 30 秒前に保存)"
        );
    }
}
