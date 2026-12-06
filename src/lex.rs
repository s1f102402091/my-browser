//! HTML を、テキストとタグのトークンに分ける (本の `lex`)。
//!
//! 第2章ではタグを取り除いたテキストを返していたが、第3章で、テキスト (`Text`) とタグ (`Tag`)
//! のトークンを順に返すように作り替える (本と同じ流れ)。第4章からは、このトークンから HTML の木を
//! 作る (`html::parse`。本の `HTMLParser.parse` の中の、1 文字ずつ読むループにあたる)。
//!
//! 第4章の練習問題 (4-1・4-3・4-4) で、HTML の決まり (WHATWG の字句解析) に近い読み方にする。
//! コメントを読み飛ばし、`<script>` と `<style>` の中はタグとして読まず、引用符で囲んだ属性の値の
//! 中の `>` ではタグを終えない。

use std::borrow::Cow;

use crate::entity;

/// 中身をタグとして読まず、閉じタグの手前までを 1 つのテキストとして読む要素 (練習問題 4-3)。
/// `<script>` の中の `if (a<b)` や、`<style>` の中の `div > p` を、そのまま読むため。
const RAW_TEXT_TAGS: [&str; 2] = ["script", "style"];

/// トークン (本の `Text` と `Tag` のクラス)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token<'a> {
    /// タグの外のテキスト。文字参照 (`&lt;` など) は元の文字に戻してある (練習問題 1-4)。
    /// 文字参照がなければ、HTML の本文を借用する。`<script>` と `<style>` の中身は、HTML の決まり
    /// どおり文字参照を戻さない。
    Text(Cow<'a, str>),
    /// `<` と `>` の間 (タグの名前と属性)。閉じタグは `/` で始まる。
    Tag(&'a str),
}

/// HTML の本文を、トークンに分けて 1 つずつ返す (本の `lex`)。
///
/// 本はトークンの一覧 (リスト) を返すが、ここでは一覧を作らずに 1 つずつ返す。大きなページ
/// (ja.wikipedia の「日本」ではトークンが約 7 万個) で、並べ終わるまで一覧の分のメモリを
/// 使わないため。
///
/// タグなどの始まりは、HTML の決まりと同じく、`<` のあとが英字 (開きタグ)・`/` (閉じタグ)・`!`
/// (コメントや `<!doctype>`)・`?` のときだけとする。それ以外の `<` と、タグの外の `>` は、テキストの
/// 文字として残す (`a < b` や `A>B` を表示するため)。
///
/// - コメント (`<!--` から `-->` まで) と、`<!doctype html>` などの `<!…>`・`<?…>`・`</>` は、
///   トークンを作らずに読み飛ばす (練習問題 4-1)。
/// - `<script>` と `<style>` の中は、閉じタグの手前までを 1 つのテキストとして返す (練習問題 4-3)。
/// - 引用符で囲んだ属性の値の中の `>` では、タグを終えない (練習問題 4-4)。
/// - 閉じていないタグやコメントは、ページの終わりまでを含めて捨てる。空のテキストは返さない。
pub fn lex(body: &str) -> Lexer<'_> {
    Lexer {
        rest: body,
        decode: true,
        raw_text: None,
    }
}

/// `lex` と同じくトークンに分けるが、テキストの文字参照を元の文字に戻さず、本文を借用したまま
/// 返す。トークンを数えるだけのときに、戻すための文字列を作らないため (`html::parse` の見積もり)。
pub fn lex_undecoded(body: &str) -> Lexer<'_> {
    Lexer {
        rest: body,
        decode: false,
        raw_text: None,
    }
}

