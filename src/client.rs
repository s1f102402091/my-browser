//! HTTP のページの取得を、接続の使い回しとキャッシュ込みで受け持つ (練習問題 1-6・1-8)。
//!
//! 本では、使い回すソケットとキャッシュをモジュールの辞書 (グローバル変数) に入れる。
//! ここでは `Client` にまとめて持たせ、必要な関数に引数で渡す。何がどこに残っているかが
//! コードから見え、テストでも毎回新しい状態から始められる。`Client` を捨てると、
//! 接続は閉じ、キャッシュのメモリも解放される。

use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::mem;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::cache::{self, Cache, CacheInfo};
use crate::http::{self, Headers, HttpError, Response};
use crate::tls::{self, TlsError};
use crate::url::{HttpUrl, Scheme};

/// 接続するまでの待ち時間の上限 (Issue #5)。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 送受信が止まってから待つ時間の上限 (Issue #5)。
const IO_TIMEOUT: Duration = Duration::from_secs(30);

/// 使い回すために取っておく接続の数の上限。
/// 接続先ごとに 1 本までだが、多くのサイトを開いても接続 (と TLS の状態) がたまり続けないようにする。
const MAX_IDLE_CONNECTIONS: usize = 8;

/// 読み書きできるストリーム。HTTP (`TcpStream`) と HTTPS (TLS で包んだもの) で型が違うので、
/// 取っておくときはトレイトオブジェクトにする。
trait Stream: Read + Write {}

impl<T: Read + Write> Stream for T {}

/// 接続。読み込み用のバッファに残ったデータを失わないよう、ストリームを `BufReader` ごと持つ。
type Connection = BufReader<Box<dyn Stream>>;

/// 次のリクエストまで取っておく接続。
struct IdleConnection {
    scheme: Scheme,
    /// 接続先のホスト名。URL より長く取っておくので `String` で持つ。
    host: String,
    port: u16,
    connection: Connection,
}

impl IdleConnection {
    fn is_for(&self, url: &HttpUrl) -> bool {
        self.scheme == url.scheme() && self.host == url.host() && self.port == url.port()
    }
}

/// 前のリクエストで得たもの (使い回す接続とキャッシュ) を、次のリクエストまで持っておく。
pub struct Client {
    idle: Vec<IdleConnection>,
    cache: Cache,
    /// 送受信の待ち時間の上限。テストでは短くする。
    io_timeout: Duration,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            idle: Vec::new(),
            cache: Cache::default(),
            io_timeout: IO_TIMEOUT,
        }
    }
}

/// 取得したレスポンス。
#[derive(Debug)]
pub struct Fetched {
    /// レスポンス。本文は Content-Encoding による圧縮を展開したもの。
    /// キャッシュから取り出したときは、ステータスは 200、ヘッダは空になる。
    pub response: Response,
    /// キャッシュから取り出したなら、保存した時刻など。
    pub cached: Option<CacheInfo>,
}

impl Client {
    /// `url` に GET リクエストを送り、レスポンスを受け取る (リダイレクトはたどらない)。
    ///
    /// キャッシュにあればそれを使い、なければ同じ接続先への接続を使い回して取得する。
    pub fn get(&mut self, url: &HttpUrl) -> Result<Fetched, FetchError> {
        // キャッシュの項目は URL の文字列で探すので、`HttpUrl` から組み立てた文字列を持つ
        let key = url.to_string();
        // 期限は、リクエストを送る前の時点から数える (実際より長く使ってしまわないため)
        let now = Instant::now();
        if let Some(hit) = self.cache.get(&key, now) {
            let body = http::decode_content(hit.codings, hit.body)?;
            return Ok(Fetched {
                response: Response {
                    status: 200,
                    headers: Headers::default(),
                    body,
                    keep_alive: false,
                },
                cached: Some(hit.info),
            });
        }

        let mut response = self.fetch(url)?;
        let codings = http::content_codings(&response.headers)?;
        let lifetime = cache::lifetime(response.status, &response.headers);
        if codings.is_empty() {
            // 圧縮されていない本文はページの表示にも使うので、キャッシュには写しを入れる
            if let Some(lifetime) = lifetime {
                let body = Cow::Borrowed(response.body.as_slice());
                self.cache.put(&key, codings, body, lifetime, now);
            }
        } else {
            // 展開できたものだけをキャッシュに入れる。キャッシュには圧縮されたまま入れる
            let decoded = http::decode_content(&codings, &response.body)?;
            let compressed = mem::replace(&mut response.body, decoded);
            if let Some(lifetime) = lifetime {
                self.cache
                    .put(&key, codings, Cow::Owned(compressed), lifetime, now);
            }
        }
        Ok(Fetched {
            response,
            cached: None,
        })
    }

