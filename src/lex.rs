//! HTML からタグを取り除き、文字参照を元の文字に戻したテキストを取り出す (本の `lex`)。
//!
//! 第1章の `show` は端末に書き出していたが、第2章でウィンドウに描くために、
//! 書き出さずにテキストとして返す `lex` に作り替える (本と同じ流れ)。

use crate::entity;

/// HTML の本文から、表示するテキストを取り出す。
///
/// 本と同じく `<` から `>` までをタグとみなす。タグとタグの間のテキストをまとめて扱い、
/// 文字参照 (`&lt;` など) は元の文字に戻す (練習問題 1-4)。
///
/// `<` と `>` は ASCII なので、UTF-8 の多バイト文字の途中に現れることはない。
/// そのため文字単位ではなくバイト単位で走査しても、文字を途中で切ることはない。
///
/// 戻り値は、タグを除き文字参照を戻した新しい文字列なので、借用ではなく `String` で返す。
pub fn lex(body: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    // まだ取り出していないテキストの開始位置
    let mut text_start = 0;
    for (i, b) in body.bytes().enumerate() {
        match b {
            b'<' => {
                if !in_tag {
                    push_text(&body[text_start..i], &mut text);
                }
                in_tag = true;
            }
            b'>' => {
                // タグの外にある `>` も本と同じく表示しない
                if !in_tag {
                    push_text(&body[text_start..i], &mut text);
                }
                in_tag = false;
                text_start = i + 1;
            }
            _ => {}
        }
    }
    if !in_tag {
        push_text(&body[text_start..], &mut text);
    }
    text
}

/// タグの外のテキストを、文字参照を元の文字に戻しながら `text` に書き足す。
fn push_text(source: &str, text: &mut String) {
    let mut rest = source;
    while let Some(amp) = rest.find('&') {
        text.push_str(&rest[..amp]);
        rest = &rest[amp..];
        match entity::decode(rest) {
            Some((c, len)) => {
                text.push(c);
                rest = &rest[len..];
            }
            // 文字参照でない `&` はそのまま残す
            None => {
                text.push('&');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_tags() {
        assert_eq!(lex("<p>Hello, <b>world</b>!</p>"), "Hello, world!");
    }

    #[test]
    fn keeps_non_ascii_text() {
        assert_eq!(lex("<h1>こんにちは</h1>世界"), "こんにちは世界");
    }

    #[test]
    fn drops_stray_closing_bracket_like_the_book() {
        assert_eq!(lex("a>b"), "ab");
    }

    #[test]
    fn hides_text_after_unclosed_tag() {
        assert_eq!(lex("text<unclosed"), "text");
        assert_eq!(lex("<<a>b"), "b");
    }

    #[test]
    fn decodes_entities_in_text() {
        // 練習問題 1-4 の例
        assert_eq!(lex("&lt;div&gt;"), "<div>");
        assert_eq!(
            lex("<p>A &amp; B &#169; 日本&nbsp;語</p>"),
            "A & B © 日本\u{A0}語"
        );
        // 戻した結果をもう一度戻すことはない
        assert_eq!(lex("&amp;lt;"), "&lt;");
    }

    #[test]
    fn keeps_text_that_is_not_an_entity() {
        assert_eq!(lex("Q&A &unknown; &lt &"), "Q&A &unknown; &lt &");
    }

    #[test]
    fn entities_inside_tags_are_hidden_with_the_tag() {
        assert_eq!(lex("<a title=\"&lt;\">link</a>"), "link");
    }

    #[test]
    fn keeps_control_characters_for_the_caller() {
        // 端末やウィンドウに出すときの扱いは、表示する側が決める
        assert_eq!(lex("a\nb&#27;c"), "a\nb\u{1b}c");
    }
}
