//! Phase 1 原生通路验证：双窗共享 Global、标题栏命中、中文字体、滚轮与 BGRA 纹理。
//! 正常启动可打开一张首页预览。--smoke 打开两扇窗并在第二帧后自动退出。
use anyhow::{Context as _, Result};
use asako_core::{DocumentBackend, PageMetrics, Raster, config::AppConfig, tile::*, viewport::*};
use asako_pdf::PdfEngine;
use gpui::{
    App, Bounds, Context, FontWeight, Global, PathPromptOptions, RenderImage, ScrollEvent,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions, div, img, prelude::*,
    px, rgb, size,
};
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

const BAR: f32 = 36.;
struct Shared {
    config: AppConfig,
    opened: usize,
}
impl Global for Shared {}

/// RgbaImage 在此仅为 image::Frame 的存储容器；GPUI 直接取 as_raw 作为 BGRA。
fn image_from(r: Raster) -> Result<Arc<RenderImage>> {
    let buffer =
        image::RgbaImage::from_raw(r.width, r.height, r.bgra).context("无效的 BGRA 像素")?;
    Ok(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

/// 黛青折页，使用两倍分辨率的图像，启动时无需加载 SVG、外部字体或 PDF 引擎。
fn folded_page() -> Arc<RenderImage> {
    let mut bgra = Vec::with_capacity(96 * 112 * 4);
    for y in 0..112 {
        for x in 0..96 {
            let color = if x >= 12 && y < 100 && x - y <= 64 {
                if x > 64 && y < 32 {
                    [0xa8, 0x95, 0x68, 255]
                } else if (30..78).contains(&x)
                    && ((54..58).contains(&y) || (68..72).contains(&y) && x < 63)
                {
                    [0xf3, 0xee, 0xe3, 255]
                } else {
                    [0x7a, 0x62, 0x2b, 255]
                }
            } else if x < 84 && y >= 12 {
                [0xcf, 0xc3, 0xac, 255]
            } else {
                [0; 4]
            };
            bgra.extend(color);
        }
    }
    image_from(Raster {
        width: 96,
        height: 112,
        bgra,
    })
    .unwrap()
}

struct Preview {
    name: String,
    layout: ContinuousLayout,
    view: ViewportState,
    image: Arc<RenderImage>,
}
struct Probe {
    icon: Arc<RenderImage>,
    preview: Option<Preview>,
    status: String,
    loading: bool,
}

async fn first_page(path: PathBuf) -> Result<(PageMetrics, Raster)> {
    let engine = PdfEngine::new()?;
    let meta = engine.open(path).recv().await??;
    let key = RasterKey {
        document: meta.id,
        page: 0,
        rotation: Rotation::R0,
        layer: Layer::Base {
            long_edge: BASE_LONG_EDGE,
        },
    };
    let raster = engine
        .render(
            key,
            Priority::VisibleBase,
            ViewportClock::default().current(),
        )
        .recv()
        .await?;
    engine.close(meta.id).recv().await??;
    Ok((meta.pages[0], raster?))
}

impl Probe {
    fn load(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.status = "正在打开…".into();
        cx.notify();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let task = cx.background_spawn(first_page(path));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.and_then(|(page, b)| Ok((page, image_from(b)?)));
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok((page, image)) => {
                        let layout = ContinuousLayout::new(&[page], 0.);
                        let mut view = ViewportState::default();
                        let bounds = window.viewport_size();
                        let w = f32::from(bounds.width) as f64;
                        let h = f32::from(bounds.height - px(BAR)) as f64;
                        view.zoom_at(
                            &layout,
                            (0., 0.),
                            ((w - 48.) / page.width).min((h - 48.) / page.height),
                        );
                        view.scroll_x = (page.width * view.zoom() - w) / 2.;
                        view.scroll_y = (page.height * view.zoom() - h) / 2.;
                        if let Some(old) = this.preview.replace(Preview {
                            name,
                            layout,
                            view,
                            image,
                        }) {
                            cx.drop_image(old.image, Some(window));
                        }
                        this.status.clear();
                    }
                    Err(e) => this.status = format!("{e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("打开 PDF".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let selected = picker.await.map_err(anyhow::Error::from).and_then(|v| v);
            let _ = this.update_in(cx, |this, window, cx| match selected {
                Ok(Some(files)) => {
                    if let Some(file) = files.into_iter().next() {
                        this.load(file, window, cx);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    this.status = e.to_string();
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        let d = event.delta.pixel_delta(px(20.));
        let cursor = (
            f32::from(event.position.x) as f64,
            f32::from(event.position.y - px(BAR)) as f64,
        );
        p.view.wheel(
            &p.layout,
            cursor,
            (f32::from(d.x) as f64, f32::from(d.y) as f64),
            event.modifiers.control,
            event.modifiers.shift,
            cx.global::<Shared>().config.swap_wheel_zoom,
        );
        // 单页预览至少留一角在画布内；完整阅读器将按连续布局的文档边界处理。
        let b = p.layout.bounds(p.view.zoom());
        let s = window.viewport_size();
        p.view.scroll_x = p
            .view
            .scroll_x
            .clamp(32. - f32::from(s.width) as f64, b.width - 32.);
        p.view.scroll_y = p
            .view
            .scroll_y
            .clamp(32. - f32::from(s.height - px(BAR)) as f64, b.height - 32.);
        cx.notify();
    }
}

fn control(id: &'static str, label: &'static str, action: fn(&mut Window)) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(43.))
        .h(px(BAR))
        .hover(move |s| s.bg(rgb(if id == "close" { 0xf2d6d1 } else { 0xe2ddd2 })))
        .on_click(move |_, window, _| action(window))
        .child(label)
}
impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .preview
            .as_ref()
            .map(|p| format!("{}   ·   首页预览   {:.0}%", p.name, p.view.zoom() * 100.))
            .unwrap_or_else(|| "AsakoView".to_owned());
        let bar = div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(BAR))
            .bg(rgb(0xf4f2ec))
            .border_b_1()
            .border_color(rgb(0xe2ddd2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .window_control_area(WindowControlArea::Drag)
                    .child(img(self.icon.clone()).w(px(15.)).h(px(18.)))
                    .child(div().truncate().text_size(px(13.)).child(title)),
            )
            .when(self.preview.is_some(), |s| {
                s.child(
                    div()
                        .id("another")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0xe3eef3)))
                        .text_color(rgb(0x2b627a))
                        .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)))
                        .child("打开 PDF"),
                )
            })
            .child(control("min", "─", |w| w.minimize_window()))
            .child(control("max", "□", |w| w.zoom_window()))
            .child(control("close", "×", |w| w.remove_window()));
        let mut canvas = div()
            .relative()
            .flex_1()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .on_scroll(cx.listener(Self::scroll));
        if let Some(p) = &self.preview {
            let b = p.layout.bounds(p.view.zoom());
            canvas = canvas.child(
                img(p.image.clone())
                    .absolute()
                    .left(px(-p.view.scroll_x as f32))
                    .top(px(-p.view.scroll_y as f32))
                    .w(px(b.width as f32))
                    .h(px(b.height as f32)),
            );
        } else {
            canvas = canvas
                .child(img(self.icon.clone()).w(px(48.)).h(px(56.)))
                .child(
                    div()
                        .mt_4()
                        .font_family("Georgia")
                        .text_size(px(34.))
                        .child("AsakoView"),
                )
                .child(
                    div()
                        .mt_1()
                        .text_color(rgb(0x6a655d))
                        .child("本地阅读   /   PDF 首页预览"),
                )
                .child(
                    div()
                        .id("open")
                        .mt_6()
                        .rounded_lg()
                        .bg(rgb(0x2b627a))
                        .px_6()
                        .py_2()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x21536a)))
                        .active(|s| s.bg(rgb(0x1b4155)))
                        .text_color(rgb(0xfaf9f5))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)))
                        .child("打开 PDF"),
                );
        }
        if !self.status.is_empty() {
            canvas = canvas.child(
                div()
                    .absolute()
                    .bottom_4()
                    .mx_4()
                    .px_3()
                    .py_2()
                    .bg(rgb(0xfaf9f5))
                    .rounded_md()
                    .child(self.status.clone()),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .bg(rgb(0xece9e2))
            .text_color(rgb(0x1e1d1a))
            .child(bar)
            .child(canvas)
    }
}

