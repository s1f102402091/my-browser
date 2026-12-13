//! HTML の構文木を作る (本の第4章の `Text`・`Element`・`HTMLParser`)。
//!
//! 本の `HTMLParser.parse` は、1 文字ずつ読んでテキストとタグに分けながら木を作る。ここでは
//! テキストとタグに分ける部分を第3章の `lex` に任せ、そのトークンから木を組み立てる。
//!
//! 本は節ごとに子のリスト (`children`) を持つが、ここでは節を 1 つの配列に並べ、親・最初の子・
//! 次の兄弟を配列の中の番号で持つ。子ごとのリストを作らないので、ja.wikipedia の「日本」
//! (節が約 3 万 6 千個) で、木の分のメモリが本どおりの持ち方の約半分になる。要素はタグの名前や属性を
//! 写さずに、元の HTML の `<` と `>` の間を借用し、使うときに読む。

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use crate::lex::{self, Token, is_space, lex, lex_undecoded};

/// 中身を持たない要素 (本の `SELF_CLOSING_TAGS`)。閉じタグを待たずに閉じる。
const SELF_CLOSING_TAGS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// `<head>` の中に置く要素 (本の `HEAD_TAGS`)。`<head>` を省いたページで、`<head>` を補う。
const HEAD_TAGS: [&str; 9] = [
    "base", "basefont", "bgsound", "noscript", "link", "meta", "title", "style", "script",
];

/// 開きタグで、開いている `<p>` を閉じる要素 (練習問題 4-2)。HTML の決まりの、ブロックの要素。
/// `<p>` の中に `<div>` や `<table>` などのブロックが入らないようにする。`<table>` は、HTML の
/// 決まりでは古い書き方のページ (quirks モード) でだけ閉じないが、ここではいつも閉じる。
#[rustfmt::skip] // 種類ごとに行を分けて並べるため
const CLOSES_P_TAGS: [&str; 41] = [
    // 段落と節
    "p", "address", "article", "aside", "blockquote", "center", "details", "dialog", "div",
    "fieldset", "figcaption", "figure", "footer", "header", "hgroup", "main", "nav", "search",
    "section", "summary",
    // 見出し
    "h1", "h2", "h3", "h4", "h5", "h6",
    // リスト
    "ul", "ol", "menu", "dir", "li", "dl", "dd", "dt",
    // 整形済みテキスト・フォーム・表・横線
    "pre", "listing", "plaintext", "xmp", "form", "table", "hr",
];

/// 閉じタグを省いた `<p>`・`<li>`・`<dd>`・`<dt>` を探すときに越えない要素 (HTML の決まりの button
/// scope)。表のセルの中の `<p>` が、表の外の `<p>` を閉じないようにする。
const SCOPE_BOUNDARIES: [&str; 10] = [
    "applet", "button", "caption", "html", "marquee", "object", "table", "td", "template", "th",
];

/// リスト。`<li>` を探すときに越えない (入れ子のリストの中の `<li>` が、外の `<li>` を閉じない)。
const LIST_TAGS: [&str; 3] = ["ul", "ol", "menu"];

/// 書式の要素 (HTML の決まりの formatting elements。練習問題 4-6)。入れ子がずれて閉じられたら、
/// 閉じタグのあとに開き直す。
const FORMATTING_TAGS: [&str; 14] = [
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// 1 つの閉じタグで開き直す書式の要素の数の上限。`<b>` を M 個、`<i>` を N 個開いてから `</b>` を
/// M 個並べた細工されたページで、開き直す節が M×N 個に増えないように。HTML の決まりにも、
/// 同じ書式の要素を覚えておくのは 3 個までという決まりがある。
const MAX_REOPEN: usize = 3;

/// 節がないことを表す番号 (親のない根、子のない節、最後の兄弟)。
const NONE: u32 = u32::MAX;

/// 木に持てる節の数の上限 (番号を 4 バイトで持ち、`NONE` は使わないため)。
const MAX_NODES: usize = NONE as usize;

/// 1 つのトークンで足す節の数の上限。開きタグなら、トークン自身の節と、補う `<html>` と `<body>`
/// (または `<head>`) の 3 つ。閉じタグなら、補う `<html>` と `<body>` と、開き直す書式の要素
/// (`MAX_REOPEN`) の 5 つ。
const NODES_PER_TOKEN: usize = 2 + MAX_REOPEN;

/// HTML の構文木 (本の `HTMLParser(body).parse()` が返す木)。
///
/// テキストの節と要素は、元の HTML の本文を借用する。
#[derive(Debug)]
pub struct Tree<'a> {
    /// 節。先頭 (0 番) が根の `<html>`。並び順は、開きタグとテキストが現れた順。
    nodes: Vec<Node<'a>>,
}

/// 木の節 (本の `Text` と `Element` の共通の部分)。親子と兄弟は、`Tree` の配列の番号で持つ。
#[derive(Debug)]
struct Node<'a> {
    data: NodeData<'a>,
    parent: u32,
    first_child: u32,
    /// 最後の子 (木を作るときに、子を後ろに足すため)。
    last_child: u32,
    next_sibling: u32,
}

/// 節の中身。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeData<'a> {
    /// テキスト (本の `Text`)。文字参照は元の文字に戻してある (`lex` と同じく、`<script>`・`<style>`
    /// の中身だけは戻さない)。
    Text(Cow<'a, str>),
    /// 要素 (本の `Element`)。
    Element(Element<'a>),
}

/// 要素 (本の `Element`)。タグの名前と属性は、使うときに `<` と `>` の間から読む。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Element<'a> {
    /// `<` と `>` の間 (本の `add_tag` が受け取る文字列)。
    raw: &'a str,
}

