//! HTML を、テキストとタグのトークンに分ける (本の `lex`)。
//!
//! 第2章ではタグを取り除いたテキストを返していたが、第3章で、テキスト (`Text`) とタグ (`Tag`)
//! のトークンを順に返すように作り替える (本と同じ流れ)。並べる側 (`layout`) がタグを見て、
//! 太字や斜体などに切り替える。

use std::borrow::Cow;

use crate::entity;

/// トークン (本の `Text` と `Tag` のクラス)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token<'a> {
    /// タグの外のテキスト。文字参照 (`&lt;` など) は元の文字に戻してある (練習問題 1-4)。
    /// 文字参照がなければ、HTML の本文を借用する。
    Text(Cow<'a, str>),
    /// `<` と `>` の間 (タグの名前と属性)。
    Tag(&'a str),
}

/// HTML の本文を、トークンに分けて 1 つずつ返す (本の `lex`)。
///
/// 本はトークンの一覧 (リスト) を返すが、ここでは一覧を作らずに 1 つずつ返す。大きなページ
/// (ja.wikipedia の「日本」ではトークンが約 7 万個) で、並べ終わるまで一覧の分のメモリを
/// 使わないため。
///
/// 本と同じく、`<` から `>` までをタグとする。閉じていないタグ (`<` のあとに `>` がない) は捨てる。
/// タグの中にもう一度 `<` があれば、そこからをタグとする (本は `<` のたびにタグを始め直す)。
/// 空のテキストは返さないが、空のタグ (`<>`) は返す (本と同じ)。
/// タグの外にある `>` は、第2章と同じく表示せずに捨てる (本の第3章のコードでは、その前の
/// テキストがタグとして扱われて消える)。
pub fn lex(body: &str) -> Lexer<'_> {
    Lexer { rest: body }
}

/// `lex` が返すトークンの列。
#[derive(Debug, Clone)]
pub struct Lexer<'a> {
    /// まだトークンに分けていない部分。
    rest: &'a str,
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        // `<` と `>` は ASCII なので、UTF-8 の多バイト文字の途中に現れることはない。
        // そのため、見つけた位置で切っても文字を途中で切ることはない
        loop {
            if let Some(after) = self.rest.strip_prefix('<') {
                let Some(end) = after.find('>') else {
                    self.rest = "";
                    return None;
                };
                let tag = &after[..end];
                self.rest = &after[end + 1..];
                let tag = tag.rfind('<').map_or(tag, |i| &tag[i + 1..]);
                return Some(Token::Tag(tag));
            }
            if self.rest.is_empty() {
                return None;
            }
            let end = self.rest.find(['<', '>']).unwrap_or(self.rest.len());
            let text = &self.rest[..end];
            // タグの外の `>` は捨てる
            self.rest = self.rest[end..]
                .strip_prefix('>')
                .unwrap_or(&self.rest[end..]);
            if !text.is_empty() {
                return Some(Token::Text(decode(text)));
            }
        }
    }
}

/// `view-source:` で、HTML をそのままテキストとして並べるためのトークン (練習問題 1-5)。
///
/// タグも文字参照もそのまま表示する。HTML の 1 行が 1 つのテキストで、行の間に改行 (`<br>`) を
/// 挟む (改行も空白として扱うので、挟まないとソースが 1 つの段落になる)。
pub fn source(body: &str) -> impl Iterator<Item = Token<'_>> + Clone {
    body.split('\n').enumerate().flat_map(|(i, line)| {
        let line_break = (i > 0).then_some(Token::Tag("br"));
        let text = (!line.is_empty()).then_some(Token::Text(Cow::Borrowed(line)));
        line_break.into_iter().chain(text)
    })
}

