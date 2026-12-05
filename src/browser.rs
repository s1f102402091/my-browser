//! ブラウザのウィンドウ (本の `Browser` クラス)。
//!
//! ウィンドウを開き、ページを読み込んで単語を並べ、描き、キーやマウスホイールでスクロールする。
//! ウィンドウの大きさを変えると、その幅に合わせて並べ直す。
//! ウィンドウとイベントは winit、ウィンドウへの画素の書き込みは softbuffer に任せる
//! (本の tkinter に相当)。これらのクレートを使うのはこのファイルだけ。

use std::error::Error;
use std::fmt;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use softbuffer::{Context, SoftBufferError, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::error::{EventLoopError, OsError};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::canvas::{BLACK, BLUE, Canvas, WHITE};
use crate::client::Client;
use crate::font::{FontError, Fonts};
use crate::html;
use crate::layout::{
    Direction, DisplayList, HEIGHT, HSTEP, Measure, VSTEP, WIDTH, layout, relayout,
};
use crate::url::{RequestError, Url};

/// ↓↑キーを 1 回押したときにスクロールする量 (本の `SCROLL_STEP`)。
/// マウスホイールも、1 目盛りでこの量だけスクロールする。
const SCROLL_STEP: f32 = 100.0;

/// スクロールバーの幅 (論理ピクセル)。
///
/// 単語は、右端から `HSTEP` (13) より内側で折り返すので、折り返しを変えなくても単語にはかからない
/// (1 語で行の幅を超える長い単語は、はみ出した部分にかかる)。
const SCROLLBAR_WIDTH: f32 = 7.0;
const _: () = assert!(SCROLLBAR_WIDTH < HSTEP);

/// スクロールバーのつまみの最小の長さ (論理ピクセル)。長いページでも見失わないようにする。
const SCROLLBAR_MIN_LENGTH: f32 = 20.0;

/// ウィンドウ。softbuffer の描画先と共有するので `Rc` で持つ。
type SharedWindow = Rc<Window>;

/// ブラウザ。ページの読み込みに使う接続とキャッシュ (`Client`) も持つ。
pub struct Browser {
    client: Client,
    fonts: Fonts,
    /// 描画の一覧 (本の `self.display_list`)。描くたび (スクロールのたび) に使い、ウィンドウの幅が
    /// 変わったら、この中の単語を並べ直す。
    display_list: DisplayList,
    /// `display_list` を並べたときの幅 (論理ピクセル)。
    layout_width: f32,
    /// 行をどちらに寄せるか (練習問題 2-7。コマンドラインの `--rtl`)。
    direction: Direction,
    /// どれだけ下にスクロールしたか (論理ピクセル)。
    scroll: f32,
    /// ウィンドウと描画先。イベントループが始まってから作る (winit の決まり)。
    window: Option<SharedWindow>,
    surface: Option<Surface<SharedWindow, SharedWindow>>,
    /// 最初に描いてから閉じるまでの時間 (メモリの計測用)。
    close_after: Option<Duration>,
    close_at: Option<Instant>,
    /// イベントの処理中に起きたエラー。イベントループを抜けてから `run` が返す。
    error: Option<BrowserError>,
}

impl Browser {
    /// ブラウザを作る。文字を描くフォントを、ここで探して読み込む。
    ///
    /// `direction` は、行をどちらに寄せるか (練習問題 2-7)。
    pub fn new(direction: Direction) -> Result<Self, BrowserError> {
        Ok(Self {
            client: Client::default(),
            fonts: Fonts::load()?,
            display_list: DisplayList::default(),
            layout_width: WIDTH,
            direction,
            scroll: 0.0,
            window: None,
            surface: None,
            close_after: None,
            close_at: None,
            error: None,
        })
    }

    /// ページを読み込み、HTML の木を作って、単語を並べる (本の `Browser.load`)。
    pub fn load(&mut self, url: &Url) -> Result<(), RequestError> {
        let page = url.request(&mut self.client)?;
        let faces = self.fonts.faces();
        let (width, direction) = (self.layout_width, self.direction);
        // view-source: なら、HTML をタグも含めてそのまま並べる (練習問題 1-5)
        let tree = if url.is_view_source() {
            html::source(&page.body)
        } else {
            html::parse(&page.body)
        };
        // 並べ直すときは描画の一覧の単語を使うので、木や本文は持ち続けない
        self.display_list = layout(&tree, &faces, width, direction);
        self.scroll = 0.0;
        Ok(())
    }

    /// ウィンドウを開き、閉じられるまでイベントを処理する (本の `tkinter.mainloop()`)。
    ///
    /// `close_after` を指定すると、最初に描いてからその時間が過ぎたところで閉じる
    /// (`mise run mem` でメモリを測るため)。
    pub fn run(mut self, close_after: Option<Duration>) -> Result<(), BrowserError> {
        self.close_after = close_after;
        let event_loop = EventLoop::new()?;
        event_loop.run_app(&mut self)?;
        self.error.map_or(Ok(()), Err)
    }

    /// ウィンドウを開いて、最初の描画をする。
    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), BrowserError> {
        let attributes = Window::default_attributes()
            .with_title("my-browser")
            .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
            // Windows では、作った直後に既定の大きさで一瞬見えてから指定の大きさに変わるので、
            // 最初の描画が終わるまで隠しておく
            .with_visible(false);
        let window = Rc::new(event_loop.create_window(attributes)?);
        let context = Context::new(window.clone())?;
        self.surface = Some(Surface::new(&context, window.clone())?);
        self.window = Some(window.clone());
        // 見えないウィンドウには描画の合図 (RedrawRequested) が来ないので、自分で描いてから見せる。
        // 画面が小さいときなど、指定した大きさで開けないこともあるが、描くときに実際の幅に合わせる
        self.draw()?;
        window.set_visible(true);
        self.close_at = self.close_after.map(|after| Instant::now() + after);
        Ok(())
    }

    /// 描画の一覧のうち、画面に入る文字を描く (本の `Browser.draw`)。
    ///
    /// 描く前に、ウィンドウの今の大きさに合わせて並べ直す (練習問題 2-3)。大きさや拡大率が
    /// 変わった合図の時点ではなく、ここで合わせるのは、拡大率が変わった合図 (Windows) の時点では
    /// 拡大率だけが新しく、ウィンドウの大きさはまだ古いため。
    fn draw(&mut self) -> Result<(), BrowserError> {
        self.fit_to_window();
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else {
            return Ok(());
        };
        let size = window.inner_size();
        // 最小化したときなど、大きさが 0 なら描くものがない
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        surface.resize(width, height)?;
        let mut buffer = surface.buffer_mut()?;
        // 論理ピクセルの座標に拡大率を掛けて、実際の画素の位置にする
        let scale = window.scale_factor() as f32;
        let (view_width, view_height) = (size.width as f32 / scale, size.height as f32 / scale);
        {
            let mut canvas = Canvas::new(&mut buffer, size.width as usize, size.height as usize);
            canvas.clear(WHITE);
            let faces = self.fonts.faces();
            for (item, word) in self.display_list.iter() {
                // 画面の外の単語は描かない (本の「描画を速くする」)。画面より下の単語は、
                // フォントの高さを求めるまでもなく分かるので、先に飛ばす
                if item.y > self.scroll + view_height {
                    continue;
                }
                let metrics = faces.metrics(item.font());
                if !on_screen(
                    item.y,
                    metrics.ascent + metrics.descent,
                    self.scroll,
                    view_height,
                ) {
                    continue;
                }
                let baseline = item.y - self.scroll + metrics.ascent;
                let font = item.font();
                // ソフトハイフンのところで折り返した行の行末には、ハイフンを描く (練習問題 3-3)
                let hyphen = item.hyphenated().then(|| (faces.measure(word, font), "-"));
                let glyphs = faces.glyphs(word, font).chain(hyphen.into_iter().flat_map(
                    |(offset, hyphen)| {
                        faces
                            .glyphs(hyphen, font)
                            .map(move |(face, id, x)| (face, id, offset + x))
                    },
                ));
                for (face, id, x) in glyphs {
                    canvas.draw_glyph(
                        face,
                        id,
                        (item.x + x) * scale,
                        baseline * scale,
                        font.pixels() * scale,
                        BLACK,
                    );
                }
            }
            // スクロールバーは文字の上に描く (練習問題 2-4)
            let page_height = self.display_list.height();
            if let Some((top, length)) = scrollbar(self.scroll, page_height, view_height) {
                canvas.fill_rect(
                    (view_width - SCROLLBAR_WIDTH) * scale,
                    top * scale,
                    view_width * scale,
                    (top + length) * scale,
                    BLUE,
                );
            }
        }
        buffer.present()?;
        Ok(())
    }

    /// ウィンドウの中の大きさ (論理ピクセル)。ウィンドウを開く前と、最小化して大きさが 0 の
    /// ときは `None`。
    fn view_size(&self) -> Option<(f32, f32)> {
        let window = self.window.as_ref()?;
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let size = size.to_logical::<f32>(window.scale_factor());
        Some((size.width, size.height))
    }

    /// ウィンドウの大きさに合わせる (練習問題 2-3)。
    ///
    /// 幅が変わったら、その幅で並べ直す。そのとき、画面のいちばん上に見えていた文字が
    /// 同じ位置に見えるようにスクロールし直す。高さが変わったときは、スクロールできる範囲に
    /// 収め直すだけ。最小化したときは、元の大きさに戻るまで何もしない。
    fn fit_to_window(&mut self) {
        let Some((width, height)) = self.view_size() else {
            return;
        };
        if width != self.layout_width {
            self.scroll = relayout_keeping_top(
                &mut self.display_list,
                &self.fonts.faces(),
                width,
                self.direction,
                self.scroll,
            );
            self.layout_width = width;
        }
        self.scroll = clamp_scroll(self.scroll, self.display_list.height(), height);
    }

    /// キーに応じてスクロールする (本の `Browser.scrolldown` と、練習問題 2-2 の ↑キー)。
    fn press_key(&mut self, key: &Key) {
        let Key::Named(key) = key else {
            return;
        };
        let Some((_, view_height)) = self.view_size() else {
            return;
        };
        if let Some(scroll) = key_scroll(*key, self.scroll, view_height) {
            self.scroll_to(scroll);
        }
    }

    /// マウスホイールやタッチパッドでスクロールする (練習問題 2-2)。
    fn scroll_wheel(&mut self, delta: MouseScrollDelta) {
        let scale_factor = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        if let Some(amount) = wheel_scroll(delta, scale_factor) {
            self.scroll_to(self.scroll + amount);
        }
    }

    /// スクロール量を `scroll` にする。ページの上端と下端を超えるなら端で止め、
    /// 変わったときだけ描き直す (練習問題 2-2、2-4)。
    fn scroll_to(&mut self, scroll: f32) {
        let Some((_, view_height)) = self.view_size() else {
            return;
        };
        let scroll = clamp_scroll(scroll, self.display_list.height(), view_height);
        if scroll != self.scroll {
            self.scroll = scroll;
            self.request_redraw();
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// エラーを覚えて、イベントループを抜ける。
    fn fail(&mut self, event_loop: &ActiveEventLoop, err: BrowserError) {
        self.error = Some(err);
        event_loop.exit();
    }
}

impl ApplicationHandler for Browser {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(err) = self.open_window(event_loop)
        {
            self.fail(event_loop, err);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(err) = self.draw() {
                    self.fail(event_loop, err);
                }
            }
            // 大きさや拡大率が変わったら (ウィンドウを別の画面に移したときなど)、描き直す。
            // 新しい大きさに合わせて並べ直すのは、描くとき (`draw`)
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }
            // 押し続けたときの繰り返しも、押されたものとして来る。ほかのウィンドウから切り替えた
            // ときに押されたままのキーは、winit が作った押下 (`is_synthetic`) として来るので無視する
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                self.press_key(&event.logical_key);
            }
            WindowEvent::MouseWheel { delta, .. } => self.scroll_wheel(delta),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(close_at) = self.close_at {
            if Instant::now() >= close_at {
                event_loop.exit();
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(close_at));
            }
        }
    }
}