impl<'a> Element<'a> {
    /// タグの名前 (本の `tag`)。元の HTML のまま返すので、比べるときは `is` を使う。
    ///
    /// 空白・`/`・`>` の手前までとする (`lex::tag_name`)。本は空白で区切った最初の部分とするので、
    /// `<br/>` が `br/` という名前になり、閉じない要素として扱われて、後ろの要素が中に入ってしまう。
    pub fn tag(self) -> &'a str {
        lex::tag_name(self.raw)
    }

    /// タグの名前が `name` か。大文字・小文字は区別しない (本は名前を小文字にしてから比べる)。
    pub fn is(self, name: &str) -> bool {
        self.tag().eq_ignore_ascii_case(name)
    }

    /// 属性の名前と値を、書かれた順に返す (本の `get_attributes`)。
    ///
    /// 練習問題 4-4 で、タグの終わりを探す `lex` と同じく HTML の決まりどおりに読む
    /// (`lex::attributes`)。引用符で囲んだ値には、空白や `>` も入る。名前は元の HTML のまま返し
    /// (本は小文字にする)、値の中の文字参照はまだ戻さない。
    pub fn attributes(self) -> impl Iterator<Item = (&'a str, &'a str)> {
        lex::attributes(self.raw)
    }

    /// `<` と `>` の間 (タグの名前と属性)。
    pub fn raw(self) -> &'a str {
        self.raw
    }
}

/// `name` が `names` のどれかか (大文字・小文字を区別しない)。
fn is_one_of(name: &str, names: &[&str]) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// 大文字・小文字を区別せずに比べるタグの名前 (開いている要素を名前ごとに数えるときの鍵)。
/// 小文字にした写しを作らずに、元の HTML を借用したまま比べる。
#[derive(Debug, Clone, Copy)]
struct Name<'a>(&'a str);

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(other.0)
    }
}

impl Eq for Name<'_> {}

impl Hash for Name<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for b in self.0.bytes() {
            state.write_u8(b.to_ascii_lowercase());
        }
        state.write_usize(self.0.len());
    }
}

impl<'a> Tree<'a> {
    /// 根 (`<html>`)。
    pub fn root(&self) -> NodeRef<'_, 'a> {
        NodeRef { tree: self, id: 0 }
    }
}

/// 木の中の 1 つの節を指すもの。本の節のオブジェクトのように、親や子をたどれる。
#[derive(Clone, Copy)]
pub struct NodeRef<'t, 'a> {
    tree: &'t Tree<'a>,
    id: u32,
}

impl<'t, 'a> NodeRef<'t, 'a> {
    fn node(self) -> &'t Node<'a> {
        &self.tree.nodes[self.id as usize]
    }

    /// 番号 `id` の節 (`NONE` なら `None`)。
    fn get(self, id: u32) -> Option<Self> {
        (id != NONE).then_some(Self {
            tree: self.tree,
            id,
        })
    }

    /// 節の中身 (テキストか要素か)。
    pub fn data(self) -> &'t NodeData<'a> {
        &self.node().data
    }

    /// 親 (本の `parent`)。根なら `None`。
    pub fn parent(self) -> Option<Self> {
        self.get(self.node().parent)
    }

    /// 子を順に返す (本の `children`)。
    pub fn children(self) -> Children<'t, 'a> {
        Children {
            next: self.get(self.node().first_child),
        }
    }

    /// 次の兄弟。
    fn next_sibling(self) -> Option<Self> {
        self.get(self.node().next_sibling)
    }

    /// 子のある節の要素。テキストの節は子を持たないので、要素になる。
    fn element(self) -> Element<'a> {
        match self.data() {
            NodeData::Element(element) => *element,
            NodeData::Text(_) => panic!("テキストの節には子がない"),
        }
    }

    /// この節から下を、本の `Layout.recurse` と同じ順番でたどる。
    ///
    /// 要素では、開きタグ (`Visit::Open`)・子・閉じタグ (`Visit::Close`) の順に返す。本は再帰で
    /// たどるが、ここでは親と次の兄弟の番号をたどって、再帰せずに同じ順番で返す。閉じていない
    /// `<p>` が何万も入れ子になったページでも、スタックがあふれないように (Windows の main スレッドの
    /// スタックは 1 MiB で、あふれるとプロセスごと止まる)。
    pub fn walk(self) -> Walk<'t, 'a> {
        Walk {
            top: self.id,
            next: Step::Enter(self),
        }
    }
}

impl PartialEq for NodeRef<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.tree, other.tree) && self.id == other.id
    }
}

impl Eq for NodeRef<'_, '_> {}

impl fmt::Debug for NodeRef<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeRef")
            .field("id", &self.id)
            .field("data", self.data())
            .finish()
    }
}

/// 節の子を順に返す (`NodeRef::children`)。
pub struct Children<'t, 'a> {
    next: Option<NodeRef<'t, 'a>>,
}

impl<'t, 'a> Iterator for Children<'t, 'a> {
    type Item = NodeRef<'t, 'a>;

    fn next(&mut self) -> Option<NodeRef<'t, 'a>> {
        let node = self.next?;
        self.next = node.next_sibling();
        Some(node)
    }
}