    /// キャッシュをすべて捨てる。
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "呼び出す操作 (キーやメニュー) は第2章以降で作る (Issue #10)"
        )
    )]
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    /// 1 回だけリクエストを送り、レスポンスを受け取る。使い回せる接続があれば使う。
    fn fetch(&mut self, url: &HttpUrl) -> Result<Response, FetchError> {
        let host = url.host_header();
        if let Some(mut connection) = self.take_idle(url) {
            match http::get(&mut connection, &host, url.path()) {
                // 使っていない接続を、サーバーや途中の機器 (NAT など) が閉じていた。
                // GET は何度送っても同じ結果になるので、新しい接続で 1 回だけ送り直す。
                // 黙って捨てられた接続では応答が来ないまま待たされるので、タイムアウトも含める
                Err(HttpError::NoResponse(_)) => {}
                result => return self.keep_if_reusable(url, connection, result),
            }
        }
        let mut connection = self.connect(url)?;
        let result = http::get(&mut connection, &host, url.path());
        self.keep_if_reusable(url, connection, result)
    }

    /// レスポンスを読み終えた接続を、使い回せるなら取っておく。
    fn keep_if_reusable(
        &mut self,
        url: &HttpUrl,
        connection: Connection,
        result: Result<Response, HttpError>,
    ) -> Result<Response, FetchError> {
        let response = result?;
        // レスポンスの後ろに余分なデータが届いていたら、次のレスポンスとの区切りが
        // 分からなくなるので使い回さない
        if response.keep_alive && connection.buffer().is_empty() {
            if self.idle.len() == MAX_IDLE_CONNECTIONS {
                // 最も長く使っていない接続を閉じる
                self.idle.remove(0);
            }
            self.idle.push(IdleConnection {
                scheme: url.scheme(),
                host: url.host().to_owned(),
                port: url.port(),
                connection,
            });
        }
        Ok(response)
    }

    /// `url` の接続先への、取っておいた接続を取り出す。
    fn take_idle(&mut self, url: &HttpUrl) -> Option<Connection> {
        let index = self.idle.iter().position(|idle| idle.is_for(url))?;
        Some(self.idle.remove(index).connection)
    }

    /// `url` の接続先に新しく接続する。
    fn connect(&self, url: &HttpUrl) -> Result<Connection, FetchError> {
        let tcp = connect_tcp(url.host(), url.port()).map_err(FetchError::Connect)?;
        // 送受信が止まったまま、いつまでも待たないようにする (TLS のハンドシェイクにも効く)
        tcp.set_read_timeout(Some(self.io_timeout))
            .and_then(|()| tcp.set_write_timeout(Some(self.io_timeout)))
            .map_err(FetchError::Connect)?;
        let stream: Box<dyn Stream> = match url.scheme() {
            Scheme::Http => Box::new(tcp),
            Scheme::Https => Box::new(tls::connect(url.host(), tcp)?),
        };
        Ok(BufReader::new(stream))
    }
}

/// TCP で接続する。ホスト名に複数のアドレスがあれば、つながるまで順に試す。
///
/// 名前解決 (DNS) の待ち時間には上限を設けられない (標準ライブラリに方法がない)。
fn connect_tcp(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last_error = None;
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "ホスト名に対応するアドレスが見つからない",
        )
    }))
}

/// HTTP のページの取得に失敗した理由。
#[derive(Debug)]
pub enum FetchError {
    /// サーバーに接続できない (名前解決の失敗を含む)。
    Connect(io::Error),
    /// TLS の接続の失敗。
    Tls(TlsError),
    /// HTTP の送受信の失敗。
    Http(HttpError),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(_) => write!(f, "サーバーに接続できませんでした"),
            Self::Tls(_) => write!(f, "TLS の接続に失敗しました"),
            // HTTP の失敗はそれ自体が説明になっているので、そのまま見せる
            Self::Http(err) => err.fmt(f),
        }
    }
}

impl Error for FetchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Connect(err) => Some(err),
            Self::Tls(err) => Some(err),
            Self::Http(err) => err.source(),
        }
    }
}

impl From<TlsError> for FetchError {
    fn from(err: TlsError) -> Self {
        Self::Tls(err)
    }
}

