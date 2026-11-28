//! HTTP/1.1 のメッセージの読み書き (本の `URL.request` のうち、ソケットに書いて読む部分)。
//!
//! 接続先の決定や TLS、接続の使い回しは扱わない (`client` モジュールが受け持つ)。
//! 渡されたストリームにリクエストを書き、レスポンスを読むことだけを受け持つ。

use std::error::Error;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};

use crate::compression::{Coding, Decoder};

/// User-Agent ヘッダの値 (例: `my-browser/0.1.0`)。バージョンは Cargo.toml から埋め込む。
///
/// OS や CPU の種類は含めない。ブラウザの指紋 (利用者を見分ける手がかり) になる情報を
/// 増やさないため (Chrome の User-Agent Reduction と同じ考え方)。
const USER_AGENT: &str = concat!("my-browser/", env!("CARGO_PKG_VERSION"));

/// ステータス行とヘッダの合計サイズの上限 (チャンクのサイズ行とトレーラーにも使う)。
/// 改行を送ってこないサーバーなどに、際限なくメモリを使わせないため。
const MAX_HEADER_BYTES: u64 = 64 * 1024;

/// 本文の大きさの上限 (Issue #5)。圧縮を展開した後の大きさにも使う。
/// 際限なくデータを送ってくるサーバーや圧縮爆弾に、メモリを使い切らせないため。
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// サーバーから受け取ったレスポンス。
#[derive(Debug)]
pub struct Response {
    /// ステータスコード (例: 200, 404)。
    pub status: u16,
    pub headers: Headers,
    /// 転送のための符号化 (チャンク転送など) を戻したあとの本文。
    /// Content-Encoding による圧縮は、まだ戻していない (`decode_content` で戻す)。
    pub body: Vec<u8>,
    /// 読み終えた後も、同じ接続で次のリクエストを送れるか (練習問題 1-6)。
    pub keep_alive: bool,
}

/// レスポンスヘッダ。
///
/// 本では辞書 (`dict`) に入れるが、1 つのレスポンスのヘッダは多くても数十個なので、
/// `HashMap` ではなく `Vec` に入れて先頭から探す。ハッシュ表のための領域を使わずに済む。
#[derive(Debug, Default)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    /// 名前でヘッダの値を探す。名前の大文字・小文字は区別しない。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// ヘッダを加え、値を入れた要素の位置を返す。名前は小文字にそろえる (本の `casefold()` に相当)。
    ///
    /// 同じ名前のヘッダが既にあれば、値を `, ` でつないで 1 つにまとめる (RFC 9110 5.3 節)。
    /// `Set-Cookie` だけはまとめると意味が変わるので、クッキーを扱う章で見直す。
    fn append(&mut self, name: &str, value: &str) -> usize {
        match self
            .0
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            Some(index) => {
                let existing = &mut self.0[index].1;
                existing.push_str(", ");
                existing.push_str(value);
                index
            }
            None => {
                // 行バッファは次の行の読み込みで上書きするので、借用ではなく String として持つ
                self.0.push((name.to_ascii_lowercase(), value.to_owned()));
                self.0.len() - 1
            }
        }
    }

    /// テスト用に、名前と値の組からヘッダを作る。
    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let mut headers = Self::default();
        for (name, value) in pairs {
            headers.append(name, value);
        }
        headers
    }

    /// 折り返された行 (obs-fold) の続きを、`index` の位置のヘッダの値に空白 1 つでつなぐ。
    fn continue_value(&mut self, index: usize, continuation: &str) {
        if !continuation.is_empty() {
            let value = &mut self.0[index].1;
            value.push(' ');
            value.push_str(continuation);
        }
    }
}

/// GET リクエストを送り、レスポンスを読む。
///
/// `conn` は接続を `BufReader` で包んだもの。keep-alive で接続を使い回すとき、
/// 読み込み用のバッファも一緒に持ち越せるよう、`BufReader` ごと受け取る。
/// `host` は Host ヘッダの値 (既定以外のポートなら `host:port`)、
/// `path` はリクエストするパスとクエリ (例: `/search?q=rust`)。
pub fn get<S: Read + Write>(
    conn: &mut BufReader<S>,
    host: &str,
    path: &str,
) -> Result<Response, HttpError> {
    let stream = conn.get_mut();
    let sent = stream
        .write_all(request_text(host, path).as_bytes())
        .and_then(|()| stream.flush());
    // レスポンスを 1 バイトも受け取る前の失敗は `NoResponse` として区別する。
    // 使い回した接続をサーバーが閉じていたときに、送り直してよいか判断するため
    sent.map_err(HttpError::NoResponse)?;
    match conn.fill_buf() {
        Ok([]) => {
            return Err(HttpError::NoResponse(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "レスポンスを受け取る前に接続が閉じられた",
            )));
        }
        Ok(_) => {}
        Err(err) => return Err(HttpError::NoResponse(err)),
    }
    read_response(conn)
}