/// 通过真正窗口的事件分发验证修饰键，而不是直接调用视口算法。
/// 用固定尺寸色卡排除文件选择、字体和磁盘速度对输入测试的影响。
fn check_window(window: &mut Window, cx: &mut App, entity: &gpui::Entity<Probe>) -> bool {
    use gpui::{Modifiers, PlatformInput, ScrollDelta, point};
    let wheel = |ctrl, lines| {
        PlatformInput::Scroll(ScrollEvent {
            position: point(px(100.), px(BAR + 100.)),
            modifiers: Modifiers {
                control: ctrl,
                ..Default::default()
            },
            delta: ScrollDelta::Lines(point(0., lines)),
            ..Default::default()
        })
    };
    window.dispatch_event(wheel(false, -1.), cx);
    window.dispatch_event(wheel(true, 18.), cx);
    let preview = entity.update(cx, |probe, _| probe.preview.take()).unwrap();
    let v = preview.view;
    // 先向下 20 px；以 (100,100) 放大两倍后，滚动位置应为 (100,140)。
    cx.drop_image(preview.image, Some(window));
    cx.global::<Shared>().opened == 2 && v.zoom() == 2. && v.scroll_x == 100. && v.scroll_y == 140.
}

fn main() -> Result<()> {
    let arg = std::env::args_os().nth(1);
    let smoke = arg.as_deref() == Some(std::ffi::OsStr::new("--smoke"));
    let path = arg.filter(|_| !smoke).map(PathBuf::from);
    let completed = Rc::new(Cell::new(0));
    let outcome = completed.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            cx.set_global(Shared {
                config: AppConfig::default(),
                opened: 0,
            });
            for i in 0..if smoke { 2 } else { 1 } {
                let path = path.clone();
                let mut bounds = Bounds::centered(None, size(px(840.), px(640.)), cx);
                bounds.origin.x += px(i as f32 * 40.);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(400.), px(300.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("AsakoView".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let done = outcome.clone();
                let opening = cx.open_window(options, move |window, cx| {
                    cx.global_mut::<Shared>().opened += 1;
                    let entity = cx.new(|cx| {
                        cx.on_release(|this: &mut Probe, cx| {
                            cx.drop_image(this.icon.clone(), None);
                            if let Some(preview) = this.preview.take() {
                                cx.drop_image(preview.image, None);
                            }
                        })
                        .detach();
                        let mut view = Probe {
                            icon: folded_page(),
                            preview: smoke.then(|| Preview {
                                name: "滚轮测试".into(),
                                layout: ContinuousLayout::new(
                                    &[PageMetrics {
                                        width: 384.,
                                        height: 448.,
                                    }],
                                    0.,
                                ),
                                view: ViewportState::default(),
                                image: folded_page(),
                            }),
                            status: String::new(),
                            loading: false,
                        };
                        if let Some(file) = path {
                            view.load(file, window, cx);
                        }
                        view
                    });
                    if smoke {
                        let probe = entity.clone();
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |window, cx| {
                                if check_window(window, cx, &probe) {
                                    done.set(done.get() + 1);
                                }
                                window.remove_window();
                            });
                        });
                    }
                    entity
                });
                cx.spawn(async move |cx| {
                    if let Err(e) = opening.await {
                        eprintln!("窗口创建失败：{e:#}");
                        cx.update(|cx| cx.quit());
                    }
                })
                .detach();
            }
        });
    if smoke {
        anyhow::ensure!(completed.get() == 2, "未完成双窗验证");
        println!(
            "GPUI: 2 windows, shared Global, second frames, scroll + Ctrl anchor + drop_image OK"
        );
    }
    Ok(())
}