/// `lex` が返すトークンの列。
#[derive(Debug, Clone)]
pub struct Lexer<'a> {
    /// まだトークンに分けていない部分。
    rest: &'a str,
    /// テキストの文字参照を、元の文字に戻すか。
    decode: bool,
    /// 直前に開いた `<script>` か `<style>` の名前。次は、その閉じタグの手前までを 1 つのテキスト
    /// として返す。
    raw_text: Option<&'static str>,
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        // 区切りに使う文字 (`<`・`>`・`-`・`!`・引用符・空白など) はどれも ASCII なので、UTF-8 の
        // 多バイト文字の途中に現れることはない。そのため、見つけた位置で切っても文字を途中で切らない
        loop {
            if self.rest.is_empty() {
                return None;
            }
            if let Some(name) = self.raw_text.take() {
                let (text, rest) = self.rest.split_at(raw_text_end(self.rest, name));
                self.rest = rest;
                if text.is_empty() {
                    continue;
                }
                return Some(Token::Text(Cow::Borrowed(text)));
            }
            match markup(self.rest) {
                Some(Markup::Tag(tag)) => {
                    // `<` とタグと `>` の分だけ進める
                    self.rest = &self.rest[tag.len() + 2..];
                    if !tag.starts_with('/') {
                        let name = tag_name(tag);
                        self.raw_text = RAW_TEXT_TAGS
                            .into_iter()
                            .find(|raw| name.eq_ignore_ascii_case(raw));
                    }
                    return Some(Token::Tag(tag));
                }
                Some(Markup::Skip(len)) => {
                    self.rest = &self.rest[len..];
                    continue;
                }
                None => {}
            }
            let (text, rest) = self.rest.split_at(text_end(self.rest));
            self.rest = rest;
            let text = if self.decode {
                decode(text)
            } else {
                Cow::Borrowed(text)
            };
            return Some(Token::Text(text));
        }
    }
}

/// `<` で始まるもの。
enum Markup<'a> {
    /// タグ。`<` と `>` の間。
    Tag(&'a str),
    /// 読み飛ばすもの (コメントなど) の長さ。閉じていないタグも、ここで残りをすべて飛ばす。
    Skip(usize),
}

/// `rest` の先頭がタグやコメントなら、その中身か長さを返す。テキストなら `None`。
fn markup(rest: &str) -> Option<Markup<'_>> {
    let after = rest.strip_prefix('<')?;
    if let Some(comment) = after.strip_prefix("!--") {
        return Some(Markup::Skip("<!--".len() + comment_len(comment)));
    }
    let bytes = after.as_bytes();
    match bytes.first()? {
        // `<!doctype html>` などと `<?php … ?>` は、`>` までをコメントとして読み飛ばす (HTML の決まり)
        b'!' | b'?' => Some(Markup::Skip(bogus_comment_len(rest))),
        b'/' => match bytes.get(1)? {
            b'>' => Some(Markup::Skip("</>".len())),
            c if c.is_ascii_alphabetic() => Some(tag(after)),
            // `</ x>` なども、コメントとして読み飛ばす
            _ => Some(Markup::Skip(bogus_comment_len(rest))),
        },
        c if c.is_ascii_alphabetic() => Some(tag(after)),
        _ => None,
    }
}

/// `<` のあとのタグを、属性の引用符を考えて `>` まで読む。閉じていなければ、残りをすべて飛ばす。
fn tag(after: &str) -> Markup<'_> {
    let mut reader = attributes(after);
    loop {
        match reader.step() {
            Step::Attribute(..) => {}
            Step::End(end) => return Markup::Tag(&after[..end]),
            Step::Eof => return Markup::Skip("<".len() + after.len()),
        }
    }
}

/// コメント (`<!--` のあと) の長さを、終わりの `-->` (か `--!>`) まで含めて返す。閉じていなければ
/// 残りすべての長さ。本の問いの `<!-->` と `<!--->` は、HTML の決まりどおり空のコメントとする。
fn comment_len(comment: &str) -> usize {
    if comment.starts_with('>') {
        return ">".len();
    }
    if comment.starts_with("->") {
        return "->".len();
    }
    let mut from = 0;
    while let Some(i) = comment[from..].find("--") {
        let at = from + i;
        let after = &comment[at + "--".len()..];
        if after.starts_with('>') {
            return at + "-->".len();
        }
        if after.starts_with("!>") {
            return at + "--!>".len();
        }
        from = at + 1;
    }
    comment.len()
}

/// `<!…>` や `<?…>` の長さを、`>` まで含めて返す。閉じていなければ残りすべての長さ。
fn bogus_comment_len(rest: &str) -> usize {
    rest.find('>').map_or(rest.len(), |i| i + 1)
}

