//! メモリの中だけに持つ HTTP キャッシュ (練習問題 1-8)。
//!
//! - 入れるのは、GET で 200 が返ってきたレスポンスだけ。`Cache-Control` に従う
//! - 本文はサーバーが送ってきた形 (圧縮されたまま) で持ち、使うたびに展開する。
//!   同じ上限でも多くの項目を入れられるため
//! - 合計の大きさに上限を設け、あふれたら SIEVE で追い出す項目を選ぶ
//! - ディスクには書かない (閲覧の記録を残さないため)。ブラウザを閉じると消える

use std::borrow::Cow;
use std::time::{Duration, Instant, SystemTime};

use crate::compression::Coding;
use crate::http::Headers;

/// キャッシュ全体の大きさの上限 (バイト)。
const MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// 1 項目の大きさの上限 (バイト)。これより大きいレスポンスは入れない。
const MAX_ENTRY_BYTES: usize = 1024 * 1024;

/// あってもキャッシュに入れてよい `Cache-Control` の指定。
///
/// このキャッシュは「利用者 1 人専用」で「期限切れの項目は使わずに取り直す」ので、
/// これらの指定は何もしなくても守れている。
/// - `public`: 共有キャッシュにも入れてよい
/// - `private`: 共有キャッシュ (プロキシなど) には入れてはいけない
/// - `must-revalidate`: 期限が切れたら、サーバーに確かめずに使ってはいけない
/// - `immutable`: 期限内は内容が変わらない
const HARMLESS_DIRECTIVES: [&str; 4] = ["public", "private", "must-revalidate", "immutable"];

/// キャッシュに入れた項目を使える期間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    /// ブラウザを閉じるまで (`Cache-Control` も `Expires` もない)。
    UntilExit,
    /// 入れてからこの時間が過ぎるまで (`max-age` から `Age` を引いたもの)。
    For(Duration),
}

/// レスポンスをキャッシュに入れてよいか決め、入れてよいなら使える期間を返す。
///
/// 練習問題のとおり `no-store` と `max-age` に対応し、そのほかの指定があれば入れない。
/// ただし、`HARMLESS_DIRECTIVES` の指定は気にせず入れる。
pub fn lifetime(status: u16, headers: &Headers) -> Option<Lifetime> {
    if status != 200 {
        return None;
    }
    // `Vary: *` は「どのリクエストにも使えない」という意味。それ以外の `Vary` は、
    // 指定されたリクエストヘッダが一致すれば使えるという意味で、このブラウザが送るヘッダは
    // 毎回同じなので、気にせず入れてよい (RFC 9111 4.1 節)
    if headers
        .get("vary")
        .is_some_and(|value| value.split(',').any(|field| field.trim() == "*"))
    {
        return None;
    }

    let mut max_age = None;
    for directive in headers.get("cache-control").unwrap_or_default().split(',') {
        let directive = directive.trim();
        if directive.is_empty() {
            continue;
        }
        let (name, argument) = match directive.split_once('=') {
            Some((name, argument)) => (name.trim(), Some(argument.trim())),
            None => (directive, None),
        };
        if name.eq_ignore_ascii_case("max-age") {
            // 2 つ以上あると、どちらが正しいか分からないので入れない (RFC 9111 4.2.1 節)
            if max_age.is_some() {
                return None;
            }
            // `max-age="60"` のように引用符で囲んでもよい (RFC 9111 5.2 節)
            max_age = Some(parse_seconds(argument?.trim_matches('"'))?);
        } else if argument.is_none()
            && HARMLESS_DIRECTIVES
                .iter()
                .any(|harmless| name.eq_ignore_ascii_case(harmless))
        {
            continue;
        } else {
            // `no-store` (入れてはいけない)、`no-cache` (毎回サーバーに確かめる必要があるが、
            // その仕組みがない)、知らない指定
            return None;
        }
    }

    match max_age {
        Some(max_age) => {
            // レスポンスが途中のキャッシュ (プロキシなど) にあった時間を差し引く
            let age = match headers.get("age") {
                Some(value) => parse_seconds(value)?,
                None => 0,
            };
            let remaining = max_age.checked_sub(age).filter(|&seconds| seconds > 0)?;
            Some(Lifetime::For(Duration::from_secs(remaining)))
        }
        // 期限を日時で書く `Expires` は、日時を読む処理を作らないので扱わない。
        // `Expires: 0` (すぐに期限切れ) のようなページを、ブラウザを閉じるまで使い続けないよう入れない
        None if headers.get("expires").is_some() => None,
        None => Some(Lifetime::UntilExit),
    }
}

