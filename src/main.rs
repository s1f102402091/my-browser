//! 自作ブラウザのエントリポイント。
//!
//! 「Web Browser Engineering」の章を進めるごとに機能を追加していく。
//! 第2章から、ページをウィンドウに描く。`--text` を付けると、第1章と同じく端末に表示する。
//! `--tree` を付けると、ページの HTML の木を端末に表示する (第4章)。
//! `--rtl` を付けると、行を右に寄せて描く (練習問題 2-7)。

mod browser;
mod cache;
mod canvas;
mod client;
mod compression;
mod datetime;
mod entity;
mod file;
mod font;
mod html;
mod http;
mod layout;
mod lex;
mod percent;
mod terminal;
mod tls;
mod url;

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::process::ExitCode;
use std::time::Duration;

use browser::Browser;
use client::Client;
use layout::Direction;
use terminal::Output;
use url::Url;

/// 端末に表示するときに付けるオプション。
const TEXT_OPTION: &str = "--text";

/// HTML の木を端末に表示するときに付けるオプション (第4章)。
const TREE_OPTION: &str = "--tree";

/// 行を右に寄せて描くときに付けるオプション (練習問題 2-7)。
const RTL_OPTION: &str = "--rtl";

/// 最初に描いてからウィンドウを閉じるまでの時間 (ミリ秒) を指定する環境変数。
/// `mise run mem` でメモリを測るときに使う。
const CLOSE_AFTER_ENV: &str = "MY_BROWSER_CLOSE_AFTER_MS";

fn main() -> ExitCode {
    // `env::args()` は Unicode として不正な引数で panic するので、`args_os()` で受け取る。
    // 引数の数で動きを変えるので、`Vec` に集める
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    match parse_args(&args) {
        Ok(Mode::Terminal { output, urls }) => print_pages(urls, output),
        Ok(Mode::Window { url, direction }) => open_window(url, direction),
        Err(err) => exit_code(Err(err.into())),
    }
}

/// コマンドラインで指定された動き方。
#[derive(Debug, PartialEq)]
enum Mode<'a> {
    /// ページを端末に表示する (`--text` か `--tree` の後に URL をいくつでも)。
    Terminal {
        output: Output,
        urls: &'a [OsString],
    },
    /// ページをウィンドウに描く (URL は 1 つまで。省略すると既定のページ)。
    Window {
        url: Option<&'a OsString>,
        direction: Direction,
    },
}

/// コマンドラインの引数を読む。
///
/// `--text` と `--tree` は最初に置き、どちらか 1 つだけを使う。`--rtl` はウィンドウで描くときだけ
/// 使え、URL の前後どちらに置いてもよい。
fn parse_args(args: &[OsString]) -> Result<Mode<'_>, ArgsError> {
    let has_rtl = args.iter().any(|arg| arg == RTL_OPTION);
    let mut terminal = args.iter().enumerate().filter_map(|(i, arg)| {
        if arg == TEXT_OPTION {
            Some((i, TEXT_OPTION, Output::Text))
        } else if arg == TREE_OPTION {
            Some((i, TREE_OPTION, Output::Tree))
        } else {
            None
        }
    });
    match (terminal.next(), terminal.next()) {
        (Some(_), Some(_)) => return Err(ArgsError::TooManyOutputs),
        (Some((_, option, _)), None) if has_rtl => return Err(ArgsError::RtlInTerminal(option)),
        (Some((0, _, output)), None) => {
            return Ok(Mode::Terminal {
                output,
                urls: &args[1..],
            });
        }
        (Some((_, option, _)), None) => return Err(ArgsError::NotFirst(option)),
        (None, _) => {}
    }
    let direction = if has_rtl {
        Direction::Rtl
    } else {
        Direction::Ltr
    };
    let mut urls = args.iter().filter(|arg| *arg != RTL_OPTION);
    match (urls.next(), urls.next()) {
        (url, None) => Ok(Mode::Window { url, direction }),
        _ => Err(ArgsError::TooManyUrls),
    }
}

