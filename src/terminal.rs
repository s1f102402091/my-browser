//! 端末への表示 (第1章の表示。`--text` を付けたときに使う)、HTML の木の表示 (第4章。`--tree` を
//! 付けたときに使う) と、エラーの表示。
//!
//! 端末には、制御文字 (ESC など) で画面を消したりタイトルを書き換えたりする機能がある。
//! ページやサーバーから届いた文字で端末を操作されないよう、ここで制御文字を置き換えてから出す。

use std::borrow::Cow;
use std::error::Error;
use std::io::{self, BufWriter, Write};

use crate::cache::CacheInfo;
use crate::datetime;
use crate::html::{self, Element, Tree, Visit};
use crate::lex::{Token, lex};

/// 端末に何を表示するか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// タグを除いたテキスト (第1章。`--text`)。
    Text,
    /// HTML の木 (第4章の `print_tree`。`--tree`)。
    Tree,
}

/// ページを標準出力に表示する。
pub fn print_page(body: &str, view_source: bool, output: Output) -> io::Result<()> {
    let mut out = BufWriter::new(io::stdout().lock());
    render(body, view_source, output, &mut out)?;
    out.flush()
}

/// ページを `out` に書き出す。
///
/// `view-source:` が付いていれば、受け取った HTML をタグも文字参照もそのまま書き出す
/// (練習問題 1-5。端末を操作する制御文字だけは置き換える)。木を表示するときは、ウィンドウで
/// 並べるときと同じく、1 行ごとのテキストと `<br>` を並べた木を書き出す。
fn render(body: &str, view_source: bool, output: Output, out: &mut impl Write) -> io::Result<()> {
    match output {
        Output::Text if view_source => write_to_terminal(body, out),
        Output::Text => {
            // タグを除いたテキストだけを、続けて書き出す
            for token in lex(body) {
                if let Token::Text(text) = token {
                    write_to_terminal(&text, out)?;
                }
            }
            Ok(())
        }
        Output::Tree if view_source => print_tree(&html::source(body), out),
        Output::Tree => print_tree(&html::parse(body), out),
    }
}

/// HTML の木を、1 行に 1 つの節ずつ、深さに応じて字下げして書き出す (本の `print_tree`)。
///
/// 本と同じく、要素は `<名前>`、テキストは引用符で囲んで (Rust の `{:?}` の形で) 書く。本と
/// 違い、要素の属性も `名前="値"` の形で書く (本は Python の対話環境で属性を見られるが、ここでは
/// 木を見る方法がこの表示だけなので。値もテキストと同じく `{:?}` の形)。木は `walk` で再帰せずに
/// たどる。
fn print_tree(tree: &Tree<'_>, out: &mut impl Write) -> io::Result<()> {
    let mut depth = 0_usize;
    for visit in tree.root().walk() {
        match visit {
            Visit::Open(element) => {
                write_indent(depth, out)?;
                // 名前や属性に入った制御文字 (ESC など) で端末を操作されないよう、置き換える
                writeln!(out, "{}", for_terminal(&element_line(element)))?;
                depth += 1;
            }
            // `{:?}` は、改行や制御文字を `\n` や `\u{1b}` の形に書き換える
            Visit::Text(text) => {
                write_indent(depth, out)?;
                writeln!(out, "{text:?}")?;
            }
            Visit::Close(_) => depth -= 1,
        }
    }
    Ok(())
}

/// 字下げする深さの上限。これより深い節は、この深さまで字下げして、続けて深さの数を書く
/// (閉じていない `<p>` が何万も入れ子になったページで、字下げの空白だけで何 GB も書かないように)。
const MAX_INDENT: usize = 100;

/// 深さ `depth` の字下げ (1 段ごとに空白 2 つ。本と同じ)。
fn write_indent(depth: usize, out: &mut impl Write) -> io::Result<()> {
    for _ in 0..depth.min(MAX_INDENT) {
        out.write_all(b"  ")?;
    }
    if depth > MAX_INDENT {
        write!(out, "({depth}) ")?;
    }
    Ok(())
}

/// 要素を `<名前 属性="値">` の形にする。本と同じく、名前と属性の名前は小文字にする。
///
/// 名前を小文字にし、制御文字を置き換えてから書くので、借用ではなく 1 行の文字列を作る
/// (端末に書く間だけ使う)。
fn element_line(element: Element<'_>) -> String {
    let mut line = format!("<{}", element.tag().to_ascii_lowercase());
    for (key, value) in element.attributes() {
        // 値は `{:?}` の形で書き、値の中の引用符 (`""` など) や制御文字を区別できるようにする
        line.push(' ');
        line.push_str(&key.to_ascii_lowercase());
        line.push('=');
        line.push_str(&format!("{value:?}"));
    }
    line.push('>');
    line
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
        rendered_as(body, view_source, Output::Text)
    }

    fn rendered_as(body: &str, view_source: bool, output: Output) -> String {
        let mut out = Vec::new();
        render(body, view_source, output, &mut out).unwrap();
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
    fn prints_tree_with_indentation() {
        let html =
            "<!doctype html><title>T</title><P class=\"a\" ID='b'>Hello, <b>world</b>!<br/></p>";
        assert_eq!(
            rendered_as(html, false, Output::Tree),
            concat!(
                "<html>\n",
                "  <head>\n",
                "    <title>\n",
                "      \"T\"\n",
                "  <body>\n",
                "    <p class=\"a\" id=\"b\">\n",
                "      \"Hello, \"\n",
                "      <b>\n",
                "        \"world\"\n",
                "      \"!\"\n",
                "      <br>\n",
            )
        );
    }

    #[test]
    fn prints_view_source_tree() {
        assert_eq!(
            rendered_as("<p>a</p>\nb", true, Output::Tree),
            "<html>\n  <body>\n    \"<p>a</p>\"\n    <br>\n    \"b\"\n"
        );
    }

    #[test]
    fn tree_cannot_control_terminal() {
        // テキストと属性の値の制御文字は `{:?}` の形に、属性の名前の制御文字は U+FFFD に置き換える
        assert_eq!(
            rendered_as("<b x=\x1b[2J \x1by=1>a\x1bb&#27;</b>", false, Output::Tree),
            "<html>\n  <body>\n    <b x=\"\\u{1b}[2J\" \u{FFFD}y=\"1\">\n      \"a\\u{1b}b\\u{1b}\"\n"
        );
    }

    #[test]
    fn quotes_attribute_values_unambiguously() {
        // 空の値や、引用符・空白・`>` を含む値も、区別できる形で書く
        assert_eq!(
            rendered_as("<p async=\"\" title='a \"b\" > c'>", false, Output::Tree),
            "<html>\n  <body>\n    <p async=\"\" title=\"a \\\"b\\\" > c\">\n"
        );
    }

    #[test]
    fn limits_indentation_of_deep_trees() {
        // <html> と <body> の下に <b> が MAX_INDENT 段。いちばん内側の <b> は深さ MAX_INDENT + 1
        let html = format!("{}x", "<b>".repeat(MAX_INDENT));
        let tree = rendered_as(&html, false, Output::Tree);
        let lines: Vec<_> = tree.lines().collect();
        let indent = "  ".repeat(MAX_INDENT);
        assert_eq!(lines[MAX_INDENT], format!("{indent}<b>"));
        assert_eq!(
            lines[MAX_INDENT + 1],
            format!("{indent}({}) <b>", MAX_INDENT + 1)
        );
        assert_eq!(
            lines[MAX_INDENT + 2],
            format!("{indent}({}) \"x\"", MAX_INDENT + 2)
        );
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