/// 木をたどって出会うもの (`NodeRef::walk`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visit<'t, 'a> {
    /// 要素に入った (本の `open_tag`)。
    Open(Element<'a>),
    /// テキスト。
    Text(&'t str),
    /// 要素の子をすべてたどり終えた (本の `close_tag`)。
    Close(Element<'a>),
}

/// 木を、再帰せずにたどる (`NodeRef::walk`)。
pub struct Walk<'t, 'a> {
    /// たどり始めた節 (ここまで戻ったら終わる)。
    top: u32,
    next: Step<'t, 'a>,
}

/// 次にすること。
#[derive(Clone, Copy)]
enum Step<'t, 'a> {
    /// 節に入る。
    Enter(NodeRef<'t, 'a>),
    /// 子をたどり終えた要素を出る。
    Leave(NodeRef<'t, 'a>),
    Done,
}

impl<'t, 'a> Walk<'t, 'a> {
    /// 節 `node` (とその子) をたどり終えたあとに、することを返す。
    fn after(&self, node: NodeRef<'t, 'a>) -> Step<'t, 'a> {
        if node.id == self.top {
            return Step::Done;
        }
        match node.next_sibling() {
            Some(sibling) => Step::Enter(sibling),
            None => Step::Leave(node.parent().expect("たどり始めた節より下には親がある")),
        }
    }
}

impl<'t, 'a> Iterator for Walk<'t, 'a> {
    type Item = Visit<'t, 'a>;

    fn next(&mut self) -> Option<Visit<'t, 'a>> {
        match self.next {
            Step::Enter(node) => Some(match node.data() {
                NodeData::Text(text) => {
                    self.next = self.after(node);
                    Visit::Text(text)
                }
                NodeData::Element(element) => {
                    self.next = node
                        .children()
                        .next()
                        .map_or(Step::Leave(node), Step::Enter);
                    Visit::Open(*element)
                }
            }),
            Step::Leave(node) => {
                self.next = self.after(node);
                Some(Visit::Close(node.element()))
            }
            Step::Done => None,
        }
    }
}

/// HTML の本文から木を作る (本の `HTMLParser(body).parse()`)。
///
/// 節の配列は、先にトークンを数えて、一度で確保する (伸ばしながら足すと、最大で 2 倍近い領域を
/// 使うため。描画の一覧と同じ考え方)。数えるのはテキストと開きタグのトークンに、補う `<html>`・
/// `<head>`・`<body>` の 3 つを足した数で、ふつうのページでは節の数より少し多い。`</body>` の
/// あとに `<head>` に置く要素が来るなど、`<head>` や `<body>` をもう一度補うページでは足りなくなり、
/// そのときは配列を伸ばす。
pub fn parse(body: &str) -> Tree<'_> {
    // 数えるだけなので、文字参照は元の文字に戻さない (戻すための文字列を作らない)
    let estimate = lex_undecoded(body)
        .filter(|token| match token {
            Token::Text(_) => true,
            Token::Tag(tag) => !tag.starts_with('/'),
        })
        .count()
        .saturating_add(3);
    let mut parser = HtmlParser::with_capacity(estimate);
    for token in lex(body) {
        if !parser.has_room() {
            break;
        }
        match token {
            Token::Text(text) => parser.add_text(text),
            Token::Tag(tag) => parser.add_tag(tag),
        }
    }
    parser.finish()
}

/// `view-source:` で、HTML をそのままテキストとして並べるための木 (練習問題 1-5)。
///
/// `<html>` と `<body>` の下に、HTML の 1 行ごとのテキストと、行の間の `<br>` を並べる
/// (改行も空白として扱うので、`<br>` を挟まないとソースが 1 つの段落になる)。パーサーは通さないので、
/// タグも文字参照もそのまま表示する。
pub fn source(body: &str) -> Tree<'_> {
    let lines = body.bytes().filter(|&b| b == b'\n').count() + 1;
    let mut parser = HtmlParser::with_capacity(lines.saturating_mul(2).saturating_add(1));
    parser.open(Element { raw: "html" });
    parser.open(Element { raw: "body" });
    for (i, line) in body.split('\n').enumerate() {
        if !parser.has_room() {
            break;
        }
        if i > 0 {
            parser.push(NodeData::Element(Element { raw: "br" }));
        }
        if !line.is_empty() {
            parser.push(NodeData::Text(Cow::Borrowed(line)));
        }
    }
    parser.finish()
}

/// トークンから木を作る (本の `HTMLParser`)。
struct HtmlParser<'a> {
    nodes: Vec<Node<'a>>,
    /// 開いていて、まだ閉じていない要素 (本の `unfinished`)。外側から順に並ぶ。
    unfinished: Vec<u32>,
    /// `unfinished` の要素の、名前ごとの数 (0 になった名前は除く)。閉じタグの名前の要素が開いて
    /// いるかを、`unfinished` を端から調べずに知るため。開いていない要素の閉じタグが続くページで、
    /// 閉じタグのたびに何万もの開いている要素を調べないように。
    open_counts: HashMap<Name<'a>, u32>,
    /// 閉じタグを省いた要素を探すときに使う要素の、`unfinished` の中の位置 (練習問題 4-2)。
    positions: Positions,
}

/// 閉じタグを省いた `<p>`・`<li>`・`<dd>`・`<dt>` を探すときに使う要素の、`unfinished` の中の位置。
/// どれも外側から順に並ぶ (最後がいちばん内側)。
///
/// 開いている要素を内側から順に調べると、細工されたページ (`<p><button>` のあとに `<div>` を何万も
/// 入れ子にし、`<hr>` を何万も並べるなど) で、開きタグのたびに何万もの要素を調べることになる。
/// 位置を覚えておけば、いちばん内側の位置を比べるだけで済む。
#[derive(Debug, Default)]
struct Positions {
    p: Vec<usize>,
    li: Vec<usize>,
    /// `<dd>` と `<dt>` (互いに閉じ合う)。
    dd_dt: Vec<usize>,
    /// `<ul>`・`<ol>`・`<menu>`。
    lists: Vec<usize>,
    dl: Vec<usize>,
    /// 越えない要素 (`SCOPE_BOUNDARIES`)。
    boundaries: Vec<usize>,
}