/// コマンドラインの引数が正しくない理由。
#[derive(Debug, PartialEq, Eq)]
enum ArgsError {
    /// `--rtl` と、端末に表示するオプション (`--text` か `--tree`) を一緒に指定した。
    RtlInTerminal(&'static str),
    /// 端末に表示するオプションを、最初以外に置いた。
    NotFirst(&'static str),
    /// `--text` と `--tree` を一緒に (または同じものを 2 回) 指定した。
    TooManyOutputs,
    /// ウィンドウで開く URL を 2 つ以上指定した。
    TooManyUrls,
}

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RtlInTerminal(option) => write!(
                f,
                "{RTL_OPTION} はウィンドウで描くときだけ使えます ({option} とは一緒に指定できません)"
            ),
            Self::NotFirst(option) => write!(f, "{option} は最初に指定してください"),
            Self::TooManyOutputs => write!(
                f,
                "{TEXT_OPTION} と {TREE_OPTION} は、どちらか 1 つだけを指定してください"
            ),
            Self::TooManyUrls => write!(
                f,
                "ウィンドウで開ける URL は 1 つだけです \
                 (複数のページを続けて端末に表示するときは {TEXT_OPTION} を付けてください)"
            ),
        }
    }
}

impl Error for ArgsError {}

/// 読み込みの結果を終了コードにする。失敗していればエラーを表示する。
fn exit_code(result: Result<(), Box<dyn Error>>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            terminal::report(err.as_ref());
            ExitCode::FAILURE
        }
    }
}

/// ページをウィンドウに描く (第2章。本の `Browser().load(URL(sys.argv[1]))`)。
///
/// URL が不正なときや、ページを読み込めなかったときも、ブラウザは止めずに空のページ
/// (`about:blank`) を開く (練習問題 2-6)。理由は端末に出し、ウィンドウを閉じたあとの
/// 終了コードを失敗にする。
fn open_window(url: Option<&OsString>, direction: Direction) -> ExitCode {
    match show_page(url, direction) {
        Ok(true) => ExitCode::SUCCESS,
        // 読み込めなかった理由は、ウィンドウを開く前に表示してある
        Ok(false) => ExitCode::FAILURE,
        Err(err) => exit_code(Err(err)),
    }
}

/// ウィンドウを開き、閉じられるまで表示する。ページを読み込めたかを返す。
///
/// `Err` になるのは、フォントを読めないなど、ブラウザ自体が動けないときだけ。
fn show_page(url: Option<&OsString>, direction: Direction) -> Result<bool, Box<dyn Error>> {
    // URL の誤りは、ブラウザを作る (フォントを読む) 前に知らせる。
    // フォントを読めずに止まるときも、URL の誤りが分かるように
    let url = match url {
        Some(arg) => parse(arg)
            .inspect_err(|err| report_load_error(err.as_ref()))
            .ok(),
        // URL を指定しなければ既定のページを開く (練習問題 1-2)
        None => Some(Url::default_page()),
    };
    let mut browser = Browser::new(direction)?;
    let loaded = match url {
        Some(url) => browser
            .load(&url)
            .inspect_err(|err| report_load_error(err))
            .is_ok(),
        None => false,
    };
    if !loaded {
        browser.load(&Url::blank())?;
    }
    browser.run(close_after())?;
    Ok(loaded)
}

/// ページを開けなかった理由を表示し、代わりに空のページを開くことを知らせる (練習問題 2-6)。
fn report_load_error(err: &dyn Error) {
    terminal::report(err);
    eprintln!("空のページ (about:blank) を開きます");
}

/// 環境変数で指定された、ウィンドウを閉じるまでの時間。
///
/// 値が読めないときは警告を出して無視する (閉じないまま計測が止まっても気づけるように)。
fn close_after() -> Option<Duration> {
    let value = env::var_os(CLOSE_AFTER_ENV)?;
    let duration = value.to_str().and_then(parse_millis);
    if duration.is_none() {
        eprintln!(
            "警告: {CLOSE_AFTER_ENV} はミリ秒の数で指定してください (無視します): {}",
            terminal::for_terminal(&value.to_string_lossy())
        );
    }
    duration
}

/// ミリ秒の数 (例: `1000`) を時間にする。
fn parse_millis(value: &str) -> Option<Duration> {
    value.trim().parse().ok().map(Duration::from_millis)
}

