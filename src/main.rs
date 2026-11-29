//! 自作ブラウザのエントリポイント。
//!
//! 「Web Browser Engineering」の章を進めるごとに機能を追加していく。
//! 第2章から、ページをウィンドウに描く。`--text` を付けると、第1章と同じく端末に表示する。

mod browser;
mod cache;
mod canvas;
mod client;
mod compression;
mod datetime;
mod entity;
mod file;
mod font;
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
use std::io;
use std::process::ExitCode;
use std::time::Duration;

use browser::Browser;
use client::Client;
use url::Url;

/// 端末に表示するときに付けるオプション。
const TEXT_OPTION: &str = "--text";

/// 最初に描いてからウィンドウを閉じるまでの時間 (ミリ秒) を指定する環境変数。
/// `mise run mem` でメモリを測るときに使う。
const CLOSE_AFTER_ENV: &str = "MY_BROWSER_CLOSE_AFTER_MS";

fn main() -> ExitCode {
    // `env::args()` は Unicode として不正な引数で panic するので、`args_os()` で受け取る。
    // 引数の数で動きを変えるので、`Vec` に集める
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    match args.split_first() {
        Some((first, urls)) if first == TEXT_OPTION => print_pages(urls),
        _ => exit_code(open_window(&args)),
    }
}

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
fn open_window(args: &[OsString]) -> Result<(), Box<dyn Error>> {
    let url = match args {
        // URL を指定しなければ既定のページを開く (練習問題 1-2)
        [] => Url::default_page(),
        [arg] => parse(arg)?,
        _ => {
            return Err(format!(
                "ウィンドウで開ける URL は 1 つだけです \
                 (複数のページを続けて端末に表示するときは {TEXT_OPTION} を付けてください)"
            )
            .into());
        }
    };
    let mut browser = Browser::new()?;
    browser.load(&url)?;
    browser.run(close_after())?;
    Ok(())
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

/// ページを端末に表示する (第1章の動き)。URL を複数指定すると、順に表示する。
fn print_pages(args: &[OsString]) -> ExitCode {
    // 接続とキャッシュは、続けて開くページの間で使い回す (練習問題 1-6・1-8)
    let mut client = Client::default();

    if args.is_empty() {
        return exit_code(print_page(&Url::default_page(), &mut client));
    }
    let mut all_loaded = true;
    for arg in args {
        // 複数のページを続けて開くときは、どの URL のページかを見出しで示す
        if args.len() > 1 {
            eprintln!("==> {} <==", terminal::for_terminal(&arg.to_string_lossy()));
        }
        // 1 つのページを開けなくても、残りのページは開く
        let result = parse(arg).and_then(|url| print_page(&url, &mut client));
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
fn print_page(url: &Url, client: &mut Client) -> Result<(), Box<dyn Error>> {
    let page = url.request(client)?;
    if let Some(info) = &page.cached {
        eprintln!("{}", terminal::cache_note(info));
    }
    match terminal::print_page(&page.body, url.is_view_source()) {
        // 出力先のパイプが先に閉じられた (`| Select-Object -First 1` など) だけなら、
        // ページの読み込み自体は成功しているので正常終了とする
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_milliseconds() {
        assert_eq!(parse_millis("1000"), Some(Duration::from_secs(1)));
        assert_eq!(parse_millis(" 250 "), Some(Duration::from_millis(250)));
        assert_eq!(parse_millis("1s"), None);
        assert_eq!(parse_millis("-1"), None);
    }
}