impl Positions {
    /// 名前が `tag` の要素の位置を覚える一覧。覚えない要素なら `None`。
    fn stack(&mut self, tag: &str) -> Option<&mut Vec<usize>> {
        if tag.eq_ignore_ascii_case("p") {
            Some(&mut self.p)
        } else if tag.eq_ignore_ascii_case("li") {
            Some(&mut self.li)
        } else if is_one_of(tag, &["dd", "dt"]) {
            Some(&mut self.dd_dt)
        } else if is_one_of(tag, &LIST_TAGS) {
            Some(&mut self.lists)
        } else if tag.eq_ignore_ascii_case("dl") {
            Some(&mut self.dl)
        } else if is_one_of(tag, &SCOPE_BOUNDARIES) {
            Some(&mut self.boundaries)
        } else {
            None
        }
    }

    /// `len` 番目から内側の位置を忘れる (`unfinished` をその長さに縮めたとき)。
    fn truncate(&mut self, len: usize) {
        let Self {
            p,
            li,
            dd_dt,
            lists,
            dl,
            boundaries,
        } = self;
        for stack in [p, li, dd_dt, lists, dl, boundaries] {
            while stack.last().is_some_and(|&at| at >= len) {
                stack.pop();
            }
        }
    }
}

/// `targets` のいちばん内側の位置。それより内側に `stops` か越えない要素があれば `None`
/// (HTML の決まりの「scope の中にあるか」)。
fn in_scope(targets: &[usize], stops: &[usize], boundaries: &[usize]) -> Option<usize> {
    let target = *targets.last()?;
    let stop = stops.last().max(boundaries.last());
    stop.is_none_or(|&stop| stop < target).then_some(target)
}