/// 上端が `y`、高さ `height` の単語が、スクロール位置 `scroll` から高さ `view_height` の画面に入るか。
///
/// 本は高さを `VSTEP` とみなすが、第3章からは文字の大きさが単語ごとに違うので、フォントの
/// アセントとディセントから求めた高さを使う。
fn on_screen(y: f32, height: f32, scroll: f32, view_height: f32) -> bool {
    y <= scroll + view_height && y + height >= scroll
}

/// スクロール量を、ページの上端から下端までの範囲に収める (練習問題 2-2、2-4)。
///
/// 下端は、ページの最後 (最後の行の下の余白まで) が画面の下端に来るところ。
/// ページが画面に収まるなら、スクロールしない。
fn clamp_scroll(scroll: f32, page_height: f32, view_height: f32) -> f32 {
    scroll.clamp(0.0, (page_height - view_height).max(0.0))
}

/// キー `key` を押したときの、新しいスクロール量 (ページの範囲に収める前)。
/// スクロールに使わないキーなら `None`。
///
/// ↓↑は `SCROLL_STEP`、PageDown/PageUp は 1 画面分、Home/End はページの上端と下端まで動かす。
fn key_scroll(key: NamedKey, scroll: f32, view_height: f32) -> Option<f32> {
    Some(match key {
        NamedKey::ArrowDown => scroll + SCROLL_STEP,
        NamedKey::ArrowUp => scroll - SCROLL_STEP,
        NamedKey::PageDown => scroll + page_step(view_height),
        NamedKey::PageUp => scroll - page_step(view_height),
        NamedKey::Home => 0.0,
        // 下端を超える値は、範囲に収めるときに下端になる
        NamedKey::End => f32::INFINITY,
        _ => return None,
    })
}