/// `<script>` か `<style>` の中身 (`rest`) の長さ。閉じタグ `</name` (大文字・小文字は区別しない) の
/// 手前まで。閉じタグとみなすのは、名前のあとが空白・`/`・`>` のときだけ (`</scripts>` は中身)。
/// 閉じタグがなければ、残りすべてが中身。
fn raw_text_end(rest: &str, name: &str) -> usize {
    let mut from = 0;
    while let Some(i) = rest[from..].find("</") {
        let at = from + i;
        let after = &rest.as_bytes()[at + "</".len()..];
        if after
            .get(..name.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name.as_bytes()))
            && after
                .get(name.len())
                .is_some_and(|&b| is_space_byte(b) || matches!(b, b'/' | b'>'))
        {
            return at;
        }
        from = at + "</".len();
    }
    rest.len()
}

/// テキスト (`rest`) の長さ。次のタグやコメントの始まりの手前まで。`rest` の先頭の文字は、タグなどの
/// 始まりではない (先頭が `<` でも、テキストの `<`)。
fn text_end(rest: &str) -> usize {
    // 先頭の文字の次から探す (先頭は全角の文字のこともある)
    let mut from = rest.chars().next().map_or(0, char::len_utf8);
    while let Some(i) = rest[from..].find('<') {
        let at = from + i;
        if starts_markup(&rest[at..]) {
            return at;
        }
        from = at + 1;
    }
    rest.len()
}

/// `<` で始まる `rest` が、タグやコメントの始まりか (`<` のあとが英字・`/`・`!`・`?`)。
/// `</` で本文が終わるときは、テキストとする (HTML の決まり)。
fn starts_markup(rest: &str) -> bool {
    match rest.as_bytes().get(1) {
        Some(c) if c.is_ascii_alphabetic() => true,
        Some(b'!' | b'?') => true,
        Some(b'/') => rest.len() > "</".len(),
        _ => false,
    }
}

/// タグの名前。閉じタグは `/` も含む (`/p`)。空白・`/`・`>` の手前まで (`<br/>` は `br`)。
pub fn tag_name(tag: &str) -> &str {
    let start = usize::from(tag.starts_with('/'));
    let end = tag.as_bytes()[start..]
        .iter()
        .position(|&b| is_space_byte(b) || matches!(b, b'/' | b'>'))
        .map_or(tag.len(), |i| start + i);
    &tag[..end]
}

/// タグ (`<` と `>` の間) の属性の名前と値を、書かれた順に返す (本の `get_attributes`、練習問題 4-4)。
///
/// HTML の決まりどおり、名前のあとに `=` があれば値を読む (`=` の前後の空白もよい)。値は、`"` か
/// `'` で始まれば同じ引用符までで、中の空白や `>` も値に含める。引用符がなければ、空白か `>` の
/// 手前まで (途中の引用符は、ふつうの文字)。`=` がなければ値は空。値の中の文字参照は戻さない。
pub fn attributes(tag: &str) -> Attributes<'_> {
    Attributes {
        tag,
        pos: tag_name(tag).len(),
    }
}

/// タグの属性を、書かれた順に返す (`attributes`)。
pub struct Attributes<'a> {
    tag: &'a str,
    /// 次に読む位置。
    pos: usize,
}

/// タグを読み進めて出会うもの。
enum Step<'a> {
    /// 属性の名前と値。
    Attribute(&'a str, &'a str),
    /// タグの終わりの `>` の位置。
    End(usize),
    /// `>` がないまま (か、引用符が閉じないまま) 終わった。
    Eof,
}