/// GET リクエストの文字列を組み立てる。
fn request_text(host: &str, path: &str) -> String {
    // 送るヘッダの一覧。ヘッダを増やすときはここに足す (練習問題 1-1)
    let headers = [
        ("Host", host),
        // 同じ接続で次のリクエストも送る (練習問題 1-6)。HTTP/1.1 の既定の動作だが、明示する
        ("Connection", "keep-alive"),
        ("User-Agent", USER_AGENT),
        // gzip で圧縮して送ってもらう (練習問題 1-9)。deflate も展開できるが、
        // サーバーによって形式 (zlib のヘッダの有無) が揺れるので、頼むのは gzip だけにする
        ("Accept-Encoding", "gzip"),
    ];
    let mut request = format!("GET {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    request
}

/// レスポンスを読む。
fn read_response(reader: &mut impl BufRead) -> Result<Response, HttpError> {
    // 各行の読み込みで同じバッファを使い回す
    let mut line = Vec::new();
    let mut budget = MAX_HEADER_BYTES;

    let (status_line, headers) = loop {
        // 使い回した接続では、前のレスポンスの後ろに余分な改行が届いていることがあるので、
        // ステータス行の前の空行は読み飛ばす (上限 `budget` の中で)
        loop {
            read_line(reader, &mut line, &mut budget, "ステータス行")?;
            if !line.is_empty() {
                break;
            }
        }
        let status_line = parse_status_line(&String::from_utf8_lossy(&line))?;
        // 101 の後ろは HTTP ではない別のプロトコルになる。`Upgrade` を送っていないのに
        // 切り替えられたら、続きを HTTP として読んでも意味がない
        if status_line.status == 101 {
            return Err(HttpError::MalformedResponse(
                "要求していないプロトコルの切り替え (101)".to_owned(),
            ));
        }
        let headers = read_headers(reader, &mut line, &mut budget, "ヘッダ")?;
        // 1xx (103 Early Hints など) は途中経過の知らせなので読み飛ばし、
        // 最終的なレスポンスを待つ (RFC 9110 15.2 節)。
        // 上限 `budget` は共有しているので、1xx を送り続けられても止まる
        if !(100..200).contains(&status_line.status) {
            break (status_line, headers);
        }
    };

    let (body, framed) = read_body(reader, status_line.status, &headers)?;
    // 接続を使い回せるのは、本文の終わりが接続を閉じなくても分かり、サーバーが閉じると
    // 言っていないときだけ。HTTP/1.0 は既定で閉じるので使い回さない (RFC 9112 9.3 節)
    let keep_alive =
        status_line.is_http11 && framed && !has_token(headers.get("connection"), "close");
    Ok(Response {
        status: status_line.status,
        headers,
        body,
        keep_alive,
    })
}

/// ステータス行のうち、使う部分。
struct StatusLine {
    /// ステータスコード (例: 200)。
    status: u16,
    /// HTTP/1.1 のレスポンスか (HTTP/1.0 では接続を使い回さない)。
    is_http11: bool,
}

/// ステータス行 (例: `HTTP/1.1 200 OK`) を解析する。
///
/// 本では `version, status, explanation` に分けるが、説明の部分 (`OK`) は使わない。
fn parse_status_line(line: &str) -> Result<StatusLine, HttpError> {
    let mut parts = line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let status = parts.next().unwrap_or_default();
    let is_valid = version.starts_with("HTTP/")
        && status.len() == 3
        && status.bytes().all(|b| b.is_ascii_digit());
    if !is_valid {
        return Err(HttpError::MalformedResponse(format!(
            "ステータス行が不正: {line}"
        )));
    }
    Ok(StatusLine {
        status: status.parse().expect("3 桁の数字は u16 に収まる"),
        is_http11: version == "HTTP/1.1",
    })
}

/// `, ` で区切られたヘッダの値 (例: `keep-alive, close`) に `token` が含まれるか
/// (大文字・小文字は区別しない)。
fn has_token(value: Option<&str>, token: &str) -> bool {
    value.is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(token))
    })
}

/// 空行までのヘッダ行を読む。`what` はエラーメッセージに使う名前 (ヘッダかトレーラーか)。
fn read_headers(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    budget: &mut u64,
    what: &str,
) -> Result<Headers, HttpError> {
    let mut headers = Headers::default();
    // 直前に読んだヘッダの位置 (折り返された行をつなぐため)
    let mut last = None;
    loop {
        read_line(reader, line, budget, what)?;
        if line.is_empty() {
            return Ok(headers);
        }
        let header_line = String::from_utf8_lossy(line);
        // 空白で始まる行は、前の行の値の続き (今は廃止された折り返し「obs-fold」)。
        // ブラウザは空白に置き換えて受け付けなければならない (RFC 9112 5.2 節)
        if header_line.starts_with([' ', '\t']) {
            let index = last.ok_or_else(|| {
                HttpError::MalformedResponse(format!("最初の{what}行が空白で始まっている"))
            })?;
            headers.continue_value(index, header_line.trim());
            continue;
        }
        let (name, value) = header_line.split_once(':').ok_or_else(|| {
            HttpError::MalformedResponse(format!("{what}行に `:` がない: {header_line}"))
        })?;
        last = Some(headers.append(name.trim(), value.trim()));
    }
}