/// マウスホイールを回した量を、スクロールする量 (論理ピクセル、下向きが正) に直す (練習問題 2-2)。
///
/// 本では OS ごとに値の向きと大きさが違うが、winit が上に回したときを正の値にそろえる
/// (Windows は 1 目盛りを 1.0、Linux (X11) はボタン 4/5 を ±1.0 にする)。
/// 上に回したら上に戻るよう、符号を逆にする。横向きの量は使わない。
///
/// 数でない値 (NaN) や無限大なら `None`。winit は X11 で、入力装置が報告する 1 目盛りの大きさで
/// 割るので、それが 0 の装置からは NaN や無限大が来うる (スクロール量が NaN になると何も描けない)。
fn wheel_scroll(delta: MouseScrollDelta, scale_factor: f64) -> Option<f32> {
    let up = match delta {
        // タッチパッドでは 0.3 目盛りのような端数で来るので、その割合だけ動かす
        MouseScrollDelta::LineDelta(_, lines) => lines * SCROLL_STEP,
        // 画素の数で来るのは macOS と Wayland だけ (このブラウザは開かない) だが、
        // 来たら論理ピクセルに直して使う
        MouseScrollDelta::PixelDelta(position) => position.to_logical::<f32>(scale_factor).y,
    };
    up.is_finite().then_some(-up)
}