impl<'a> Attributes<'a> {
    /// 次の属性か、タグの終わりまで読む (HTML の決まりの、属性の名前の前から値のあとまでの状態)。
    fn step(&mut self) -> Step<'a> {
        let bytes = self.tag.as_bytes();
        // 属性の名前の前の、空白と `/` (`<br />` など) を飛ばす
        while bytes
            .get(self.pos)
            .is_some_and(|&b| is_space_byte(b) || b == b'/')
        {
            self.pos += 1;
        }
        let Some(&first) = bytes.get(self.pos) else {
            return Step::Eof;
        };
        if first == b'>' {
            return Step::End(self.pos);
        }
        // 名前。最初の 1 文字は `=` でもよく、そのあとは空白・`/`・`>`・`=` の手前まで
        let start = self.pos;
        self.pos += self.tag[start..].chars().next().map_or(1, char::len_utf8);
        self.skip_while(|b| !(is_space_byte(b) || matches!(b, b'/' | b'>' | b'=')));
        let name = &self.tag[start..self.pos];
        self.skip_while(is_space_byte);
        if bytes.get(self.pos) != Some(&b'=') {
            return Step::Attribute(name, "");
        }
        self.pos += 1;
        self.skip_while(is_space_byte);
        match bytes.get(self.pos) {
            Some(&quote @ (b'"' | b'\'')) => {
                let value = self.pos + 1;
                let Some(len) = self.tag[value..].find(char::from(quote)) else {
                    self.pos = self.tag.len();
                    return Step::Eof;
                };
                self.pos = value + len + 1;
                Step::Attribute(name, &self.tag[value..value + len])
            }
            _ => {
                let value = self.pos;
                self.skip_while(|b| !(is_space_byte(b) || b == b'>'));
                Step::Attribute(name, &self.tag[value..self.pos])
            }
        }
    }

    /// `keep` を満たすバイトを飛ばす (どれも ASCII で止まるので、文字の途中では止まらない)。
    fn skip_while(&mut self, keep: impl Fn(u8) -> bool) {
        while self.tag.as_bytes().get(self.pos).is_some_and(|&b| keep(b)) {
            self.pos += 1;
        }
    }
}

impl<'a> Iterator for Attributes<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<(&'a str, &'a str)> {
        match self.step() {
            Step::Attribute(name, value) => Some((name, value)),
            Step::End(_) | Step::Eof => None,
        }
    }
}

/// HTML で空白として扱う文字 (空白・タブ・改行・改ページ・復帰)。
///
/// 本の `isspace` や `split()` と違い、改行しない空白 (U+00A0、`&nbsp;`) や全角の空白 (U+3000) は
/// 文字として残す。
pub fn is_space(c: char) -> bool {
    u8::try_from(c).is_ok_and(is_space_byte)
}