impl<'a> HtmlParser<'a> {
    /// 節を `capacity` 個 (持てる節の数の上限まで) 確保して始める。
    fn with_capacity(capacity: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(capacity.min(MAX_NODES)),
            unfinished: Vec::new(),
            open_counts: HashMap::new(),
            positions: Positions::default(),
        }
    }

    /// 次のトークンの節を足せるか。節の番号は 4 バイトで持つので、上限に近づいたら残りは読まない
    /// (本文が 32 MiB までの Web ページでは起こらない。巨大なローカルファイルなどのため)。
    fn has_room(&self) -> bool {
        self.nodes.len().saturating_add(NODES_PER_TOKEN) < MAX_NODES
    }

    /// テキストを、開いている要素の子として足す (本の `add_text`)。
    ///
    /// 本は空白だけのテキストをすべて捨てるが、ここでは `<body>` の中では残す。第3章から、単語の
    /// 間の空白は HTML に空白があるところにだけ入れているので、捨てると `<b>a</b> <i>b</i>` が
    /// 「ab」とつながってしまうため。`<body>` より前 (`<!doctype html>` のあとの改行や `<head>` の
    /// 中) の空白は、本と同じく捨てる (残すと、そこで `<body>` を補ってしまう)。
    fn add_text(&mut self, text: Cow<'a, str>) {
        if text.chars().all(is_space) && !self.in_body() {
            return;
        }
        self.implicit_tags(None);
        self.push(NodeData::Text(text));
    }

    /// `<body>` の中か。`<html>` のすぐ下には、`<head>` か `<body>` だけが開く (`implicit_tags`)。
    fn in_body(&self) -> bool {
        self.unfinished
            .get(1)
            .is_some_and(|&id| self.element(id).is("body"))
    }

    /// タグを読む (本の `add_tag`)。開きタグなら要素を足し、閉じタグなら要素を閉じる。
    ///
    /// 本は `!` で始まるタグ (`<!doctype html>` やコメント) をここで無視するが、ここでは `lex` が
    /// 読み飛ばすので、届くのは名前が英字で始まるタグ (閉じタグは `/` のあと) だけ (練習問題 4-1)。
    fn add_tag(&mut self, raw: &'a str) {
        let element = Element { raw };
        let tag = element.tag();
        self.implicit_tags(Some(tag));
        if let Some(name) = tag.strip_prefix('/') {
            self.close(name);
            return;
        }
        self.close_omitted(tag);
        if is_one_of(tag, &SELF_CLOSING_TAGS) {
            self.push(NodeData::Element(element));
        } else {
            self.open(element);
        }
    }

    /// 開きタグ `tag` の前に、閉じタグを省いた要素を閉じる (練習問題 4-2)。
    ///
    /// 本では `<p>` の開きタグで開いている `<p>` を閉じ、`<li>` も同じようにする (入れ子のリストは
    /// 作れるように)。ここでは HTML の決まりに合わせて、次のようにする。
    /// - ブロックの要素 (`CLOSES_P_TAGS`) の開きタグで、開いている `<p>` を閉じる。
    /// - `<li>` で、開いている `<li>` を閉じる。リスト (`<ul>` など) は越えない。
    /// - `<dd>`・`<dt>` で、開いている `<dd>`・`<dt>` を閉じる。`<dl>` は越えない。
    ///
    /// どれも、表のセルや `<button>` など (`SCOPE_BOUNDARIES`) は越えない。間に開いている要素も
    /// 一緒に閉じるが、書式の要素は開き直さない (`close` で開き直すのは、書式の要素の閉じタグの
    /// ときだけ。本の練習問題 4-6 と同じ)。
    fn close_omitted(&mut self, tag: &str) {
        if is_one_of(tag, &CLOSES_P_TAGS) {
            let Positions { p, boundaries, .. } = &self.positions;
            if let Some(at) = in_scope(p, &[], boundaries) {
                self.close_from(at);
            }
        }
        let Positions {
            li,
            dd_dt,
            lists,
            dl,
            boundaries,
            ..
        } = &self.positions;
        let found = if tag.eq_ignore_ascii_case("li") {
            in_scope(li, lists, boundaries)
        } else if is_one_of(tag, &["dd", "dt"]) {
            in_scope(dd_dt, dl, boundaries)
        } else {
            None
        };
        if let Some(at) = found {
            self.close_from(at);
        }
    }

    /// 要素を足して開く。
    fn open(&mut self, element: Element<'a>) {
        let at = self.unfinished.len();
        let id = self.push(NodeData::Element(element));
        self.unfinished.push(id);
        *self.open_counts.entry(Name(element.tag())).or_insert(0) += 1;
        if let Some(stack) = self.positions.stack(element.tag()) {
            stack.push(at);
        }
    }

    /// 名前が `name` の、いちばん内側の開いている要素を閉じる。間に開いている要素もまとめて閉じる。
    ///
    /// 本は名前を見ずに、いちばん内側の要素を閉じる。ここでは名前の同じ要素まで閉じ、開いて
    /// いなければ無視する (ja.wikipedia の「日本」では、コメントの中の `</nowiki>` を閉じタグと
    /// 読んで `<section>` を早く閉じてしまい、`</body>` までずれが続くため)。根の `<html>` は
    /// 本と同じく閉じない (`</html>` では、`<html>` の中の要素をすべて閉じる)。
    ///
    /// 開いていない名前は `open_counts` ですぐに分かるので、`unfinished` を調べるのは、見つかる
    /// ときだけ。そのときは調べた要素をすべて閉じるので、調べる手間は閉じる要素の数で済む。
    ///
    /// 書式の要素 (`<b>` など) を閉じるとき、その内側に開いていた書式の要素は、閉じタグのあとに
    /// 開き直す (練習問題 4-6。`<b>Bold <i>both</b> italic</i>` では `</b>` の前に `</i>` を、
    /// 後ろに `<i>` を補い、「italic」を斜体のままにする)。開き直すのは外側から `MAX_REOPEN` 個まで。
    fn close(&mut self, name: &'a str) {
        if !self.open_counts.contains_key(&Name(name)) {
            return;
        }
        let found = self
            .unfinished
            .iter()
            .rposition(|&id| element_at(&self.nodes, id).is(name))
            .expect("open_counts にある名前の要素は開いている");
        let mut reopen = [None; MAX_REOPEN];
        if is_one_of(name, &FORMATTING_TAGS) {
            let inner = self.unfinished[found + 1..]
                .iter()
                .map(|&id| element_at(&self.nodes, id))
                .filter(|element| is_one_of(element.tag(), &FORMATTING_TAGS));
            for (slot, element) in reopen.iter_mut().zip(inner) {
                *slot = Some(element);
            }
        }
        self.close_from(found);
        for element in reopen.into_iter().flatten() {
            self.open(element);
        }
    }

    /// `unfinished` の `at` 番目から内側の要素を、すべて閉じる。根の `<html>` は閉じない。
    fn close_from(&mut self, at: usize) {
        let at = at.max(1);
        for id in self.unfinished.drain(at..) {
            let closed = Name(element_at(&self.nodes, id).tag());
            match self.open_counts.get_mut(&closed) {
                Some(count) if *count > 1 => *count -= 1,
                _ => {
                    self.open_counts.remove(&closed);
                }
            }
        }
        self.positions.truncate(at);
    }

    /// 省かれた `<html>`・`<head>`・`<body>` と `</head>` を補う (本の `implicit_tags`)。
    /// `tag` は次に足すタグの名前 (テキストなら `None`)。
    fn implicit_tags(&mut self, tag: Option<&str>) {
        let is = |names: &[&str]| tag.is_some_and(|tag| is_one_of(tag, names));
        loop {
            if self.unfinished.is_empty() && !is(&["html"]) {
                self.add_tag("html");
            } else if self.open_tags_are(&["html"]) && !is(&["head", "body", "/html"]) {
                if is(&HEAD_TAGS) {
                    self.add_tag("head");
                } else {
                    self.add_tag("body");
                }
            } else if self.open_tags_are(&["html", "head"]) && !is(&["/head"]) && !is(&HEAD_TAGS) {
                self.add_tag("/head");
            } else {
                break;
            }
        }
    }

    /// 開いている要素の名前が、外側から順に `names` か (本の `open_tags == [...]`)。
    fn open_tags_are(&self, names: &[&str]) -> bool {
        self.unfinished.len() == names.len()
            && self
                .unfinished
                .iter()
                .zip(names)
                .all(|(&id, name)| self.element(id).is(name))
    }

    /// 番号 `id` の要素。開いている要素は、どれも要素の節。
    fn element(&self, id: u32) -> Element<'a> {
        element_at(&self.nodes, id)
    }

    /// 節を、いちばん内側の開いている要素の最後の子として足し、その番号を返す。
    fn push(&mut self, data: NodeData<'a>) -> u32 {
        let id = u32::try_from(self.nodes.len())
            .ok()
            .filter(|&id| id != NONE)
            .expect("節の数は has_room で上限までに抑えている");
        let parent = self.unfinished.last().copied().unwrap_or(NONE);
        self.nodes.push(Node {
            data,
            parent,
            first_child: NONE,
            last_child: NONE,
            next_sibling: NONE,
        });
        if parent != NONE {
            let last = self.nodes[parent as usize].last_child;
            if last == NONE {
                self.nodes[parent as usize].first_child = id;
            } else {
                self.nodes[last as usize].next_sibling = id;
            }
            self.nodes[parent as usize].last_child = id;
        }
        id
    }

    /// 木を返す (本の `finish`)。何もないページでも、`<html>` と `<body>` を補う。
    ///
    /// 本は閉じていない要素をここで親の子にするが、ここでは足したときに子にしているので、
    /// 開いたままの要素はそのままでよい。
    fn finish(mut self) -> Tree<'a> {
        if self.unfinished.is_empty() {
            self.implicit_tags(None);
        }
        Tree { nodes: self.nodes }
    }
}

