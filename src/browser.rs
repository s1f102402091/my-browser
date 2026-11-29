//! ブラウザのウィンドウ (本の `Browser` クラス)。
//!
//! ウィンドウを開き、ページを読み込んで文字を並べ、描き、↓キーでスクロールする。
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
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::canvas::{BLACK, Canvas, WHITE};
use crate::client::Client;
use crate::font::{Font, FontError};
use crate::layout::{DisplayItem, HEIGHT, VSTEP, WIDTH, layout};
use crate::lex::lex;
use crate::url::{RequestError, Url};

/// ↓キーを 1 回押したときにスクロールする量 (本の `SCROLL_STEP`)。
const SCROLL_STEP: f32 = 100.0;

/// 文字の大きさ (論理ピクセル)。本で使う tkinter の既定のフォント (Windows では 9 ポイント、
/// 約 12 ピクセル) に合わせる。日本語の文字も、横の間隔 `HSTEP` (13) に収まる。
const FONT_SIZE: f32 = 12.0;

/// ウィンドウ。softbuffer の描画先と共有するので `Rc` で持つ。
type SharedWindow = Rc<Window>;

/// ブラウザ。ページの読み込みに使う接続とキャッシュ (`Client`) も持つ。
pub struct Browser {
    client: Client,
    font: Font,
    /// 描画の一覧 (本の `self.display_list`)。描くたび (スクロールのたび) に使うので、
    /// 読み込んだページの本文や `lex` の結果より長く持つ。そのため借用ではなく所有する。
    display_list: Vec<DisplayItem>,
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
    pub fn new() -> Result<Self, BrowserError> {
        Ok(Self {
            client: Client::default(),
            font: Font::load()?,
            display_list: Vec::new(),
            scroll: 0.0,
            window: None,
            surface: None,
            close_after: None,
            close_at: None,
            error: None,
        })
    }

    /// ページを読み込み、文字を並べる (本の `Browser.load`)。
    pub fn load(&mut self, url: &Url) -> Result<(), RequestError> {
        let page = url.request(&mut self.client)?;
        // view-source: なら、HTML をタグも含めてそのまま並べる (練習問題 1-5)
        self.display_list = if url.is_view_source() {
            layout(&page.body)
        } else {
            layout(&lex(&page.body))
        };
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
        // 見えないウィンドウには描画の合図 (RedrawRequested) が来ないので、自分で描いてから見せる
        self.draw()?;
        window.set_visible(true);
        self.close_at = self.close_after.map(|after| Instant::now() + after);
        Ok(())
    }

    /// 描画の一覧のうち、画面に入る文字を描く (本の `Browser.draw`)。
    fn draw(&mut self) -> Result<(), BrowserError> {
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
        let view_height = size.height as f32 / scale;
        {
            let mut canvas = Canvas::new(&mut buffer, size.width as usize, size.height as usize);
            canvas.clear(WHITE);
            let face = self.font.face();
            for item in &self.display_list {
                // 画面の外の文字は描かない (本の「描画を速くする」)
                if !on_screen(item.y, self.scroll, view_height) {
                    continue;
                }
                canvas.draw_char(
                    &face,
                    item.c,
                    item.x * scale,
                    (item.y - self.scroll) * scale,
                    FONT_SIZE * scale,
                    BLACK,
                );
            }
        }
        buffer.present()?;
        Ok(())
    }

    /// 下にスクロールする (本の `Browser.scrolldown`)。
    fn scroll_down(&mut self) {
        self.scroll += SCROLL_STEP;
        self.request_redraw();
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
            // 大きさや拡大率が変わったら (ウィンドウを別の画面に移したときなど)、描き直す
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::ArrowDown) =>
            {
                self.scroll_down();
            }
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

/// 高さ `VSTEP` の行が、スクロール位置 `scroll` から高さ `view_height` の画面に入るか。
fn on_screen(y: f32, scroll: f32, view_height: f32) -> bool {
    y <= scroll + view_height && y + VSTEP >= scroll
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

    #[test]
    fn draws_only_lines_on_screen() {
        // 画面の高さ 600、スクロール 100 なら、y が 82 (= 100 - VSTEP) から 700 までの行を描く
        assert!(on_screen(100.0, 100.0, 600.0));
        assert!(on_screen(700.0, 100.0, 600.0));
        assert!(!on_screen(700.1, 100.0, 600.0));
        assert!(on_screen(82.0, 100.0, 600.0));
        assert!(!on_screen(81.9, 100.0, 600.0));
    }
}