/// PageUp/PageDown で動かす量。前の画面の最後の行が残るよう、1 画面より 1 行少なくする。
/// 画面が 2 行より低くても、少なくとも 1 行は動かす。
fn page_step(view_height: f32) -> f32 {
    (view_height - VSTEP).max(VSTEP)
}

/// 描画の一覧を幅 `width` で並べ直し、新しいスクロール量を返す (練習問題 2-3)。
///
/// 並べ直す前に画面のいちばん上に見えていた単語 (上端が画面の上端と同じか下にある最初の単語) を
/// 覚えておき、並べ直したあとも、その単語が画面の同じ高さに見えるようにする。
/// 並べ直しても項目の順は変わらないので、その単語は一覧の同じ位置にある。
fn relayout_keeping_top(
    display_list: &mut DisplayList,
    measure: &impl Measure,
    width: f32,
    direction: Direction,
    scroll: f32,
) -> f32 {
    // 一覧は上の行から順に並んでいるので、二分探索で探せる (同じ行の中では、大きな文字の単語ほど
    // 上端が上にあるので、見つかるのは画面の上端に近い行の単語のどれか)
    let items = display_list.items();
    let index = items.partition_point(|item| item.y < scroll);
    let offset = items.get(index).map(|item| item.y - scroll);
    relayout(display_list, measure, width, direction);
    match (offset, display_list.items().get(index)) {
        (Some(offset), Some(item)) => item.y - offset,
        // 画面より下に単語がない (空のページなど) なら、そのまま
        _ => scroll,
    }
}

/// スクロールバー (つまみ) の上端と長さ (練習問題 2-4)。ページが画面に収まるなら `None` (出さない)。
///
/// 長さは、ページ全体のうち画面に見えている割合を、画面の高さに掛けたもの。
/// 位置は、スクロールできる範囲のうちどこまで進んだかの割合で決める。
fn scrollbar(scroll: f32, page_height: f32, view_height: f32) -> Option<(f32, f32)> {
    if page_height <= view_height {
        return None;
    }
    let length = (view_height / page_height * view_height)
        .max(SCROLLBAR_MIN_LENGTH)
        .min(view_height);
    let top = scroll / (page_height - view_height) * (view_height - length);
    Some((top, length))
}