/// `is_space` のバイト版。
fn is_space_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0C' | b'\r')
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
        assert!(tokens("").is_empty());
    }

    #[test]
    fn keeps_angle_brackets_that_are_not_tags() {
        // `<` のあとが英字・`/`・`!`・`?` でなければ、テキストの `<`。タグの外の `>` もテキスト
        assert_eq!(tokens("a < b"), [text("a < b")]);
        assert_eq!(tokens("x<3 <>"), [text("x<3 <>")]);
        assert_eq!(tokens("A>B>C"), [text("A>B>C")]);
        assert_eq!(tokens("<<a>b"), [text("<"), Token::Tag("a"), text("b")]);
        assert_eq!(tokens("<"), [text("<")]);
        // `</` で終わるときもテキスト
        assert_eq!(tokens("a</"), [text("a</")]);
        // `<` のあとが全角の文字でも、テキスト。全角の文字で始まるテキストも、文字の途中で切らない
        assert_eq!(tokens("<日本>語<b>"), [text("<日本>語"), Token::Tag("b")]);
        assert_eq!(tokens("日<本"), [text("日<本")]);
    }

    #[test]
    fn does_not_restart_tags_inside_tags() {
        // 本は `<` のたびにタグを始め直すが、HTML の決まりでは、タグの中の `<` はふつうの文字
        assert_eq!(tokens("<x <b>y"), [Token::Tag("x <b"), text("y")]);
    }

    #[test]
    fn drops_unclosed_tag_at_end() {
        assert_eq!(tokens("text<unclosed"), [text("text")]);
        assert_eq!(tokens("a<b title=\"x>y"), [text("a")]);
    }

    #[test]
    fn skips_comments() {
        // 練習問題 4-1。コメントの中の `<` や `>` でタグを作らない
        assert_eq!(tokens("前<!-- a > b <i> -->後"), [text("前"), text("後")]);
        // `<!-->` と `<!--->` は空のコメント。`<!---->` や `--!>` でも終わる
        assert_eq!(
            tokens("<!-->a<!--->b<!---->c"),
            [text("a"), text("b"), text("c")]
        );
        assert_eq!(tokens("<!-- x --!>y"), [text("y")]);
        assert_eq!(tokens("<!-- a -- b --->c"), [text("c")]);
        // 閉じていないコメントは、ページの終わりまで
        assert_eq!(tokens("a<!-- b <p>c"), [text("a")]);
    }

    #[test]
    fn skips_doctype_and_bogus_comments() {
        assert_eq!(
            tokens("<!DOCTYPE html><?xml version=\"1.0\"?><?>a</>b</ x>c<![CDATA[d]]>e"),
            [text("a"), text("b"), text("c"), text("e")]
        );
    }

    #[test]
    fn reads_script_and_style_as_text() {
        // 練習問題 4-3。中の `<` や `</div>`、文字参照はそのまま
        assert_eq!(
            tokens("<script>if (a<b) x = \"</div>&lt;\";</script>c"),
            [
                Token::Tag("script"),
                text("if (a<b) x = \"</div>&lt;\";"),
                Token::Tag("/script"),
                text("c"),
            ]
        );
        assert_eq!(
            tokens("<STYLE media=all>div > p {}</style >x"),
            [
                Token::Tag("STYLE media=all"),
                text("div > p {}"),
                Token::Tag("/style "),
                text("x"),
            ]
        );
        // 閉じタグとみなすのは、名前のあとが空白・`/`・`>` のときだけ
        assert_eq!(
            tokens("<script>a</scripts>b</SCRIPT/>c"),
            [
                Token::Tag("script"),
                text("a</scripts>b"),
                Token::Tag("/SCRIPT/"),
                text("c"),
            ]
        );
        // 閉じタグがなければ、ページの終わりまでが中身。空の中身はテキストを作らない
        assert_eq!(tokens("<script><p>a"), [Token::Tag("script"), text("<p>a")]);
        assert_eq!(
            tokens("<style></style>"),
            [Token::Tag("style"), Token::Tag("/style")]
        );
        // ほかの要素の中では、ふつうに読む
        assert_eq!(
            tokens("<scriptx>a<b>"),
            [Token::Tag("scriptx"), text("a"), Token::Tag("b")]
        );
    }

    #[test]
    fn keeps_angle_brackets_inside_quoted_values() {
        // 練習問題 4-4
        assert_eq!(
            tokens("<p title=\"a > b\" class='x <y>'>c"),
            [Token::Tag("p title=\"a > b\" class='x <y>'"), text("c")]
        );
        // 引用符は値の始まりにあるときだけ数える。値の途中の `'` はふつうの文字
        assert_eq!(
            tokens("<img alt=Don't>x'y"),
            [Token::Tag("img alt=Don't"), text("x'y")]
        );
    }

    #[test]
    fn reads_attributes_like_html() {
        let read = |tag| attributes(tag).collect::<Vec<_>>();
        assert_eq!(
            read("a href=\"x y\" ID='z' checked data=w title = \"日本\" e=\"\" f=g'h"),
            [
                ("href", "x y"),
                ("ID", "z"),
                ("checked", ""),
                ("data", "w"),
                ("title", "日本"),
                ("e", ""),
                ("f", "g'h"),
            ]
        );
        // `/` や名前の先の `=`、引用符のあとに空白がない属性
        assert_eq!(
            read("br/ a=1/ =b c=\"d\"e"),
            [("a", "1/"), ("=b", ""), ("c", "d"), ("e", "")]
        );
        assert_eq!(read("p"), []);
        assert_eq!(read("/p class=x"), [("class", "x")]);
    }

    #[test]
    fn extracts_tag_names() {
        assert_eq!(tag_name("b"), "b");
        assert_eq!(tag_name("/p"), "/p");
        assert_eq!(tag_name("br/"), "br");
        assert_eq!(tag_name("br /"), "br");
        assert_eq!(tag_name("b class=\"x\""), "b");
        assert_eq!(tag_name("日本 x"), "日本");
        assert_eq!(tag_name("/"), "/");
        assert_eq!(tag_name(""), "");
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
    fn undecoded_tokens_borrow_entities_as_is() {
        let tokens: Vec<_> = lex_undecoded("<p>&lt;a&gt;</p>").collect();
        assert!(matches!(tokens[1], Token::Text(Cow::Borrowed("&lt;a&gt;"))));
        // 分け方は lex と同じ
        let html = "a<b>&amp;</b>>c<!-- d --><script>e<f</script><";
        assert_eq!(lex_undecoded(html).count(), lex(html).count());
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
    fn treats_only_html_whitespace_as_space() {
        assert!(is_space(' ') && is_space('\t') && is_space('\x0C'));
        assert!(!is_space('\u{A0}') && !is_space('\u{3000}') && !is_space('\x0B'));
    }
}