/// 秒数 (`max-age` や `Age` の値) を読む。数字以外を含めば `None`。
///
/// 大きすぎて `u64` に収まらない値は、`u64` の最大値とみなす (実質的に期限なし)。
fn parse_seconds(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(value.parse().unwrap_or(u64::MAX))
}

/// キャッシュから表示したページについての情報 (保存した時刻を表示するため)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheInfo {
    /// 保存した時刻 (表示用)。
    pub stored_at: SystemTime,
    /// 保存してからの経過時間。時計の変更に影響されない `Instant` で計る。
    pub age: Duration,
}

/// キャッシュから取り出した項目。
pub struct Hit<'a> {
    /// 本文にかかっている圧縮 (かけた順)。
    pub codings: &'a [Coding],
    /// サーバーが送ってきた形のままの本文。
    pub body: &'a [u8],
    pub info: CacheInfo,
}

/// メモリの中だけに持つ HTTP キャッシュ。
///
/// 追い出し方は SIEVE (Zhang ほか「SIEVE is Simpler than LRU」NSDI '24)。
/// 項目を入れた順に並べ、使われた項目に印を付けておく。追い出すときは、古い方から
/// 「針」を進め、印のある項目は印を消して見逃し、印のない項目を捨てる。
/// LRU と違って使われても並べ替えないので、`Vec` だけで書ける。
/// 一度しか見ないページが続いても、何度も使う項目が残りやすい。
///
/// 項目は多くても数千個なので、URL での検索は先頭から順に比べる。
#[derive(Debug, Default)]
pub struct Cache {
    /// 入れた順 (先頭が最も古い) に並べた項目。
    entries: Vec<Entry>,
    /// SIEVE の針。次に追い出す候補の位置。
    hand: usize,
    /// 全項目の大きさの合計 (バイト)。
    total: usize,
}

#[derive(Debug)]
struct Entry {
    /// URL。キャッシュより長く使う値ではないが、引数の URL は呼び出しが終われば
    /// なくなるので、`String` で持つ。
    url: String,
    /// 本文にかかっている圧縮と本文。レスポンスを読んだバッファより長く持つので、所有する。
    codings: Vec<Coding>,
    body: Vec<u8>,
    /// 保存した時点 (経過時間と期限の計算用)。
    stored: Instant,
    /// 保存した時刻 (表示用)。
    stored_at: SystemTime,
    /// 期限。`None` ならブラウザを閉じるまで使える。
    expires: Option<Instant>,
    /// SIEVE の印。入れてから (または針が通ってから) 使われたか。
    visited: bool,
}

impl Entry {
    /// 大きさ。上限と比べるのは、URL と本文の長さの合計にする。
    fn size(&self) -> usize {
        self.url.len() + self.body.len()
    }

    fn is_expired(&self, now: Instant) -> bool {
        self.expires.is_some_and(|expires| now >= expires)
    }
}