/// テキストの文字参照を、元の文字に戻す。文字参照がなければ借用のまま返す。
fn decode(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(&rest[..amp]);
        rest = &rest[amp..];
        match entity::decode(rest) {
            Some((c, len)) => {
                decoded.push(c);
                rest = &rest[len..];
            }
            // 文字参照でない `&` はそのまま残す
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    Cow::Owned(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Token<'_> {
        Token::Text(Cow::Borrowed(text))
    }

    fn tokens(body: &str) -> Vec<Token<'_>> {
        lex(body).collect()
    }

    #[test]
    fn splits_text_and_tags() {
        assert_eq!(
            tokens("<p>Hello, <b>world</b>!</p>"),
            [
                Token::Tag("p"),
                text("Hello, "),
                Token::Tag("b"),
                text("world"),
                Token::Tag("/b"),
                text("!"),
                Token::Tag("/p"),
            ]
        );
        assert_eq!(
            tokens("<h1 class=\"title\">こんにちは</h1>"),
            [
                Token::Tag("h1 class=\"title\""),
                text("こんにちは"),
                Token::Tag("/h1")
            ]
        );
    }

    #[test]
    fn keeps_empty_tags_but_not_empty_text() {
        assert_eq!(
            tokens("<>a<b><c>"),
            [Token::Tag(""), text("a"), Token::Tag("b"), Token::Tag("c")]
        );
        assert!(tokens("").is_empty());
    }

    #[test]
    fn drops_unclosed_tag_at_end() {
        assert_eq!(tokens("text<unclosed"), [text("text")]);
        assert_eq!(tokens("<b>a<"), [Token::Tag("b"), text("a")]);
    }

    #[test]
    fn restarts_tag_at_second_open_bracket() {
        // 本と同じく、`<` のたびにタグを始め直す
        assert_eq!(tokens("<<a>b"), [Token::Tag("a"), text("b")]);
        assert_eq!(tokens("<x <b>y"), [Token::Tag("b"), text("y")]);
    }

    #[test]
    fn drops_stray_closing_bracket() {
        assert_eq!(tokens("a>b"), [text("a"), text("b")]);
        assert_eq!(tokens(">"), []);
    }

    #[test]
    fn decodes_entities_in_text() {
        // 練習問題 1-4 の例
        assert_eq!(
            tokens("&lt;div&gt;"),
            [Token::Text(Cow::Owned("<div>".into()))]
        );
        assert_eq!(
            tokens("<p>A &amp; B &#169; 日本&nbsp;語</p>"),
            [
                Token::Tag("p"),
                Token::Text(Cow::Owned("A & B © 日本\u{A0}語".into())),
                Token::Tag("/p"),
            ]
        );
        // 戻した結果をもう一度戻すことはない
        assert_eq!(tokens("&amp;lt;"), [text("&lt;")]);
        // 文字参照でない `&` はそのまま
        assert_eq!(tokens("Q&A &unknown; &lt &"), [text("Q&A &unknown; &lt &")]);
    }

    #[test]
    fn borrows_text_without_entities() {
        let tokens = tokens("<p>日本語</p>");
        assert!(matches!(tokens[1], Token::Text(Cow::Borrowed("日本語"))));
    }

    #[test]
    fn entities_inside_tags_are_left_as_is() {
        assert_eq!(
            tokens("<a title=\"&lt;\">link</a>"),
            [
                Token::Tag("a title=\"&lt;\""),
                text("link"),
                Token::Tag("/a")
            ]
        );
    }

    #[test]
    fn keeps_control_characters_for_the_caller() {
        // 端末やウィンドウに出すときの扱いは、表示する側が決める
        assert_eq!(
            tokens("a\nb&#27;c"),
            [Token::Text(Cow::Owned("a\nb\u{1b}c".into()))]
        );
    }

    #[test]
    fn view_source_breaks_lines() {
        let tokens: Vec<_> = source("<p>a &amp; b</p>\n\nx\r\n").collect();
        assert_eq!(
            tokens,
            [
                text("<p>a &amp; b</p>"),
                Token::Tag("br"),
                Token::Tag("br"),
                text("x\r"),
                Token::Tag("br"),
            ]
        );
    }
}