/// ヘッダに従って本文を読む (本文の長さの決め方は RFC 9112 6.3 節)。
///
/// 戻り値の `bool` は、接続を閉じなくても本文の終わりが分かったか (接続を使い回せるか)。
fn read_body(
    reader: &mut impl BufRead,
    status: u16,
    headers: &Headers,
) -> Result<(Vec<u8>, bool), HttpError> {
    // 204 No Content と 304 Not Modified には本文がない
    if status == 204 || status == 304 {
        return Ok((Vec::new(), true));
    }

    let mut body = Vec::new();
    // Transfer-Encoding は Content-Length より優先する
    if let Some(value) = headers.get("transfer-encoding") {
        let codings = parse_transfer_codings(value)?;
        // 最後がチャンク転送でなければ、接続が閉じるまでが本文 (RFC 9112 6.3 節の 4)
        let framed = if codings.chunked {
            read_chunked(reader, &mut body)?;
            true
        } else {
            read_to_close(reader, &mut body)?;
            false
        };
        // 圧縮は、かけた順の逆に戻す (`gzip, chunked` なら、チャンクをつないでから gzip を展開する)
        for &coding in codings.compressions.iter().rev() {
            body = decode(coding, &body)?;
        }
        return Ok((body, framed));
    }
    if let Some(value) = headers.get("content-length") {
        let length = parse_content_length(value)?;
        if length > MAX_BODY_BYTES as u64 {
            return Err(HttpError::BodyTooLarge);
        }
        // 申告された長さで先に領域を確保しない。巨大な値を申告されても、
        // 実際に届いた分だけ伸ばしていけばメモリを使い切らない
        read_limited(&mut reader.by_ref().take(length), &mut body, HttpError::Io)?;
        if (body.len() as u64) < length {
            return Err(HttpError::MalformedResponse(
                "本文の途中で接続が切れた".to_owned(),
            ));
        }
        return Ok((body, true));
    }
    // 長さの情報がなければ、接続が閉じるまでが本文
    read_to_close(reader, &mut body)?;
    Ok((body, false))
}

/// 接続が閉じるまでを本文として `body` に読む。
fn read_to_close(reader: &mut impl BufRead, body: &mut Vec<u8>) -> Result<(), HttpError> {
    read_limited(reader, body, HttpError::Io)
}

/// `reader` を最後まで読み、`out` に書き足す。`out` が本文の上限を超えそうになったら、
/// その時点で打ち切ってエラーにする。読むときの失敗は `io_error` で `HttpError` にする。
///
/// `read_to_end` は、領域がいっぱいになると (続きがあるか分からなくても) 容量を倍に伸ばすので、
/// 上限ちょうどの大きさを読むだけで上限の 2 倍を確保することがある。ここでは、容量も上限を
/// 超えないように伸ばす。
fn read_limited(
    reader: &mut impl Read,
    out: &mut Vec<u8>,
    io_error: fn(io::Error) -> HttpError,
) -> Result<(), HttpError> {
    let mut chunk = [0; 8 * 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(io_error(err)),
        };
        // 呼び出し元は上限以下の `out` を渡すので、引き算で桁あふれしない
        if read > MAX_BODY_BYTES - out.len() {
            return Err(HttpError::BodyTooLarge);
        }
        if out.capacity() - out.len() < read {
            // ふつうの `Vec` と同じく倍に伸ばすが、上限を超えない大きさにとどめる
            let wanted = out
                .capacity()
                .saturating_mul(2)
                .clamp(out.len() + read, MAX_BODY_BYTES);
            out.reserve_exact(wanted - out.len());
        }
        out.extend_from_slice(&chunk[..read]);
    }
}

/// Transfer-Encoding の値 (例: `gzip, chunked`) を解析した結果。
struct TransferCodings {
    /// チャンク転送の前にかけた圧縮 (かけた順)。ヘッダの値を読む行バッファは
    /// 次の読み込みで上書きされうるので、借用せず `Vec` に移して持つ (ふつうは空か 1 つ)。
    compressions: Vec<Coding>,
    /// 最後がチャンク転送か。
    chunked: bool,
}