impl Cache {
    /// `url` の項目を探す。期限が切れていれば捨てて `None` を返す。
    pub fn get(&mut self, url: &str, now: Instant) -> Option<Hit<'_>> {
        let index = self.entries.iter().position(|entry| entry.url == url)?;
        if self.entries[index].is_expired(now) {
            self.remove(index);
            return None;
        }
        let entry = &mut self.entries[index];
        entry.visited = true;
        Some(Hit {
            codings: &entry.codings,
            body: &entry.body,
            info: CacheInfo {
                stored_at: entry.stored_at,
                age: now.saturating_duration_since(entry.stored),
            },
        })
    }

    /// 項目を入れる。同じ URL の項目があれば差し替える。大きすぎる項目は入れない。
    ///
    /// `body` は、入れられると分かってから所有する (圧縮されていない本文は、
    /// ページの表示にも使うので借用で受け取り、入れるときだけ写す)。
    pub fn put(
        &mut self,
        url: &str,
        codings: Vec<Coding>,
        body: Cow<'_, [u8]>,
        lifetime: Lifetime,
        now: Instant,
    ) {
        if let Some(index) = self.entries.iter().position(|entry| entry.url == url) {
            self.remove(index);
        }
        let size = url.len() + body.len();
        if size > MAX_ENTRY_BYTES {
            return;
        }
        if self.total + size > MAX_TOTAL_BYTES {
            // 期限切れの項目は、印があっても先に捨てる
            self.remove_expired(now);
        }
        while self.total + size > MAX_TOTAL_BYTES {
            self.evict();
        }
        let expires = match lifetime {
            Lifetime::UntilExit => None,
            // 足して桁あふれするほど長い期間は、期限なしとみなす
            Lifetime::For(duration) => now.checked_add(duration),
        };
        let mut body = body.into_owned();
        // 受信のときに伸ばした分の余った領域を手放す。上限と比べるのは長さなので、
        // 余りを残すと実際のメモリが上限を超えてしまう
        body.shrink_to_fit();
        self.total += size;
        self.entries.push(Entry {
            url: url.to_owned(),
            codings,
            body,
            stored: now,
            // 表示する時刻も、経過時間と同じく `now` の時点にそろえる
            stored_at: SystemTime::now()
                .checked_sub(now.elapsed())
                .unwrap_or_else(SystemTime::now),
            expires,
            visited: false,
        });
    }

    /// すべての項目を捨てる。
    pub fn clear(&mut self) {
        // `clear()` では確保した領域が残るので、空の `Vec` に置き換えて手放す
        self.entries = Vec::new();
        self.hand = 0;
        self.total = 0;
    }

    /// SIEVE で 1 項目を追い出す。
    fn evict(&mut self) {
        assert!(
            !self.entries.is_empty(),
            "合計が上限を超えるのは項目があるときだけ"
        );
        loop {
            // 最も新しい項目の先まで進んだら、最も古い項目に戻る
            if self.hand >= self.entries.len() {
                self.hand = 0;
            }
            let entry = &mut self.entries[self.hand];
            if !entry.visited {
                self.remove(self.hand);
                return;
            }
            // 使われた項目は印を消して見逃す。次に針が来るまでに使われなければ捨てる
            entry.visited = false;
            self.hand += 1;
        }
    }

    /// 期限切れの項目をすべて捨てる。
    fn remove_expired(&mut self, now: Instant) {
        // 後ろから消すと、まだ見ていない項目の位置がずれない
        for index in (0..self.entries.len()).rev() {
            if self.entries[index].is_expired(now) {
                self.remove(index);
            }
        }
    }

    /// `index` の項目を取り除く。
    fn remove(&mut self, index: usize) {
        let entry = self.entries.remove(index);
        self.total -= entry.size();
        // 針より前の項目を取り除いたら、針が同じ項目を指し続けるようにずらす
        if index < self.hand {
            self.hand -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lifetime_of(headers: &[(&str, &str)]) -> Option<Lifetime> {
        lifetime(200, &Headers::from_pairs(headers))
    }

    fn cache_control(value: &str) -> Option<Lifetime> {
        lifetime_of(&[("Cache-Control", value)])
    }

    fn secs(seconds: u64) -> Option<Lifetime> {
        Some(Lifetime::For(Duration::from_secs(seconds)))
    }

    #[test]
    fn caches_only_200() {
        let headers = Headers::default();
        assert_eq!(lifetime(200, &headers), Some(Lifetime::UntilExit));
        assert_eq!(lifetime(404, &headers), None);
        assert_eq!(lifetime(301, &headers), None);
    }

    #[test]
    fn follows_cache_control() {
        assert_eq!(cache_control("max-age=60"), secs(60));
        assert_eq!(cache_control("MAX-AGE = \"60\""), secs(60));
        assert_eq!(cache_control("no-store"), None);
        assert_eq!(cache_control("max-age=0"), None);
        assert_eq!(cache_control("max-age=60, no-store"), None);
        // 期限なしとみなすほど大きい値
        assert_eq!(
            cache_control("max-age=99999999999999999999"),
            secs(u64::MAX)
        );
    }

    #[test]
    fn ignores_harmless_directives() {
        assert_eq!(
            cache_control("public, max-age=60, must-revalidate"),
            secs(60)
        );
        assert_eq!(
            cache_control("Private, immutable"),
            Some(Lifetime::UntilExit)
        );
    }

    #[test]
    fn refuses_other_directives() {
        for value in [
            "no-cache",
            "max-age=60, s-maxage=30",
            "private=\"Set-Cookie\"",
            "max-age=60, max-age=60",
            "max-age=-1",
            "max-age",
            "unknown-directive",
        ] {
            assert_eq!(cache_control(value), None, "{value}");
        }
    }

    #[test]
    fn subtracts_age() {
        let with_age = |age| lifetime_of(&[("Cache-Control", "max-age=60"), ("Age", age)]);
        assert_eq!(with_age("20"), secs(40));
        assert_eq!(with_age("60"), None);
        assert_eq!(with_age("x"), None);
    }

    #[test]
    fn refuses_expires_without_max_age() {
        assert_eq!(lifetime_of(&[("Expires", "0")]), None);
        // max-age があれば Expires より優先する
        assert_eq!(
            lifetime_of(&[("Expires", "0"), ("Cache-Control", "max-age=60")]),
            secs(60)
        );
    }

    #[test]
    fn refuses_only_vary_star() {
        assert_eq!(lifetime_of(&[("Vary", "*")]), None);
        assert_eq!(lifetime_of(&[("Vary", "Accept-Encoding, *")]), None);
        assert_eq!(
            lifetime_of(&[("Vary", "Accept-Encoding")]),
            Some(Lifetime::UntilExit)
        );
    }

    /// テスト用に、大きさ `size` (URL を含む) の項目を入れる。
    fn put(cache: &mut Cache, url: &str, size: usize, now: Instant) {
        let body = vec![b'x'; size - url.len()];
        cache.put(url, Vec::new(), Cow::Owned(body), Lifetime::UntilExit, now);
    }

    fn urls(cache: &Cache) -> Vec<&str> {
        cache
            .entries
            .iter()
            .map(|entry| entry.url.as_str())
            .collect()
    }

    #[test]
    fn returns_stored_entry() {
        let mut cache = Cache::default();
        let now = Instant::now();
        cache.put(
            "https://example.org/",
            vec![Coding::Gzip],
            Cow::Borrowed(b"gzipped"),
            Lifetime::UntilExit,
            now,
        );
        let hit = cache
            .get("https://example.org/", now + Duration::from_secs(5))
            .unwrap();
        assert_eq!(hit.codings, [Coding::Gzip]);
        assert_eq!(hit.body, b"gzipped");
        assert_eq!(hit.info.age, Duration::from_secs(5));
        assert!(cache.get("https://example.org/other", now).is_none());
    }

    #[test]
    fn drops_expired_entry() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let lifetime = Lifetime::For(Duration::from_secs(60));
        cache.put("u", Vec::new(), Cow::Borrowed(b"a"), lifetime, now);
        assert!(cache.get("u", now + Duration::from_secs(59)).is_some());
        assert!(cache.get("u", now + Duration::from_secs(60)).is_none());
        assert_eq!(cache.total, 0);
    }

    #[test]
    fn replaces_entry_with_same_url() {
        let mut cache = Cache::default();
        let now = Instant::now();
        put(&mut cache, "u", 10, now);
        put(&mut cache, "u", 20, now);
        assert_eq!(urls(&cache), ["u"]);
        assert_eq!(cache.total, 20);
    }

    #[test]
    fn refuses_too_large_entry() {
        let mut cache = Cache::default();
        let now = Instant::now();
        put(&mut cache, "big", MAX_ENTRY_BYTES + 1, now);
        assert!(cache.entries.is_empty());
        put(&mut cache, "max", MAX_ENTRY_BYTES, now);
        assert_eq!(urls(&cache), ["max"]);
    }

    #[test]
    fn evicts_with_sieve() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let quarter = MAX_TOTAL_BYTES / 4;
        for url in ["a", "b", "c", "d"] {
            put(&mut cache, url, quarter, now);
        }
        // a と c を使っておく
        assert!(cache.get("a", now).is_some());
        assert!(cache.get("c", now).is_some());

        // 針は a (印あり → 見逃す) から b (印なし → 捨てる) へ進む
        put(&mut cache, "e", quarter, now);
        assert_eq!(urls(&cache), ["a", "c", "d", "e"]);
        // 針は c (印あり → 見逃す) から d (印なし → 捨てる) へ進む
        put(&mut cache, "f", quarter, now);
        assert_eq!(urls(&cache), ["a", "c", "e", "f"]);
        // 針は e (印なし → 捨てる)
        put(&mut cache, "g", quarter, now);
        assert_eq!(urls(&cache), ["a", "c", "f", "g"]);
        // f と g を使っておくと、針は f と g の印を消しながら最後まで進み、最も古い a に戻る。
        // a の印は e を入れたときに消えているので、a を捨てる
        assert!(cache.get("f", now).is_some());
        assert!(cache.get("g", now).is_some());
        put(&mut cache, "h", quarter, now);
        assert_eq!(urls(&cache), ["c", "f", "g", "h"]);
        assert_eq!(cache.total, MAX_TOTAL_BYTES);
    }

    #[test]
    fn evicts_expired_entries_first() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let quarter = MAX_TOTAL_BYTES / 4;
        for url in ["a", "b", "c"] {
            put(&mut cache, url, quarter, now);
        }
        let body = vec![b'x'; quarter - "short".len()];
        cache.put(
            "short",
            Vec::new(),
            Cow::Owned(body),
            Lifetime::For(Duration::from_secs(1)),
            now,
        );
        // SIEVE なら最も古い a を捨てるが、期限切れの short を先に捨てる
        put(&mut cache, "new", quarter, now + Duration::from_secs(1));
        assert_eq!(urls(&cache), ["a", "b", "c", "new"]);
    }

    #[test]
    fn clear_removes_everything() {
        let mut cache = Cache::default();
        let now = Instant::now();
        put(&mut cache, "a", 10, now);
        cache.clear();
        assert!(cache.get("a", now).is_none());
        assert_eq!(cache.total, 0);
        assert_eq!(cache.entries.capacity(), 0);
    }
}