/// ブラウザのウィンドウを動かせなかった理由。
#[derive(Debug)]
pub enum BrowserError {
    /// 文字を描くフォントを読み込めない。
    Font(FontError),
    /// イベントループを作れない、または動かせない。
    EventLoop(EventLoopError),
    /// ウィンドウを開けない。
    Window(OsError),
    /// ウィンドウに描けない。
    Surface(SoftBufferError),
}

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // フォントの失敗はそれ自体が説明になっているので、そのまま見せる
            Self::Font(err) => err.fmt(f),
            Self::EventLoop(_) => write!(f, "ウィンドウのイベントを処理できませんでした"),
            Self::Window(_) => write!(f, "ウィンドウを開けませんでした"),
            Self::Surface(_) => write!(f, "ウィンドウに描けませんでした"),
        }
    }
}

impl Error for BrowserError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Font(err) => err.source(),
            Self::EventLoop(err) => Some(err),
            Self::Window(err) => Some(err),
            Self::Surface(err) => Some(err),
        }
    }
}

impl From<FontError> for BrowserError {
    fn from(err: FontError) -> Self {
        Self::Font(err)
    }
}

impl From<EventLoopError> for BrowserError {
    fn from(err: EventLoopError) -> Self {
        Self::EventLoop(err)
    }
}

impl From<OsError> for BrowserError {
    fn from(err: OsError) -> Self {
        Self::Window(err)
    }
}