/// Transfer-Encoding の値を解析する。
///
/// チャンク転送は最後にだけ書ける (RFC 9112 6.1 節)。それ以外は展開できる圧縮でなければエラーにする。
fn parse_transfer_codings(value: &str) -> Result<TransferCodings, HttpError> {
    let mut names: Vec<&str> = value.split(',').map(str::trim).collect();
    let chunked = names
        .last()
        .is_some_and(|name| name.eq_ignore_ascii_case("chunked"));
    if chunked {
        names.pop();
    }
    let mut compressions = Vec::new();
    for name in names {
        if name.eq_ignore_ascii_case("chunked") {
            return Err(HttpError::MalformedResponse(format!(
                "チャンク転送が最後に指定されていない: {value}"
            )));
        }
        let coding = Coding::from_name(name).ok_or_else(|| HttpError::UnsupportedEncoding {
            header: "transfer-encoding",
            value: value.to_owned(),
        })?;
        compressions.push(coding);
    }
    Ok(TransferCodings {
        compressions,
        chunked,
    })
}

/// 本文にかかっている圧縮 (Content-Encoding) を、かけた順に返す。ヘッダがなければ空。
///
/// 展開できない形式 (`br` など) があればエラーにする。
/// 戻り値は、キャッシュの項目としてレスポンスより長く持つので `Vec` にする。
pub fn content_codings(headers: &Headers) -> Result<Vec<Coding>, HttpError> {
    let Some(value) = headers.get("content-encoding") else {
        return Ok(Vec::new());
    };
    value
        .split(',')
        .map(str::trim)
        // `identity` は「圧縮していない」という意味
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("identity"))
        .map(|name| {
            Coding::from_name(name).ok_or_else(|| HttpError::UnsupportedEncoding {
                header: "content-encoding",
                value: value.to_owned(),
            })
        })
        .collect()
}

/// Content-Encoding による圧縮を、かけた順の逆に戻す (練習問題 1-9)。
///
/// 圧縮がかかっていなければ、`body` をそのまま写して返す。
pub fn decode_content(codings: &[Coding], body: &[u8]) -> Result<Vec<u8>, HttpError> {
    let Some((&last, rest)) = codings.split_last() else {
        return Ok(body.to_vec());
    };
    let mut decoded = decode(last, body)?;
    for &coding in rest.iter().rev() {
        decoded = decode(coding, &decoded)?;
    }
    Ok(decoded)
}

/// 本文の上限の大きさまで展開する。
///
/// 大きさを数えながら展開するので、小さなデータが巨大に膨らむ「圧縮爆弾」を受け取っても、
/// 上限を超えた時点で止まる。
fn decode(coding: Coding, data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut decoded = Vec::new();
    read_limited(
        &mut Decoder::new(coding, data),
        &mut decoded,
        HttpError::Decode,
    )?;
    Ok(decoded)
}

/// Content-Length の値を解析する。
///
/// ヘッダが重複して `5, 5` のようにまとめられていても、値がすべて同じなら受け付ける
/// (RFC 9110 8.6 節)。値が食い違うときは本文の終わりが決まらないのでエラーにする。
fn parse_content_length(value: &str) -> Result<u64, HttpError> {
    let invalid = || HttpError::MalformedResponse(format!("Content-Length が不正: {value}"));
    let mut length = None;
    for part in value.split(',') {
        let part = part.trim();
        // `str::parse` は `+5` のような符号付きも受け付けるので、数字だけか先に確かめる
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let parsed: u64 = part.parse().map_err(|_| invalid())?;
        if length.is_some_and(|length| length != parsed) {
            return Err(invalid());
        }
        length = Some(parsed);
    }
    length.ok_or_else(invalid)
}

/// チャンク転送 (RFC 9112 7.1 節) の本文を読み、チャンクをつないで `body` に書き足す。
///
/// 形式は「16 進数のサイズ行 → その長さのデータ → 改行」の繰り返しで、
/// サイズ 0 のチャンクと、トレーラー (ヘッダと同じ形式) と、空行で終わる。
///
/// ```text
/// 5\r\n
/// Hello\r\n
/// 0\r\n
/// \r\n
/// ```
fn read_chunked(reader: &mut impl BufRead, body: &mut Vec<u8>) -> Result<(), HttpError> {
    let mut line = Vec::new();
    loop {
        // サイズ行の長さの上限はチャンクごとに数える
        let mut budget = MAX_HEADER_BYTES;
        read_line(reader, &mut line, &mut budget, "チャンクのサイズ行")?;
        let size = parse_chunk_size(&line)?;
        if size == 0 {
            break;
        }
        // `body` は上限以下なので、引き算で桁あふれしない
        if size > (MAX_BODY_BYTES - body.len()) as u64 {
            return Err(HttpError::BodyTooLarge);
        }
        // Content-Length と同じく、申告されたサイズで先に領域を確保しない
        let before = body.len();
        read_limited(&mut reader.by_ref().take(size), body, HttpError::Io)?;
        if ((body.len() - before) as u64) < size {
            return Err(HttpError::MalformedResponse(
                "チャンクの途中で接続が切れた".to_owned(),
            ));
        }
        // データの直後は改行だけ
        read_line(reader, &mut line, &mut budget, "チャンク")?;
        if !line.is_empty() {
            return Err(HttpError::MalformedResponse(
                "チャンクのデータがサイズより長い".to_owned(),
            ));
        }
    }
    // 最後の空行を送らずに接続を閉じるサーバーもある。本文はすべて届いているので受け付ける
    if reader.fill_buf()?.is_empty() {
        return Ok(());
    }
    // トレーラーは使わないので読み捨てる
    let mut budget = MAX_HEADER_BYTES;
    read_headers(reader, &mut line, &mut budget, "トレーラー")?;
    Ok(())
}