impl From<HttpError> for FetchError {
    fn from(err: HttpError) -> Self {
        Self::Http(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compression;
    use crate::url::Url;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::thread;

    /// レスポンスを書いた後に、サーバーが接続をどうするか。
    #[derive(Clone, Copy)]
    enum Then {
        /// 同じ接続で次のリクエストを待つ。
        Wait,
        /// 接続を閉じる。
        Close,
        /// 応答しないまま接続を開けておき、次の接続を待つ (途中の機器に接続を捨てられた状態の
        /// 再現と、タイムアウトの確かめ用。レスポンスは書かない)。
        Hang,
    }

    /// テスト用の HTTP サーバーを立てる。届いたリクエストに `responses` から順に応える。
    ///
    /// 戻り値はポート番号と、(何本目の接続か, リクエストの 1 行目) を順に返すスレッド。
    fn serve(responses: Vec<(Vec<u8>, Then)>) -> (u16, thread::JoinHandle<Vec<(usize, String)>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let mut log = Vec::new();
            let mut responses = responses.into_iter().peekable();
            let mut connection = 0;
            // 応答しないまま開けておく接続
            let mut hung = Vec::new();
            while responses.peek().is_some() {
                let (stream, _) = listener.accept().unwrap();
                // ブラウザが接続を使い回さずに新しく接続したとき、テストが止まらないようにする
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                while let Some(request_line) = read_request(&mut reader) {
                    let (response, then) = responses.next().unwrap();
                    log.push((connection, request_line));
                    if let Then::Hang = then {
                        hung.push(reader);
                        break;
                    }
                    reader.get_mut().write_all(&response).unwrap();
                    if matches!(then, Then::Close) || responses.peek().is_none() {
                        break;
                    }
                }
                connection += 1;
            }
            // ブラウザがタイムアウトするまで、応答しない接続を閉じずにおく
            if !hung.is_empty() {
                thread::sleep(Duration::from_secs(1));
            }
            log
        });
        (port, handle)
    }

