# my-browser

[Web Browser Engineering](https://browser.engineering/) (Pavel Panchekha, Chris Harrelson 著) の日本語訳を読みながら、Rust で一から作っている自作ブラウザです。

- ひとまずの目標: 動作するブラウザを完成させる
- 最終的な目標: 使用メモリを最小化する

## 必要なもの

- [mise](https://mise.jdx.dev/) (Rust・Node.js・lefthook・typos をまとめて導入します)
- Visual Studio 2022 または Build Tools の「C++ によるデスクトップ開発」(Rust の MSVC リンカとして使用)
- Git / [GitHub CLI](https://cli.github.com/)

## セットアップ

```powershell
mise install      # mise.toml に書かれたツールを導入
mise run setup    # commitlint の導入と Git フックの登録
mise run check    # 整形・lint・テストがすべて通ることを確認
```

## よく使うコマンド

| コマンド | 内容 |
| --- | --- |
| `mise run run -- <URL>` | ブラウザのウィンドウでページを開く |
| `mise run run -- --text <URL>...` | ページを端末に表示する (第1章の表示) |
| `mise run run -- --tree <URL>...` | ページの HTML の木を端末に表示する (第4章) |
| `mise run fmt` | コードを整形する |
| `mise run lint` | 整形チェック・clippy・スペルチェック |
| `mise run test` | テストを実行する |
| `mise run check` | lint とテストをまとめて実行する |
| `mise run mem -- [--text] <URL>...` | URL を開いたときのピークメモリを測る (Windows はピーク時のプライベートメモリ、Linux は GNU time の最大常駐メモリ)。ウィンドウは描いてから 1 秒後に自動で閉じる |

## ウィンドウでの表示 (第2章〜第4章)

ページの HTML から木を作り (第4章)、その単語を、本の第3章と同じく 1 語ずつ幅を測って並べ、右端の手前で次の行に折り返します。

- `<head>`・`<script>`・`<style>` の中 (ページの題名や JavaScript、CSS) は表示しません。JavaScript は動かさないので、`<body>` の中の `<noscript>` は表示します。
- 文字の大きさは 16 ピクセル (本の 12 ポイント) です。`<b>` で太字、`<i>` で斜体、`<small>` で 2 ポイント小さく、`<big>` で 4 ポイント大きくします (タグの名前の大文字・小文字は区別しません)。大きさの違う単語も、行ごとにベースラインをそろえます。
- `<h1 class="title">` から `</h1>` までの題名は、前後で行を変え、1 行ずつ中央に寄せます (練習問題 3-1。本と同じく、属性がちょうど `class="title"` のときだけ。`--rtl` でも中央)。
- `<sup>` の中は、半分の大きさの上付き文字にし、上端をふつうの文字の上端にそろえます (練習問題 3-2。入れ子なら、さらに半分)。上付き文字があっても、行の高さは変わりません。
- ソフトハイフン (U+00AD、`&shy;`) は、ふだんは見せず、幅も取りません。単語が行に入らないときはそこで折り返し、行末にハイフン (`-`) を描きます (練習問題 3-3)。ハイフンが右端に入らなければ、1 つ前のソフトハイフンまで戻って折り返します。
- `<abbr>` の中の小文字は、70% の大きさの太字の大文字 (スモールキャップ) で描きます (練習問題 3-4)。小文字以外はそのままで、単語の途中では折り返しません。
- `<pre>` の中は、空白と改行をそのまま残し (タブは 8 文字ごとの位置まで空白で埋める)、折り返さずに等幅のフォントで描きます (練習問題 3-5。中の `<b>` なども効きます)。前後では行を変え、`<pre>` の直後の改行は無視します。等幅のフォントは HackGen Console NF・BIZ UDGothic・MS Gothic・Noto Sans Mono CJK JP の順に探し、なければ OS の標準の等幅のフォントを使います。
- `<br>` で行を変え、`</p>` で行を変えて少し空けます (閉じタグを省いた `<p>` も、次の `<p>` やブロックの要素、外側の要素が閉じるところで閉じます)。HTML の改行や続いた空白は、1 つの空白として扱います (`view-source:` では、HTML の 1 行ごとに行を変えますが、行頭の字下げや続いた空白は 1 つにまとめます。そのまま表示するのは練習問題 3-5 の `<pre>` です)。
- 日本語のように空白で区切らない文も、Unicode の改行の規則 (UAX #14) で折り返します。「。」や「」」を行頭に置かない禁則や、改行しない空白 (`&nbsp;`) も、この規則に従います。
- 空白は、HTML に空白があるところにだけ入れます (「詳しくは<a>日本</a>を参照」の前後に空白を入れないため)。そのため、空白を挟まずに並んだタグ (`</li><li>` など) の前後の単語は、つながって見えます (ブロックごとに行を変えるのは第5章です)。また、タグの境目では、禁則に関係なく折り返すことがあります。
- 字詰め (カーニング)・リガチャは扱いません ([#13](https://github.com/s1f102402091/my-browser/issues/13))。
- `--rtl` を付けると、右から左に書く言語のように、行を右に寄せて描きます (行の中の単語は左から右のままです。ヘブライ文字やアラビア文字を右から左に並べるのは、まだ対応していません)。

| 操作 | スクロールする量 |
| --- | --- |
| ↓ / ↑ キー | 100 ピクセル |
| マウスホイール・タッチパッド | 1 目盛りで 100 ピクセル |
| PageDown / PageUp キー | 1 画面 (前の画面の最後の行が残るよう、1 行少なく) |
| Home / End キー | ページの上端 / 下端まで |

- ページの上端より上、最後の行より下にはスクロールしません。右端の青いスクロールバーが、ページのどこを見ているかを表します (ページが画面に収まるときは出ません)。
- ウィンドウの大きさを変えると、その幅に合わせて折り返し直します。画面のいちばん上に見えていた単語は、折り返し直したあとも同じ高さに見えます。

- 本文は、OS のフォントから HackGen Console NF・Yu Gothic・Meiryo・Noto Sans CJK JP の順に探して描きます (HackGen Console NF は OS には入っていないので、自分で入れたときだけ使います)。どれもなければ、OS の標準のゴシック体 (sans-serif) を使います。
- 太字と斜体は、同じファミリーの太字・斜体のフォントを使います。斜体のフォントがないファミリー (HackGen・Yu Gothic など、日本語のフォントの多く) や、斜体のフォントにない文字は、字形を約 12 度傾けて描きます。太字のフォントがないファミリー (絵文字のフォントなど) は、普通の太さで描きます。
- 本文のフォントにない文字は、Segoe UI Emoji・Noto Emoji (絵文字)、Microsoft YaHei・Noto Sans CJK SC (簡体字)、Segoe UI・Segoe UI Symbol (ヘブライ文字や記号など) の順に探します。WSL では、Windows の Segoe UI Emoji を使えます。Linux の色付きの Noto Color Emoji は、画像か COLR v1 の形式なので、まだ使えません (白黒の Noto Emoji があれば、それで描きます)。
- 絵文字は、フォントの色の情報 (COLR v0) で色付きに描きます。`☀️` のように U+FE0F (絵文字として表示する印) が付いた文字も、絵文字のフォントで描きます。組み合わせの絵文字 (👨‍👩‍👧)・肌の色・国旗は、部品がばらばらに並びます (文字の整形が必要なため)。
- 見つかったのに読めないフォント (壊れている、など) は、警告を出して使わずに、次の候補を使います。
- ウィンドウで開ける URL は 1 つだけです。複数のページを続けて開くときは、`--text` か `--tree` を付けて端末に表示してください。
- Linux (WSL を含む) では、X11 でウィンドウを開きます。Wayland のデスクトップでは XWayland を通して動きます。WSL の Wayland サーバー (WSLg の Weston 9.0.0) が、フォーカスを切り替えたときなどに落ちてしまうためです。
- 環境変数 `MY_BROWSER_CLOSE_AFTER_MS` にミリ秒を指定すると、最初に描いてからその時間が過ぎたところでウィンドウを閉じます (メモリの計測用)。

## 開ける URL

```powershell
mise run run                                        # 既定のページ (assets/default.html)
mise run run -- https://example.org/                # Web ページ (http / https)
mise run run -- file:///C:/Users/me/page.html       # ローカルファイル
mise run run -- "data:text/html,Hello%20world!"     # URL に埋め込んだ内容
mise run run -- view-source:https://example.org/   # HTML のソースをそのまま表示
mise run run -- about:blank                         # 空のページ
mise run run -- --text https://example.org/        # ウィンドウを開かずに端末に表示
mise run run -- --tree https://example.org/        # HTML の木を端末に表示
mise run run -- --rtl https://example.org/         # 行を右に寄せて描く (--text・--tree とは一緒に使えない)
```

- ウィンドウで開くときは、URL が正しくなかったり、ページを読み込めなかったり (接続できない、ファイルがない、など) しても、ブラウザは止まらずに空のページ (`about:blank`) を開きます。理由は端末に表示し、ウィンドウを閉じたあとの終了コードを 1 にします。
- mise は Windows で、空白を含む引数をうまく渡せません。URL の中の空白は `%20` と書いてください (`target\release\my-browser.exe` を直接起動するときは、空白のままでかまいません)。
- data URL の中の `#` はフラグメントの始まりとみなされるので、`&#169;` のような数値の文字参照は `&%23169;` と書いてください (一般的なブラウザと同じ)。
- 安全のため、ローカルファイルはコマンドラインで直接指定したときだけ開けます。リダイレクトでは開けません。ネットワーク上の共有フォルダ (`file://server/share/...`) も開けません。

`--text` を付けて URL を複数指定すると、1 回の起動で順に端末に表示します。同じサーバーへの接続は使い回し、キャッシュできるページは 2 回目からキャッシュから表示します。

```powershell
mise run run -- --text https://example.org/ https://example.org/
# ==> https://example.org/ <==
# (ページの内容)
# ==> https://example.org/ <==
# キャッシュから表示しました (2026-11-29 03:30:00 UTC、4 分 30 秒前に保存)
# (ページの内容)
```

- 見出しとキャッシュの知らせは標準エラー出力に出すので、ページの内容 (標準出力) とは混ざりません。
- キャッシュはメモリの中だけに持ち (合計 4 MiB まで)、ディスクには書きません。ブラウザを閉じると消えます。
- 応答しないサーバーで止まり続けないよう、接続は 1 つのアドレスにつき 10 秒、送受信が止まってからは 30 秒で打ち切ります。名前解決 (DNS) の待ち時間には上限がありません (標準ライブラリに方法がないため)。本文は 32 MiB (圧縮を展開した後の大きさ) までです。

## HTML の木 (第4章)

`--tree` を付けると、ページの HTML から作った木を、本の `print_tree` と同じく字下げして端末に表示します。要素は `<名前 属性="値">`、テキストは `"..."` の形で 1 行ずつ書きます (改行や制御文字は `\n` などに置き換えます)。`view-source:` の URL では、ウィンドウで並べるときと同じく、1 行ごとのテキストと `<br>` を並べた木を表示します。

```powershell
mise run run -- --tree https://example.org/
# <html lang="en">
#   <head>
#     <meta charset="utf-8">
#     ...
#   <body>
#     <p>
#       "This domain is for use in documentation examples ..."
```

木の作り方は本の `HTMLParser` と同じで、次の点だけが違います。

- 閉じタグは、名前の同じ要素まで (間の要素もまとめて) 閉じます。その名前の要素が開いていなければ無視します (本は名前を見ずに、いちばん内側の要素を閉じます)。
- 空白だけのテキストは、`<body>` の中では残します (`<b>a</b> <i>b</i>` の間の空白を表示するため)。`<body>` より前の空白は、本と同じく捨てます。
- タグの名前の末尾の `/` (`<br/>`) は除きます。

練習問題 4-2・4-6 で、閉じタグを省いた要素と、入れ子のずれた書式タグを、HTML の決まりに近い形で扱います。

- `<p>` は、次の `<p>` か、ブロックの要素 (`<div>`・`<ul>`・`<h1>`・`<table>`・`<blockquote>`・`<hr>` など) の開きタグで閉じます (`<p>hello<p>world</p>` は、入れ子ではなく兄弟の 2 つの段落になります)。
- `<li>` は次の `<li>` で、`<dd>`・`<dt>` は次の `<dd>`・`<dt>` で閉じます。リスト (`<ul>`・`<ol>`・`<menu>`) や `<dl>` の内側からは閉じないので、入れ子のリストも作れます。
- どれも、表のセル (`<td>`・`<th>`) や `<button>` などの外の要素は閉じません。
- 書式の要素 (`<b>`・`<i>`・`<a>`・`<em>`・`<strong>` など 14 個) の閉じタグで、その内側に開いていた書式の要素も閉じたときは、閉じタグのあとに開き直します (`<b>Bold <i>both</b> italic</i>` の「italic」は斜体のまま)。開き直すのは 1 つの閉じタグにつき 3 個までです。
- `<p>` の開きタグでは行を変えないので、`<p>` の前のテキストと段落の最初の行はつながります (ブロックごとに並べるのは第5章です)。

HTML をタグとテキストに分ける部分は、練習問題 4-1・4-3・4-4 で、HTML の決まり (WHATWG の字句解析) に近づけました。

- コメント (`<!--` から `-->` まで) は読み飛ばします。中の `<` や `>` でタグを作りません。`<!-->` と `<!--->` は空のコメントです。`<!doctype html>` などの `<!…>` と、`<?…>` も読み飛ばします。
- `<script>` と `<style>` の中は、閉じタグ (`</script>` など) の手前まで、タグとして読まずにテキストとして読みます (どちらも表示はしません)。JavaScript の `if (a < b)` や `"</div>"`、CSS の `div > p` で木が崩れません。
- 引用符で囲んだ属性の値には、空白や `>` も入ります (`<p title="a > b">`)。引用符は値の始まりにあるときだけ数えるので、`<img alt=Don't>` の `'` はふつうの文字です。
- `<` は、あとが英字・`/`・`!`・`?` のときだけタグなどの始まりとし、それ以外 (`a < b` など) はテキストとして表示します。タグの外の `>` も表示します。
- 閉じていないタグ・コメント・引用符があると、そこからページの終わりまでは表示しません (HTML の決まりと同じです)。

## Git フック (lefthook)

| タイミング | 実行内容 |
| --- | --- |
| コミット前 | `cargo fmt --check`・`cargo clippy`・`typos` |
| コミットメッセージ | [commitlint](https://commitlint.js.org/) で [Conventional Commits](https://www.conventionalcommits.org/ja/) 形式か検査 |
| プッシュ前 | `cargo test` |

コミットメッセージの例: `feat(url): URL をスキーム・ホスト・パスに分解する`

## 進捗

### Part 1: Loading Pages

- [x] 1. Downloading Web Pages ([練習問題 #1](https://github.com/s1f102402091/my-browser/issues/1))
- [x] 2. Drawing to the Screen ([練習問題 #16](https://github.com/s1f102402091/my-browser/issues/16))
- [x] 3. Formatting Text ([練習問題 #26](https://github.com/s1f102402091/my-browser/issues/26))

### Part 2: Viewing Documents

- [x] 4. Constructing an HTML Tree
- [ ] 5. Laying Out Pages
- [ ] 6. Applying Author Styles
- [ ] 7. Handling Buttons and Links

### Part 3: Running Applications

- [ ] 8. Sending Information to Servers
- [ ] 9. Running Interactive Scripts
- [ ] 10. Keeping Data Private

### Part 4: Modern Browsers

- [ ] 11. Adding Visual Effects
- [ ] 12. Scheduling Tasks and Threads
- [ ] 13. Animating and Compositing
- [ ] 14. Making Content Accessible
- [ ] 15. Supporting Embedded Content
- [ ] 16. Reusing Previous Computations