/// `nodes` の番号 `id` の要素 (開いている要素は、どれも要素の節)。
fn element_at<'a>(nodes: &[Node<'a>], id: u32) -> Element<'a> {
    match nodes[id as usize].data {
        NodeData::Element(element) => element,
        NodeData::Text(_) => panic!("開いている節はどれも要素"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 木を、タグとテキスト (`{:?}` の形) を並べた 1 行の文字列にする。
    fn dump(tree: &Tree<'_>) -> String {
        let mut out = String::new();
        for visit in tree.root().walk() {
            match visit {
                Visit::Open(element) => out += &format!("<{}>", element.tag()),
                Visit::Text(text) => out += &format!("{text:?}"),
                Visit::Close(element) => out += &format!("</{}>", element.tag()),
            }
        }
        out
    }

    fn parsed(html: &str) -> String {
        dump(&parse(html))
    }

    #[test]
    fn adds_implicit_html_and_body() {
        assert_eq!(parsed("text"), r#"<html><body>"text"</body></html>"#);
        // 何もないページでも、<html> と <body> を補う
        assert_eq!(parsed(""), "<html><body></body></html>");
        assert_eq!(parsed("<!doctype html>\n"), "<html><body></body></html>");
    }

    #[test]
    fn puts_head_tags_into_implicit_head() {
        assert_eq!(
            parsed("<title>T</title><p>x"),
            r#"<html><head><title>"T"</title></head><body><p>"x"</p></body></html>"#
        );
        // <head> に置かない要素やテキストが来たら、</head> を補って <body> に入る
        assert_eq!(
            parsed("<meta charset=utf-8>x"),
            r#"<html><head><meta></meta></head><body>"x"</body></html>"#
        );
        // 書かれた <html>・<head>・<body> は、そのまま使う
        assert_eq!(
            parsed("<HTML><Head></Head><BODY>x</BODY></HTML>"),
            r#"<HTML><Head></Head><BODY>"x"</BODY></HTML>"#
        );
    }

    #[test]
    fn keeps_whitespace_only_in_body() {
        let html = "<!doctype html>\n<html>\n<head>\n <title>T</title>\n</head>\n<body>\n<b>a</b> <i>b</i>\n</body>\n</html>\n";
        assert_eq!(
            parsed(html),
            r#"<html><head><title>"T"</title></head><body>"\n"<b>"a"</b>" "<i>"b"</i>"\n"</body></html>"#
        );
        // 空白でない文字 (改行しない空白など) は、<body> を補って残す
        assert_eq!(parsed("&nbsp;"), r#"<html><body>"\u{a0}"</body></html>"#);
    }

    #[test]
    fn closes_elements_by_name() {
        // 名前の同じ要素まで、間の要素もまとめて閉じる
        assert_eq!(
            parsed("<div><b>a</div>c"),
            r#"<html><body><div><b>"a"</b></div>"c"</body></html>"#
        );
        // 開いていない要素の閉じタグは無視する
        assert_eq!(
            parsed("<p>a</nowiki>b</p>c"),
            r#"<html><body><p>"a""b"</p>"c"</body></html>"#
        );
        // 大文字・小文字は区別しない。閉じタグの属性も無視する
        assert_eq!(
            parsed("<B>a</b ><b>c</B>"),
            r#"<html><body><B>"a"</B><b>"c"</b></body></html>"#
        );
        // </html> でも <html> は閉じない
        assert_eq!(
            parsed("<p>a</html>b"),
            r#"<html><body><p>"a"</p></body><body>"b"</body></html>"#
        );
    }

    #[test]
    fn counts_open_elements_by_name() {
        // 同じ名前の要素が入れ子になっても、閉じた数だけ数を減らす。すべて閉じたあとの閉じタグは無視する
        assert_eq!(
            parsed("<b><B>a</b>c</B>d</b>e"),
            r#"<html><body><b><B>"a"</B>"c"</b>"d""e"</body></html>"#
        );
        // 間にあって一緒に閉じた要素も、開いていない扱いになる
        assert_eq!(
            parsed("<div><i>a</div></i>b"),
            r#"<html><body><div><i>"a"</i></div>"b"</body></html>"#
        );
        let mut parser = HtmlParser::with_capacity(0);
        for token in lex("<p><span><p>x</span>") {
            match token {
                Token::Text(text) => parser.add_text(text),
                Token::Tag(tag) => parser.add_tag(tag),
            }
        }
        let open: Vec<_> = parser
            .unfinished
            .iter()
            .map(|&id| parser.element(id).tag())
            .collect();
        assert_eq!(open, ["html", "body", "p"]);
        assert_eq!(parser.open_counts.len(), 3);
        assert!(
            ["html", "body", "p"]
                .iter()
                .all(|&name| parser.open_counts[&Name(name)] == 1)
        );
    }

    #[test]
    fn ignores_many_stray_closing_tags_quickly() {
        // 開いていない要素の閉じタグは、開いている要素を調べずに無視する
        // (1 つずつ調べると、2 万段 × 5 万個で 10 億回比べることになる)
        let html = format!("{}{}", "<p>".repeat(20_000), "</x>".repeat(50_000));
        let tree = parse(&html);
        assert_eq!(tree.nodes.len(), 20_002);
    }

    #[test]
    fn closes_self_closing_tags_at_once() {
        assert_eq!(
            parsed("a<br>b<BR/>c<img src=x />d"),
            r#"<html><body>"a"<br></br>"b"<BR></BR>"c"<img></img>"d"</body></html>"#
        );
        // 中身を持たない要素の閉じタグは無視する
        assert_eq!(parsed("a</br>b"), r#"<html><body>"a""b"</body></html>"#);
    }

    #[test]
    fn ignores_doctype_comments_and_bogus_tags() {
        // `lex` が読み飛ばすので、木には入らない。`<>` はテキスト
        assert_eq!(
            parsed("<!DOCTYPE html><!-- <p> -->a<>b</><?php echo 1 ?>c"),
            r#"<html><body>"a<>b""c"</body></html>"#
        );
        // 本と同じく、<!doctype> のあとの改行では <body> を補わない
        assert_eq!(
            parsed("<!doctype html>\n<title>T</title>"),
            r#"<html><head><title>"T"</title></head></html>"#
        );
    }

    #[test]
    fn keeps_script_contents_as_text() {
        // 練習問題 4-3。<script> の中の `</div>` で、外の <div> を閉じない
        assert_eq!(
            parsed("<div><script>if (a < b) w(\"</div>\");</script>c</div>"),
            r#"<html><body><div><script>"if (a < b) w(\"</div>\");"</script>"c"</div></body></html>"#
        );
    }

    #[test]
    fn closes_paragraphs_at_next_paragraph_or_block() {
        // 練習問題 4-2 の例。入れ子ではなく、兄弟の 2 つの段落にする
        assert_eq!(
            parsed("<p>hello<p>world</p>"),
            r#"<html><body><p>"hello"</p><p>"world"</p></body></html>"#
        );
        // ブロックの要素の開きタグでも閉じる。間に開いている要素も一緒に閉じる
        assert_eq!(
            parsed("<p>text<blockquote>quote</blockquote>after"),
            r#"<html><body><p>"text"</p><blockquote>"quote"</blockquote>"after"</body></html>"#
        );
        assert_eq!(
            parsed("<p>a<span>b<hr>c"),
            r#"<html><body><p>"a"<span>"b"</span></p><hr></hr>"c"</body></html>"#
        );
        // ブロックでない要素では閉じない
        assert_eq!(
            parsed("<P>a<b>b</b><img>c"),
            r#"<html><body><P>"a"<b>"b"</b><img></img>"c"</P></body></html>"#
        );
    }

    #[test]
    fn does_not_close_paragraphs_across_scope_boundaries() {
        // <button> の中の <p> は、外の <p> を閉じない
        assert_eq!(
            parsed("<p>a<button><p>b</button>c</p>"),
            r#"<html><body><p>"a"<button><p>"b"</p></button>"c"</p></body></html>"#
        );
        // 表のセルの中の <p> も、セルの外の <p> を閉じない
        assert_eq!(
            parsed("<td><p>a<td><p>b"),
            r#"<html><body><td><p>"a"<td><p>"b"</p></td></p></td></body></html>"#
        );
    }

    #[test]
    fn closes_list_items_but_keeps_nested_lists() {
        assert_eq!(
            parsed("<ul><li>a<li>b<ul><li>c<li>d</ul><li>e</ul>"),
            concat!(
                r#"<html><body><ul><li>"a"</li><li>"b"<ul><li>"c"</li><li>"d"</li></ul></li>"#,
                r#"<li>"e"</li></ul></body></html>"#,
            )
        );
        // リストでない要素は越えて閉じる
        assert_eq!(
            parsed("<ol><li>a<div>b<li>c"),
            r#"<html><body><ol><li>"a"<div>"b"</div></li><li>"c"</li></ol></body></html>"#
        );
        // <li> の中で開いた <p> も、次の <li> の前に閉じる
        assert_eq!(
            parsed("<ul><li><p>a<li>b"),
            r#"<html><body><ul><li><p>"a"</p></li><li>"b"</li></ul></body></html>"#
        );
        // 表のセルの中の <li>・<dd> は、セルの外の <li>・<dd> を閉じない
        assert_eq!(
            parsed("<ul><li>a<table><td><li>b"),
            r#"<html><body><ul><li>"a"<table><td><li>"b"</li></td></table></li></ul></body></html>"#
        );
        assert_eq!(
            parsed("<dl><dd>a<table><td><dt>b"),
            r#"<html><body><dl><dd>"a"<table><td><dt>"b"</dt></td></table></dd></dl></body></html>"#
        );
        // <dd> と <dt> は互いに閉じ合う。<dl> は越えない
        assert_eq!(
            parsed("<dl><dt>a<dd>b<dl><dt>c</dl><dt>d</dl>"),
            concat!(
                r#"<html><body><dl><dt>"a"</dt><dd>"b"<dl><dt>"c"</dt></dl></dd>"#,
                r#"<dt>"d"</dt></dl></body></html>"#,
            )
        );
    }

    #[test]
    fn reopens_misnested_formatting_elements() {
        // 練習問題 4-6 の例。</b> の前に </i> を、後ろに <i> を補う
        assert_eq!(
            parsed("<b>Bold <i>both</b> italic</i>"),
            r#"<html><body><b>"Bold "<i>"both"</i></b><i>" italic"</i></body></html>"#
        );
        // 開き直すのは書式の要素だけで、外側から 3 個まで
        assert_eq!(
            parsed("<b><i><span><u><s><em>x</b>y"),
            concat!(
                r#"<html><body><b><i><span><u><s><em>"x"</em></s></u></span></i></b>"#,
                r#"<i><u><s>"y"</s></u></i></body></html>"#,
            )
        );
        // ブロックの要素の閉じタグでは、開き直さない
        assert_eq!(
            parsed("<div><b>x</div>y"),
            r#"<html><body><div><b>"x"</b></div>"y"</body></html>"#
        );
        // 開き直した要素は、元の要素の属性もそのまま持つ
        let tree = parse(r#"<b><a href="x">l</b>m</a>"#);
        let body = tree.root().children().next().unwrap();
        let reopened = body.children().nth(1).unwrap();
        let NodeData::Element(element) = reopened.data() else {
            panic!("要素ではない");
        };
        assert_eq!(element.attributes().collect::<Vec<_>>(), [("href", "x")]);
    }

    #[test]
    fn limits_reopened_elements_on_crafted_pages() {
        // <b> を M 個、<i> を N 個開いてから </b> を M 個並べても、開き直す節は閉じタグごとに 3 個まで
        let (m, n) = (2_000, 2_000);
        let html = format!("{}{}{}", "<b>".repeat(m), "<i>".repeat(n), "</b>".repeat(m));
        let tree = parse(&html);
        assert!(tree.nodes.len() <= 2 + m + n + MAX_REOPEN * m);
    }

    #[test]
    fn finds_omitted_end_tags_quickly() {
        // <p> を <button> の外に開き、中に <div> を 2 万段入れ子にしてから <hr> を 2 万個並べても、
        // <hr> のたびに開いている要素をすべて調べない (調べると 4 億回比べることになる)
        let html = format!(
            "<p><button>{}{}",
            "<div>".repeat(20_000),
            "<hr>".repeat(20_000)
        );
        let tree = parse(&html);
        assert_eq!(tree.nodes.len(), 4 + 20_000 + 20_000);
    }

    #[test]
    fn decodes_entities_in_text() {
        assert_eq!(
            parsed("<p>&lt;b&gt;</p>"),
            r#"<html><body><p>"<b>"</p></body></html>"#
        );
    }

    #[test]
    fn reads_attributes_like_html() {
        let tree = parse(r#"<a href="x" ID='y' checked data=z title="日本" e="" f="g > h">"#);
        let a = tree
            .root()
            .children()
            .next()
            .unwrap()
            .children()
            .next()
            .unwrap();
        let NodeData::Element(element) = a.data() else {
            panic!("要素ではない");
        };
        assert_eq!(element.tag(), "a");
        assert_eq!(
            element.attributes().collect::<Vec<_>>(),
            [
                ("href", "x"),
                ("ID", "y"),
                ("checked", ""),
                ("data", "z"),
                ("title", "日本"),
                // 空の値も引用符を除く (本は 2 文字以下の値の引用符を除かない)
                ("e", ""),
                // 引用符の中の空白や `>` も値に入る (練習問題 4-4)
                ("f", "g > h"),
            ]
        );
    }

    #[test]
    fn extracts_tag_names() {
        let name = |raw| Element { raw }.tag();
        assert_eq!(name("b"), "b");
        assert_eq!(name("/p"), "/p");
        assert_eq!(name("br/"), "br");
        assert_eq!(name("br /"), "br");
        assert_eq!(name("b class=\"x\""), "b");
        assert_eq!(name("/"), "/");
        assert_eq!(name(""), "");
    }

    #[test]
    fn walks_children_and_parents() {
        let tree = parse("<p>a<b>b</b>c</p>");
        let html = tree.root();
        assert_eq!(html.parent(), None);
        let body = html.children().next().unwrap();
        let p = body.children().next().unwrap();
        let children: Vec<_> = p.children().map(|child| child.data().clone()).collect();
        assert_eq!(
            children,
            [
                NodeData::Text(Cow::Borrowed("a")),
                NodeData::Element(Element { raw: "b" }),
                NodeData::Text(Cow::Borrowed("c")),
            ]
        );
        assert!(p.children().all(|child| child.parent() == Some(p)));
        assert_eq!(body.parent(), Some(html));
        // 途中の節から下だけもたどれる
        let b = p.children().nth(1).unwrap();
        assert_eq!(
            b.walk().collect::<Vec<_>>(),
            [
                Visit::Open(Element { raw: "b" }),
                Visit::Text("b"),
                Visit::Close(Element { raw: "b" }),
            ]
        );
    }

    #[test]
    fn handles_deep_nesting_without_recursion() {
        // 閉じていない <span> が 10 万段の入れ子になっても、スタックはあふれない
        let html = "<span>a".repeat(100_000);
        let tree = parse(&html);
        let mut depth = 0_usize;
        let mut max_depth = 0;
        for visit in tree.root().walk() {
            match visit {
                Visit::Open(_) => {
                    depth += 1;
                    max_depth = max_depth.max(depth);
                }
                Visit::Close(_) => depth -= 1,
                Visit::Text(_) => {}
            }
        }
        assert_eq!((depth, max_depth), (0, 100_002));
    }

    #[test]
    fn allocates_nodes_once() {
        let html =
            "<!doctype html><html><head><title>T</title></head><body><p>a<br>b</p></body></html>";
        let tree = parse(html);
        // 開きタグ 6 つとテキスト 3 つに、補う分の 3 つ
        assert_eq!(tree.nodes.capacity(), 12);
        assert_eq!(tree.nodes.len(), 9);
    }

    #[test]
    fn view_source_tree_has_lines_and_breaks() {
        let tree = source("<p>a &amp; b</p>\n\nx\r\n");
        assert_eq!(
            dump(&tree),
            r#"<html><body>"<p>a &amp; b</p>"<br></br><br></br>"x\r"<br></br></body></html>"#
        );
        // 4 行なので、html・body と、テキスト 4 つと <br> 3 つの 9 つを確保する (空の行の分は余る)
        assert_eq!((tree.nodes.capacity(), tree.nodes.len()), (9, 7));
    }

    #[test]
    fn keeps_nodes_small() {
        assert_eq!(size_of::<Node<'_>>(), 40);
    }
}