/// ページを端末に表示する (第1章の動き。`--tree` なら第4章の木)。URL を複数指定すると、順に
/// 表示する。
fn print_pages(args: &[OsString], output: Output) -> ExitCode {
    // 接続とキャッシュは、続けて開くページの間で使い回す (練習問題 1-6・1-8)
    let mut client = Client::default();

    if args.is_empty() {
        return exit_code(print_page(&Url::default_page(), &mut client, output));
    }
    let mut all_loaded = true;
    for arg in args {
        // 複数のページを続けて開くときは、どの URL のページかを見出しで示す
        if args.len() > 1 {
            eprintln!("==> {} <==", terminal::for_terminal(&arg.to_string_lossy()));
        }
        // 1 つのページを開けなくても、残りのページは開く
        let result = parse(arg).and_then(|url| print_page(&url, &mut client, output));
        all_loaded &= exit_code(result) == ExitCode::SUCCESS;
    }
    if all_loaded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// コマンドラインの引数を URL として解析する。
fn parse(arg: &OsStr) -> Result<Url, Box<dyn Error>> {
    let arg = arg.to_str().ok_or("URL を文字列として解釈できません")?;
    Ok(Url::parse(arg)?)
}

/// ページを取得して端末に表示する。
fn print_page(url: &Url, client: &mut Client, output: Output) -> Result<(), Box<dyn Error>> {
    let page = url.request(client)?;
    if let Some(info) = &page.cached {
        eprintln!("{}", terminal::cache_note(info));
    }
    match terminal::print_page(&page.body, url.is_view_source(), output) {
        // 出力先のパイプが先に閉じられた (`| Select-Object -First 1` など) だけなら、
        // ページの読み込み自体は成功しているので正常終了とする
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn reads_command_line_modes() {
        let url = OsString::from("https://example.org/");
        let window = |url, direction| Ok(Mode::Window { url, direction });
        assert_eq!(parse_args(&[]), window(None, Direction::Ltr));
        assert_eq!(
            parse_args(&args(&["https://example.org/"])),
            window(Some(&url), Direction::Ltr)
        );
        // --rtl は URL の前後どちらでもよい
        for list in [
            ["--rtl", "https://example.org/"],
            ["https://example.org/", "--rtl"],
        ] {
            assert_eq!(parse_args(&args(&list)), window(Some(&url), Direction::Rtl));
        }
        assert_eq!(parse_args(&args(&["--rtl"])), window(None, Direction::Rtl));
        for (option, output) in [("--text", Output::Text), ("--tree", Output::Tree)] {
            let list = args(&[option, "a", "b"]);
            assert_eq!(
                parse_args(&list),
                Ok(Mode::Terminal {
                    output,
                    urls: &list[1..]
                })
            );
        }
    }

    #[test]
    fn rejects_invalid_command_lines() {
        // --rtl は端末に表示するときには使えない
        for list in [
            &["--text", "--rtl", "a"][..],
            &["--rtl", "--text", "a"],
            &["a", "--text", "--rtl"],
        ] {
            assert_eq!(
                parse_args(&args(list)),
                Err(ArgsError::RtlInTerminal("--text"))
            );
        }
        assert_eq!(
            parse_args(&args(&["--tree", "--rtl"])),
            Err(ArgsError::RtlInTerminal("--tree"))
        );
        // --text と --tree は最初に置く
        assert_eq!(
            parse_args(&args(&["a", "--text"])),
            Err(ArgsError::NotFirst("--text"))
        );
        assert_eq!(
            parse_args(&args(&["a", "--tree"])),
            Err(ArgsError::NotFirst("--tree"))
        );
        // --text と --tree は、どちらか 1 つだけ
        for list in [&["--text", "--tree", "a"], &["--tree", "a", "--tree"]] {
            assert_eq!(parse_args(&args(list)), Err(ArgsError::TooManyOutputs));
        }
        // ウィンドウで開ける URL は 1 つだけ
        assert_eq!(
            parse_args(&args(&["a", "--rtl", "b"])),
            Err(ArgsError::TooManyUrls)
        );
    }

    #[test]
    fn parses_milliseconds() {
        assert_eq!(parse_millis("1000"), Some(Duration::from_secs(1)));
        assert_eq!(parse_millis(" 250 "), Some(Duration::from_millis(250)));
        assert_eq!(parse_millis("1s"), None);
        assert_eq!(parse_millis("-1"), None);
    }
}