/// チャンクのサイズ行 (例: `1a2b`、拡張付きなら `1a2b;name=value`) からサイズを取り出す。
fn parse_chunk_size(line: &[u8]) -> Result<u64, HttpError> {
    let invalid = || {
        HttpError::MalformedResponse(format!(
            "チャンクのサイズが不正: {}",
            String::from_utf8_lossy(line)
        ))
    };
    let line = std::str::from_utf8(line).map_err(|_| invalid())?;
    // `;` から後ろはチャンク拡張。使わないので無視する
    let size = line.split(';').next().unwrap_or_default().trim();
    // `from_str_radix` も `+` の符号を受け付けるので、16 進数の数字だけか先に確かめる
    if size.is_empty() || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    // 桁が多すぎて u64 に収まらないときもエラーになる
    u64::from_str_radix(size, 16).map_err(|_| invalid())
}

/// 1 行を `line` に読み込み、末尾の改行 (`\r\n` または `\n`) を取り除く。
///
/// 読んだバイト数だけ `budget` を減らす。改行の前に接続が切れたとき、
/// または `budget` を使い切ったときはエラーにする。`what` はエラーメッセージに使う行の名前。
fn read_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    budget: &mut u64,
    what: &str,
) -> Result<(), HttpError> {
    line.clear();
    let read = reader.by_ref().take(*budget).read_until(b'\n', line)?;
    *budget -= read as u64;
    if line.pop() != Some(b'\n') {
        let reason = if *budget == 0 {
            format!("{what}が大きすぎる (上限 {} KiB)", MAX_HEADER_BYTES / 1024)
        } else {
            format!("{what}の途中で接続が切れた")
        };
        return Err(HttpError::MalformedResponse(reason));
    }
    if line.ends_with(b"\r") {
        line.pop();
    }
    Ok(())
}

/// HTTP の送受信に失敗した理由。
///
/// エラーは読み込み用のバッファより長く使われる (呼び出し元へ返して表示する) ので、
/// 説明の文字列は借用せず `String` で持つ。
#[derive(Debug)]
pub enum HttpError {
    /// レスポンスを 1 バイトも受け取る前に失敗した (使い回した接続を、サーバーが
    /// 閉じていたときなど)。
    NoResponse(io::Error),
    /// 送受信の失敗。
    Io(io::Error),
    /// HTTP のレスポンスとして解釈できない。
    MalformedResponse(String),
    /// まだ対応していない転送方式・圧縮方式。
    UnsupportedEncoding { header: &'static str, value: String },
    /// 本文 (圧縮を展開した後を含む) が上限より大きい。
    BodyTooLarge,
    /// 圧縮された本文が壊れていて、展開できない。
    Decode(io::Error),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoResponse(_) => write!(f, "サーバーから応答を受け取れませんでした"),
            Self::Io(_) => write!(f, "サーバーとの通信に失敗しました"),
            Self::MalformedResponse(reason) => {
                write!(f, "不正なレスポンスです ({reason})")
            }
            Self::UnsupportedEncoding { header, value } => {
                write!(f, "未対応のエンコーディングです ({header}: {value})")
            }
            Self::BodyTooLarge => write!(
                f,
                "本文が大きすぎます (上限 {} MiB)",
                MAX_BODY_BYTES / 1024 / 1024
            ),
            Self::Decode(_) => write!(f, "圧縮された本文を展開できませんでした"),
        }
    }
}

impl Error for HttpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NoResponse(err) | Self::Io(err) | Self::Decode(err) => Some(err),
            Self::MalformedResponse(_) | Self::UnsupportedEncoding { .. } | Self::BodyTooLarge => {
                None
            }
        }
    }
}