impl From<SoftBufferError> for BrowserError {
    fn from(err: SoftBufferError) -> Self {
        Self::Surface(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Font, Metrics};

    #[test]
    fn draws_only_words_on_screen() {
        // 画面の高さ 600、スクロール 100 なら、高さ 20 の単語は、上端が 80 から 700 までのものを描く
        assert!(on_screen(100.0, 20.0, 100.0, 600.0));
        assert!(on_screen(700.0, 20.0, 100.0, 600.0));
        assert!(!on_screen(700.1, 20.0, 100.0, 600.0));
        assert!(on_screen(80.0, 20.0, 100.0, 600.0));
        assert!(!on_screen(79.9, 20.0, 100.0, 600.0));
    }

    #[test]
    fn keeps_scroll_between_top_and_bottom() {
        // ページの高さ 1000、画面の高さ 600 なら、400 までスクロールできる
        assert_eq!(clamp_scroll(-50.0, 1000.0, 600.0), 0.0);
        assert_eq!(clamp_scroll(250.0, 1000.0, 600.0), 250.0);
        assert_eq!(clamp_scroll(500.0, 1000.0, 600.0), 400.0);
        assert_eq!(clamp_scroll(f32::INFINITY, 1000.0, 600.0), 400.0);
        // 画面に収まるページはスクロールしない
        assert_eq!(clamp_scroll(100.0, 300.0, 600.0), 0.0);
        assert_eq!(clamp_scroll(100.0, 0.0, 600.0), 0.0);
    }

    #[test]
    fn maps_keys_to_scroll() {
        assert_eq!(key_scroll(NamedKey::ArrowDown, 200.0, 600.0), Some(300.0));
        assert_eq!(key_scroll(NamedKey::ArrowUp, 200.0, 600.0), Some(100.0));
        assert_eq!(
            key_scroll(NamedKey::PageDown, 200.0, 600.0),
            Some(200.0 + 600.0 - VSTEP)
        );
        assert_eq!(
            key_scroll(NamedKey::PageUp, 800.0, 600.0),
            Some(800.0 - (600.0 - VSTEP))
        );
        assert_eq!(key_scroll(NamedKey::Home, 800.0, 600.0), Some(0.0));
        assert_eq!(key_scroll(NamedKey::End, 800.0, 600.0), Some(f32::INFINITY));
        assert_eq!(key_scroll(NamedKey::Enter, 800.0, 600.0), None);
    }

    #[test]
    fn scrolls_up_when_wheel_turns_up() {
        use winit::dpi::PhysicalPosition;
        use winit::event::MouseScrollDelta::{LineDelta, PixelDelta};
        // 上に 1 目盛り回すと SCROLL_STEP だけ上に戻り、下に半目盛りなら半分だけ下に進む
        assert_eq!(wheel_scroll(LineDelta(0.0, 1.0), 1.0), Some(-SCROLL_STEP));
        assert_eq!(
            wheel_scroll(LineDelta(0.0, -0.5), 1.0),
            Some(SCROLL_STEP / 2.0)
        );
        // 横向きの量は使わない
        assert_eq!(wheel_scroll(LineDelta(3.0, 0.0), 1.0), Some(0.0));
        // 画素で来たら論理ピクセルに直す (拡大率 2 なら半分)
        let pixels = PixelDelta(PhysicalPosition::new(0.0, -40.0));
        assert_eq!(wheel_scroll(pixels, 2.0), Some(20.0));
        // 数でない値や無限大は無視する
        assert_eq!(wheel_scroll(LineDelta(0.0, f32::NAN), 1.0), None);
        assert_eq!(wheel_scroll(LineDelta(0.0, f32::INFINITY), 1.0), None);
    }

    #[test]
    fn pages_by_one_screen_minus_a_line() {
        assert_eq!(page_step(600.0), 600.0 - VSTEP);
        assert_eq!(page_step(20.0), VSTEP);
    }

    #[test]
    fn sizes_scrollbar_by_visible_part() {
        // 画面に収まるなら出さない
        assert_eq!(scrollbar(0.0, 600.0, 600.0), None);
        // ページの 1/4 が見えているなら、つまみは画面の 1/4 (150)
        assert_eq!(scrollbar(0.0, 2400.0, 600.0), Some((0.0, 150.0)));
        // 下端 (1800) までスクロールしたら、つまみの下端が画面の下端に来る
        assert_eq!(scrollbar(1800.0, 2400.0, 600.0), Some((450.0, 150.0)));
        assert_eq!(scrollbar(900.0, 2400.0, 600.0), Some((225.0, 150.0)));
        // とても長いページでも、つまみは最小の長さを保つ
        assert_eq!(
            scrollbar(0.0, 600_000.0, 600.0),
            Some((0.0, SCROLLBAR_MIN_LENGTH))
        );
        assert_eq!(
            scrollbar(599_400.0, 600_000.0, 600.0),
            Some((600.0 - SCROLLBAR_MIN_LENGTH, SCROLLBAR_MIN_LENGTH))
        );
        // 画面がつまみの最小の長さより低ければ、画面の高さに収める
        assert_eq!(scrollbar(0.0, 600.0, 10.0), Some((0.0, 10.0)));
    }

    /// テスト用の測り方。どの文字も幅 8、アセント 12、ディセント 4 (行の高さ 20)。
    struct Fixed;

    impl Measure for Fixed {
        fn measure(&self, text: &str, _: Font) -> f32 {
            text.chars().count() as f32 * 8.0
        }

        fn metrics(&self, _: Font) -> Metrics {
            Metrics {
                ascent: 12.0,
                descent: 4.0,
            }
        }
    }

    #[test]
    fn keeps_top_word_in_place_when_relayout() {
        let body = "word ".repeat(1000);
        let mut display_list = layout(&html::parse(&body), &Fixed, WIDTH, Direction::Ltr);
        // 500 語目の行の上端が、画面の上端から 5 の位置に見えるようにスクロールしておく
        let scroll = display_list.items()[500].y - 5.0;
        let top = display_list.items().partition_point(|item| item.y < scroll);
        assert_eq!(display_list.items()[top].y - scroll, 5.0);
        let before = display_list.items()[top].y;

        // 幅を狭めて並べ直しても、その行の最初の単語は上端から 5 の位置に見える
        let scroll = relayout_keeping_top(&mut display_list, &Fixed, 400.0, Direction::Ltr, scroll);
        assert_eq!(display_list.items()[top].y - scroll, 5.0);
        // 幅 400 では 1 行の単語が減るので、その単語は下の行に移っている
        assert!(display_list.items()[top].y > before);
    }

    #[test]
    fn keeps_scroll_when_nothing_below() {
        let mut display_list = DisplayList::default();
        assert_eq!(
            relayout_keeping_top(&mut display_list, &Fixed, 400.0, Direction::Ltr, 30.0),
            30.0
        );
    }
}