    /// リクエストを空行まで読み、1 行目を返す。接続が閉じられていたら `None`。
    fn read_request(reader: &mut impl BufRead) -> Option<String> {
        let mut first = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line == "\r\n" {
                return first;
            }
            first.get_or_insert_with(|| line.trim_end().to_owned());
        }
    }

    fn ok(body: &str, extra_headers: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{extra_headers}\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn http_url(port: u16, path: &str) -> HttpUrl {
        HttpUrl::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap()
    }

    fn body(fetched: &Fetched) -> &str {
        std::str::from_utf8(&fetched.response.body).unwrap()
    }

    #[test]
    fn reuses_connection() {
        let (port, server) = serve(vec![
            (ok("first", "Cache-Control: no-store\r\n"), Then::Wait),
            (ok("second", "Cache-Control: no-store\r\n"), Then::Wait),
        ]);
        let mut client = Client::default();
        assert_eq!(body(&client.get(&http_url(port, "/a")).unwrap()), "first");
        assert_eq!(body(&client.get(&http_url(port, "/b")).unwrap()), "second");
        assert_eq!(
            server.join().unwrap(),
            [
                (0, "GET /a HTTP/1.1".to_owned()),
                (0, "GET /b HTTP/1.1".to_owned())
            ]
        );
    }

    #[test]
    fn does_not_reuse_closed_connection() {
        let (port, server) = serve(vec![
            (ok("first", "Connection: close\r\n"), Then::Close),
            (ok("second", ""), Then::Close),
        ]);
        let mut client = Client::default();
        client.get(&http_url(port, "/a")).unwrap();
        client.get(&http_url(port, "/b")).unwrap();
        let connections: Vec<_> = server.join().unwrap().into_iter().map(|(c, _)| c).collect();
        assert_eq!(connections, [0, 1]);
    }

    #[test]
    fn retries_when_server_closed_idle_connection() {
        // keep-alive と言いながら、サーバーが黙って接続を閉じる
        let (port, server) = serve(vec![
            (ok("first", ""), Then::Close),
            (ok("second", ""), Then::Close),
        ]);
        let mut client = Client::default();
        client.get(&http_url(port, "/a")).unwrap();
        let second = client.get(&http_url(port, "/b")).unwrap();
        assert_eq!(body(&second), "second");
        assert_eq!(
            server.join().unwrap(),
            [
                (0, "GET /a HTTP/1.1".to_owned()),
                (1, "GET /b HTTP/1.1".to_owned())
            ]
        );
    }

    #[test]
    fn gives_up_when_server_does_not_respond() {
        let (port, _server) = serve(vec![(Vec::new(), Then::Hang)]);
        let mut client = Client {
            io_timeout: Duration::from_millis(100),
            ..Client::default()
        };
        let err = client.get(&http_url(port, "/")).unwrap_err();
        assert!(
            matches!(&err, FetchError::Http(HttpError::NoResponse(err)) if is_timeout(err)),
            "{err:?}"
        );
    }

    #[test]
    fn retries_when_idle_connection_was_silently_dropped() {
        // 2 回目のリクエストに、使い回した接続では応答しない (途中の機器に接続を捨てられた状態)
        let (port, server) = serve(vec![
            (ok("first", ""), Then::Wait),
            (Vec::new(), Then::Hang),
            (ok("second", ""), Then::Wait),
        ]);
        let mut client = Client {
            io_timeout: Duration::from_millis(100),
            ..Client::default()
        };
        client.get(&http_url(port, "/a")).unwrap();
        assert_eq!(body(&client.get(&http_url(port, "/b")).unwrap()), "second");
        assert_eq!(
            server.join().unwrap(),
            [
                (0, "GET /a HTTP/1.1".to_owned()),
                (0, "GET /b HTTP/1.1".to_owned()),
                (1, "GET /b HTTP/1.1".to_owned())
            ]
        );
    }

    /// 待ち時間の上限を超えたことによる失敗か (Windows では `TimedOut`、Unix では `WouldBlock`)。
    fn is_timeout(err: &io::Error) -> bool {
        matches!(
            err.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        )
    }

    #[test]
    fn serves_second_request_from_cache() {
        let (port, server) = serve(vec![(
            ok("cached", "Cache-Control: max-age=60\r\n"),
            Then::Wait,
        )]);
        let mut client = Client::default();
        let first = client.get(&http_url(port, "/")).unwrap();
        assert!(first.cached.is_none());
        let second = client.get(&http_url(port, "/")).unwrap();
        assert_eq!(body(&second), "cached");
        assert!(second.cached.is_some());
        // サーバーに届いたリクエストは 1 回だけ
        assert_eq!(server.join().unwrap().len(), 1);

        client.clear_cache();
        assert!(
            client
                .cache
                .get(&http_url(port, "/").to_string(), Instant::now())
                .is_none()
        );
    }

    #[test]
    fn does_not_cache_no_store() {
        let (port, server) = serve(vec![
            (ok("first", "Cache-Control: no-store\r\n"), Then::Wait),
            (ok("second", "Cache-Control: no-store\r\n"), Then::Wait),
        ]);
        let mut client = Client::default();
        client.get(&http_url(port, "/")).unwrap();
        let second = client.get(&http_url(port, "/")).unwrap();
        assert_eq!(body(&second), "second");
        assert!(second.cached.is_none());
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn decodes_gzip_and_caches_it_compressed() {
        let gzipped = compression::gzip("<p>圧縮</p>".as_bytes());
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
            gzipped.len()
        )
        .into_bytes();
        response.extend_from_slice(&gzipped);
        let (port, server) = serve(vec![(response, Then::Wait)]);
        let mut client = Client::default();

        assert_eq!(
            body(&client.get(&http_url(port, "/")).unwrap()),
            "<p>圧縮</p>"
        );
        // キャッシュには圧縮されたまま入っている
        let key = http_url(port, "/").to_string();
        assert_eq!(
            client.cache.get(&key, Instant::now()).unwrap().body,
            gzipped
        );
        // キャッシュから取り出すときも展開する
        assert_eq!(
            body(&client.get(&http_url(port, "/")).unwrap()),
            "<p>圧縮</p>"
        );
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn does_not_cache_broken_gzip() {
        let (port, server) = serve(vec![
            (ok("not gzip", "Content-Encoding: gzip\r\n"), Then::Wait),
            (ok("ok", ""), Then::Wait),
        ]);
        let mut client = Client::default();
        assert!(matches!(
            client.get(&http_url(port, "/")),
            Err(FetchError::Http(HttpError::Decode(_)))
        ));
        assert_eq!(body(&client.get(&http_url(port, "/")).unwrap()), "ok");
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn url_request_uses_cache_after_redirect() {
        // 1 回目: /old → /new (200 をキャッシュ)。2 回目: /old → キャッシュの /new
        let (port, server) = serve(vec![
            (
                b"HTTP/1.1 301 Moved\r\nLocation: /new\r\nContent-Length: 0\r\n\r\n".to_vec(),
                Then::Wait,
            ),
            (ok("new page", ""), Then::Wait),
            (
                b"HTTP/1.1 301 Moved\r\nLocation: /new\r\nContent-Length: 0\r\n\r\n".to_vec(),
                Then::Wait,
            ),
        ]);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/old")).unwrap();
        let mut client = Client::default();
        let first = url.request(&mut client).unwrap();
        assert_eq!(first.body, "new page");
        assert!(first.cached.is_none());
        let second = url.request(&mut client).unwrap();
        assert_eq!(second.body, "new page");
        assert!(second.cached.is_some());
        let paths: Vec<_> = server.join().unwrap().into_iter().map(|(_, r)| r).collect();
        assert_eq!(
            paths,
            [
                "GET /old HTTP/1.1",
                "GET /new HTTP/1.1",
                "GET /old HTTP/1.1"
            ]
        );
    }
}