impl From<io::Error> for HttpError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compression;

    fn read(response: &[u8]) -> Result<Response, HttpError> {
        read_response(&mut &response[..])
    }

    fn body(response: &[u8]) -> String {
        String::from_utf8(read(response).unwrap().body).unwrap()
    }

    #[test]
    fn request_has_http11_headers() {
        assert_eq!(
            request_text("example.org", "/a?b=c"),
            format!(
                "GET /a?b=c HTTP/1.1\r\n\
                 Host: example.org\r\n\
                 Connection: keep-alive\r\n\
                 User-Agent: my-browser/{}\r\n\
                 Accept-Encoding: gzip\r\n\
                 \r\n",
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    /// 書き込まれた内容を記録し、決まったレスポンスを返すテスト用のストリーム。
    struct MockStream {
        response: io::Cursor<&'static [u8]>,
        written: Vec<u8>,
    }

    impl Read for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.response.read(buf)
        }
    }

    impl Write for MockStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn mock(response: &'static [u8]) -> MockStream {
        MockStream {
            response: io::Cursor::new(response),
            written: Vec::new(),
        }
    }

    #[test]
    fn get_writes_request_and_reads_response() {
        let mut stream = mock(b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\nnope");
        let response = get(&mut BufReader::new(&mut stream), "example.org:8080", "/").unwrap();

        assert_eq!(response.status, 404);
        assert_eq!(response.body, b"nope");
        assert!(
            String::from_utf8(stream.written)
                .unwrap()
                .starts_with("GET / HTTP/1.1\r\nHost: example.org:8080\r\n")
        );
    }

    #[test]
    fn get_reports_missing_response_separately() {
        // 1 バイトも返ってこないまま閉じられた
        let mut stream = mock(b"");
        assert!(matches!(
            get(&mut BufReader::new(&mut stream), "example.org", "/"),
            Err(HttpError::NoResponse(_))
        ));
        // 途中まで返ってきたなら、ふつうの不正なレスポンス
        let mut stream = mock(b"HTTP/1.1 200");
        assert!(matches!(
            get(&mut BufReader::new(&mut stream), "example.org", "/"),
            Err(HttpError::MalformedResponse(_))
        ));
    }

    #[test]
    fn reads_status_headers_and_body() {
        let response =
            read(b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<p>hi</p>").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.headers.get("content-type"), Some("text/html"));
        assert_eq!(response.body, b"<p>hi</p>");
    }

    #[test]
    fn decides_whether_connection_can_be_reused() {
        let keep_alive = |response: &[u8]| read(response).unwrap().keep_alive;
        // 本文の終わりが分かる
        assert!(keep_alive(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
        ));
        assert!(keep_alive(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ));
        assert!(keep_alive(b"HTTP/1.1 304 Not Modified\r\n\r\n"));
        // 接続が閉じるまでが本文
        assert!(!keep_alive(b"HTTP/1.1 200 OK\r\n\r\nok"));
        // サーバーが閉じると言っている
        assert!(!keep_alive(
            b"HTTP/1.1 200 OK\r\nConnection: Keep-Alive, Close\r\nContent-Length: 2\r\n\r\nok"
        ));
        // HTTP/1.0 は使い回さない
        assert!(!keep_alive(
            b"HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 2\r\n\r\nok"
        ));
    }

    #[test]
    fn accepts_bare_lf_line_endings() {
        assert_eq!(
            body(b"HTTP/1.1 404 Not Found\nServer: test\n\nnot found"),
            "not found"
        );
    }

    #[test]
    fn header_names_are_case_insensitive() {
        let response = read(b"HTTP/1.1 200 OK\r\nX-Test : value \r\n\r\n").unwrap();
        assert_eq!(response.headers.get("x-test"), Some("value"));
        assert_eq!(response.headers.get("X-TEST"), Some("value"));
    }

    #[test]
    fn joins_folded_header_lines() {
        let response =
            read(b"HTTP/1.1 200 OK\r\nX-Long: a\r\n  b\r\n\tc\r\n \r\nX-Next: d\r\n\r\n").unwrap();
        assert_eq!(response.headers.get("x-long"), Some("a b c"));
        assert_eq!(response.headers.get("x-next"), Some("d"));
    }

    #[test]
    fn combines_repeated_headers() {
        let response = read(b"HTTP/1.1 200 OK\r\nVary: a\r\nvary: b\r\n\r\n").unwrap();
        assert_eq!(response.headers.get("vary"), Some("a, b"));
    }

    #[test]
    fn reads_only_content_length_bytes() {
        assert_eq!(
            body(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nHello, world"),
            "Hello"
        );
        // 重複して同じ値が並んでいる場合も受け付ける
        assert_eq!(
            body(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nok"),
            "ok"
        );
    }

    #[test]
    fn rejects_invalid_content_length() {
        let cases: [&[u8]; 4] = [
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort", // 途中で切れた
            b"HTTP/1.1 200 OK\r\nContent-Length: 1, 2\r\n\r\nab",  // 値が食い違う
            b"HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\na",     // 符号付き
            b"HTTP/1.1 200 OK\r\nContent-Length: \r\n\r\n",        // 空
        ];
        for response in cases {
            assert!(
                matches!(read(response), Err(HttpError::MalformedResponse(_))),
                "{:?}",
                String::from_utf8_lossy(response)
            );
        }
    }

    #[test]
    fn decodes_chunked_body() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
            5\r\nHello\r\n\
            7;name=value\r\n, world\r\n\
            A\r\n!!!!!!!!!!\r\n\
            0\r\n\
            Trailer-Field: ignored\r\n\
            \r\n";
        assert_eq!(body(response), "Hello, world!!!!!!!!!!");
    }

    #[test]
    fn transfer_encoding_overrides_content_length() {
        let response =
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: Chunked\r\n\r\n\
            2\r\nok\r\n0\r\n\r\n";
        assert_eq!(body(response), "ok");
    }

    #[test]
    fn rejects_malformed_chunks() {
        let cases: [&[u8]; 6] = [
            b"zz\r\nHello\r\n0\r\n\r\n", // 16 進数ではない
            b"+5\r\nHello\r\n0\r\n\r\n", // 符号付き
            b"\r\nHello\r\n0\r\n\r\n",   // サイズが空
            b"10000000000000000\r\n",    // u64 に収まらない
            b"3\r\nHello\r\n0\r\n\r\n",  // データがサイズより長い
            b"5\r\nHello\r\n",           // 最後のチャンクの前に切れた
        ];
        for chunks in cases {
            let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            response.extend_from_slice(chunks);
            assert!(
                matches!(read(&response), Err(HttpError::MalformedResponse(_))),
                "{:?}",
                String::from_utf8_lossy(chunks)
            );
        }
    }

    #[test]
    fn accepts_close_right_after_last_chunk() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nHello\r\n0\r\n";
        assert_eq!(body(response), "Hello");
    }

    #[test]
    fn rejects_truncated_trailer() {
        let response =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nTrailer-Field: x";
        assert!(matches!(
            read(response),
            Err(HttpError::MalformedResponse(reason)) if reason.contains("トレーラー")
        ));
    }

    #[test]
    fn rejects_truncated_chunk_data() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nshort";
        assert!(matches!(
            read(response),
            Err(HttpError::MalformedResponse(reason)) if reason.contains("チャンクの途中")
        ));
    }

    #[test]
    fn skips_informational_responses() {
        let response = b"HTTP/1.1 103 Early Hints\r\nLink: </style.css>\r\n\r\n\
            HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        let response = read(response).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.headers.get("link"), None);
        assert_eq!(response.body, b"ok");
    }

    #[test]
    fn no_content_has_no_body() {
        assert_eq!(body(b"HTTP/1.1 204 No Content\r\n\r\nignored"), "");
    }

    /// `head` の後ろに `body` をつないだレスポンス。
    fn response_with(head: &[u8], body: &[u8]) -> Vec<u8> {
        let mut response = head.to_vec();
        response.extend_from_slice(body);
        response
    }

    #[test]
    fn decodes_gzip_transfer_encoding() {
        let gzipped = compression::gzip(b"Hello, gzip");
        let mut chunked = format!("{:x}\r\n", gzipped.len()).into_bytes();
        chunked.extend_from_slice(&gzipped);
        chunked.extend_from_slice(b"\r\n0\r\n\r\n");
        let response = response_with(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: GZIP , chunked\r\n\r\n",
            &chunked,
        );
        let response = read(&response).unwrap();
        assert_eq!(response.body, b"Hello, gzip");
        assert!(response.keep_alive);

        // チャンク転送でなければ、接続が閉じるまでが本文
        let response = response_with(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            &gzipped,
        );
        let response = read(&response).unwrap();
        assert_eq!(response.body, b"Hello, gzip");
        assert!(!response.keep_alive);
    }

    #[test]
    fn rejects_unsupported_transfer_encodings() {
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: br, chunked\r\n\r\n0\r\n\r\n";
        assert!(matches!(
            read(response),
            Err(HttpError::UnsupportedEncoding { header: "transfer-encoding", value })
                if value == "br, chunked"
        ));
        // チャンク転送は最後にだけ書ける
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, gzip\r\n\r\n";
        assert!(matches!(
            read(response),
            Err(HttpError::MalformedResponse(_))
        ));
    }

    #[test]
    fn content_encoding_is_left_for_later() {
        // 本文を読む段階では展開しない (キャッシュには圧縮されたまま入れるため)
        let gzipped = compression::gzip(b"<p>hi</p>");
        let response = response_with(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                gzipped.len()
            )
            .as_bytes(),
            &gzipped,
        );
        let response = read(&response).unwrap();
        assert_eq!(response.body, gzipped);

        let codings = content_codings(&response.headers).unwrap();
        assert_eq!(codings, [Coding::Gzip]);
        assert_eq!(
            decode_content(&codings, &response.body).unwrap(),
            b"<p>hi</p>"
        );
    }

    #[test]
    fn parses_content_encodings() {
        let codings = |value: &[u8]| {
            let response = response_with(b"HTTP/1.1 204 No Content\r\n", value);
            content_codings(&read(&response).unwrap().headers)
        };
        assert_eq!(codings(b"\r\n").unwrap(), []);
        assert_eq!(codings(b"Content-Encoding: identity\r\n\r\n").unwrap(), []);
        assert_eq!(
            codings(b"Content-Encoding: deflate, X-Gzip\r\n\r\n").unwrap(),
            [Coding::Deflate, Coding::Gzip]
        );
        // ヘッダ名と `:` の間に空白があっても見逃さない
        assert!(matches!(
            codings(b"Content-Encoding : br\r\n\r\n"),
            Err(HttpError::UnsupportedEncoding { header: "content-encoding", value })
                if value == "br"
        ));
    }

    #[test]
    fn decodes_content_in_reverse_order() {
        // deflate をかけてから gzip をかけたもの
        let mut deflated = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        deflated.write_all(b"twice").unwrap();
        let twice = compression::gzip(&deflated.finish().unwrap());
        assert_eq!(
            decode_content(&[Coding::Deflate, Coding::Gzip], &twice).unwrap(),
            b"twice"
        );
        assert!(matches!(
            decode_content(&[Coding::Gzip], b"not gzip"),
            Err(HttpError::Decode(_))
        ));
    }

    #[test]
    fn limits_body_size() {
        // 申告された長さが上限を超えていれば、読む前に打ち切る
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            read(response.as_bytes()),
            Err(HttpError::BodyTooLarge)
        ));
        // チャンクの合計が上限を超えた
        let response = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n{:x}\r\n",
            MAX_BODY_BYTES
        );
        assert!(matches!(
            read(response.as_bytes()),
            Err(HttpError::BodyTooLarge)
        ));
        // 接続が閉じるまで送り続けてくる
        let head: &[u8] = b"HTTP/1.1 200 OK\r\n\r\n";
        let mut endless = BufReader::new(head.chain(io::repeat(b'a')));
        assert!(matches!(
            read_response(&mut endless),
            Err(HttpError::BodyTooLarge)
        ));
    }

    #[test]
    fn limits_decoded_size() {
        // 上限を 1 バイト超えるゼロを圧縮した、小さな圧縮爆弾
        let bomb = compression::gzip(&vec![0; MAX_BODY_BYTES + 1]);
        assert!(bomb.len() < 64 * 1024);
        assert!(matches!(
            decode_content(&[Coding::Gzip], &bomb),
            Err(HttpError::BodyTooLarge)
        ));
        // ちょうど上限の大きさなら受け付け、確保する領域も上限を超えない
        let exact = compression::gzip(&vec![0; MAX_BODY_BYTES]);
        let decoded = decode_content(&[Coding::Gzip], &exact).unwrap();
        assert_eq!(decoded.len(), MAX_BODY_BYTES);
        assert!(decoded.capacity() <= MAX_BODY_BYTES);
    }

    #[test]
    fn skips_blank_lines_before_status_line() {
        // 前のレスポンスの後ろに余分な改行が残っていた
        assert_eq!(
            body(b"\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"),
            "ok"
        );
    }

    #[test]
    fn rejects_malformed_responses() {
        let cases: [&[u8]; 8] = [
            b"",                                    // 何も返ってこない
            b"hello\r\n\r\n",                       // HTTP ではない
            b"HTTP/1.1 2000 OK\r\n\r\n",            // ステータスコードが 3 桁でない
            b"HTTP/1.1 101 Switching\r\n\r\n",      // 要求していないプロトコルの切り替え
            b"HTTP/1.0 200 OK\r\n folded\r\n\r\n",  // 続きの行なのに前の行がない
            b"HTTP/1.0 200 OK\r\nno-colon\r\n\r\n", // `:` のないヘッダ
            b"HTTP/1.0 200 OK\r\nServer: test\r\n", // 空行の前に切れた
            b"HTTP/1.0 200 OK\r\nServer: test",     // 改行の前に切れた
        ];
        for response in cases {
            assert!(
                matches!(read(response), Err(HttpError::MalformedResponse(_))),
                "{:?}",
                String::from_utf8_lossy(response)
            );
        }
    }

    #[test]
    fn rejects_oversized_headers() {
        let mut response = b"HTTP/1.0 200 OK\r\nX-Long: ".to_vec();
        let header_limit = usize::try_from(MAX_HEADER_BYTES).unwrap();
        response.resize(header_limit + 1, b'a');
        response.extend_from_slice(b"\r\n\r\nbody");
        assert!(matches!(
            read(&response),
            Err(HttpError::MalformedResponse(reason)) if reason.contains("大きすぎる")
        ));
    }
}
