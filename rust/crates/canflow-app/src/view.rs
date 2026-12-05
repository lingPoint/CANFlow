//! One analysis window. Multi-window rules live in `canflow_core::session`
//! and are driven by the same shortcuts the product will keep.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use canflow_core::demo::{history_capture, DemoCapture};
use canflow_core::replay::{Playback, Transport};
use canflow_core::session::{KeepOneWindow, Workspace};
use canflow_core::timeutil::{format_axis, format_playhead};
use canflow_core::waveform::{self, even_ticks, TimeRange};
use gpui::{
    canvas, div, prelude::*, px, rgb, size, App, Application, Bounds, Context, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Render, ScrollWheelEvent, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

use crate::paint::{self, series_color};

pub fn run() {
    Application::new().run(|cx: &mut App| {
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("CANFlow 分析".into()),
                    ..Default::default()
                }),
                focus: true,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.0), px(720.0)),
                    cx,
                ))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| AnalysisWindow::new(window, cx)),
        )
        .unwrap();
        cx.activate(true);
    });
}

struct AnalysisWindow {
    focus: FocusHandle,
    demo: DemoCapture,
    playback: Playback,
    workspace: Workspace,
    focused: usize,
    view: TimeRange,
    show_band: bool,
    measure_armed: bool,
    measures: [Option<f64>; 2],
    status: String,
    focused_once: bool,
    last_tick: Instant,
    plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    nav_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging_nav: bool,
}

impl AnalysisWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let demo = history_capture();
        let plan = canflow_core::replay::plan_replays(vec![canflow_core::replay::CaptureFile {
            path: "demo://history".into(),
            first: demo.domain.start,
            last: demo.domain.end,
            frames: demo.signals[0].samples.len() as u64,
            channels: vec![0],
            max_payloads: Vec::new(),
        }])
        .expect("demo capture is a single finite file");
        let mut playback = Playback::new(plan);
        playback.seek(demo.initial_playhead);
        let view = AnalysisWindow {
            focus: cx.focus_handle(),
            view: demo.initial_view,
            demo,
            playback,
            workspace: Workspace::single(),
            focused: 0,
            show_band: true,
            measure_armed: false,
            measures: [None, None],
            status: "离线回放。播放头是当前查看时刻，不是实时采集。".into(),
            focused_once: false,
            last_tick: Instant::now(),
            plot_bounds: Rc::new(Cell::new(None)),
            nav_bounds: Rc::new(Cell::new(None)),
            dragging_nav: false,
        };
        let _ = window;
        view
    }

    fn playhead(&self) -> f64 {
        self.playback
            .transport
            .at()
            .unwrap_or(self.demo.initial_playhead)
    }

    fn set_status(&mut self, text: impl Into<String>) {
        self.status = text.into();
    }

    fn toggle_play(&mut self) {
        match self.playback.transport {
            Transport::Playing { .. } => {
                self.playback.pause();
                self.set_status("已暂停");
            }
            _ => {
                self.playback.play();
                self.last_tick = Instant::now();
                self.set_status("回放中");
            }
        }
    }

    fn seek_fraction(&mut self, fraction: f32) {
        let timestamp = self.view.start + self.view.span() * f64::from(fraction.clamp(0.0, 1.0));
        self.seek_timestamp(timestamp);
    }

    fn seek_timestamp(&mut self, timestamp: f64) {
        let signal = &self.demo.signals[self.focused];
        let snapped = waveform::snap_sample(signal.samples.as_slice(), self.view, timestamp)
            .map(|sample| sample.t)
            .unwrap_or(timestamp);
        if self.measure_armed {
            if self.measures[0].is_none() || self.measures[1].is_some() {
                self.measures = [Some(snapped), None];
            } else {
                self.measures[1] = Some(snapped);
            }
        }
        self.playback.seek(snapped);
        self.describe_playhead();
    }

    fn describe_playhead(&mut self) {
        let signal = &self.demo.signals[self.focused];
        let at = self.playhead();
        let value = waveform::value_at(&signal.samples, &self.demo.gaps, at);
        let reading = match value {
            Some(value) => format!("{value:.1} {}", signal.unit),
            None => "空档".into(),
        };
        let mut text = format!("{} · {reading}", format_playhead(at));
        if let (Some(start), Some(end)) = (self.measures[0], self.measures[1]) {
            text.push_str(&format!(" · 间隔 {:.3} s", waveform::interval(start, end)));
        }
        if matches!(self.playback.transport, Transport::Playing { .. }) {
            text.push_str(" · 回放中");
        }
        self.status = text;
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let key = key.as_str();
        let modifiers = event.keystroke.modifiers;
        let ctrl = modifiers.control || modifiers.platform;
        if ctrl && modifiers.shift && key == "n" {
            let id = self.workspace.open();
            self.set_status(format!(
                "已增加分析窗口 {}。本里程碑仍绘制一个视窗，会话里现在有 {} 个窗口。",
                id.0,
                self.workspace.len()
            ));
        } else if ctrl && !modifiers.shift && key == "w" {
            match self.workspace.close_active() {
                Ok(id) => self.set_status(format!(
                    "已关闭分析窗口 {}，剩余 {} 个。",
                    id.0,
                    self.workspace.len()
                )),
                Err(KeepOneWindow) => self.set_status("至少保留一个分析窗口"),
            }
        } else if ctrl && key == "tab" {
            self.workspace.cycle();
            self.set_status(format!(
                "当前分析窗口 {} / {}",
                self.workspace.active_index() + 1,
                self.workspace.len()
            ));
        } else if key == "left" || key == "right" {
            self.step_playhead(if key == "right" { 1 } else { -1 });
        } else if key == "space" {
            self.toggle_play();
        } else if key == "minus" || key == "-" {
            self.zoom(1.25);
        } else if key == "equals" || key == "equal" || key == "+" {
            self.zoom(0.8);
        } else if key == "0" || key == "escape" {
            if key == "escape" {
                self.measures = [None, None];
                self.measure_armed = false;
            }
            self.view = self.demo.domain;
            self.describe_playhead();
        }
        cx.notify();
    }

    fn step_playhead(&mut self, direction: i32) {
        let signal = &self.demo.signals[self.focused];
        let at = self.playhead();
        let next = if direction > 0 {
            signal.samples.iter().find(|sample| sample.t > at + 1e-9)
        } else {
            signal
                .samples
                .iter()
                .rev()
                .find(|sample| sample.t < at - 1e-9)
        };
        if let Some(sample) = next {
            self.playback.seek(sample.t);
            if sample.t < self.view.start || sample.t > self.view.end {
                self.view = waveform::pan_range(
                    self.demo.domain,
                    self.view,
                    sample.t - (self.view.start + self.view.span() * 0.5),
                );
            }
            self.describe_playhead();
        }
    }

    fn zoom(&mut self, factor: f64) {
        self.view =
            waveform::zoom_range(self.demo.domain, self.view, self.playhead(), factor, 30.0);
        self.describe_playhead();
    }

    fn pan_navigator(&mut self, fraction: f32) {
        let nav = waveform::navigator_window(self.demo.domain, self.view);
        let start = (f64::from(fraction) - f64::from(nav.width) * 0.5)
            .clamp(0.0, 1.0 - f64::from(nav.width));
        let domain = self.demo.domain.span();
        let new_start = self.demo.domain.start + start * domain;
        self.view = waveform::pan_range(self.demo.domain, self.view, new_start - self.view.start);
    }
}

impl Render for AnalysisWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus);
        }
        if matches!(self.playback.transport, Transport::Playing { .. }) {
            let now = Instant::now();
            let dt = now.duration_since(self.last_tick).as_secs_f64().min(0.1);
            self.last_tick = now;
            let speed = self.demo.domain.span() / 48.0;
            self.playback.advance(dt * speed);
            self.describe_playhead();
            window.request_animation_frame();
        }

        let demo = self.demo.clone();
        let focused = self.focused.min(demo.signals.len().saturating_sub(1));
        let signal = demo.signals[focused].clone();
        let view = self.view;
        let playhead = self.playhead();
        let show_band = self.show_band;
        let measures = self.measures;
        let color = series_color(signal.color_index);
        let plot_slot = self.plot_bounds.clone();
        let ticks = even_ticks(view, 5);
        let reading = waveform::value_at(&signal.samples, &demo.gaps, playhead);

        div()
            .id("analysis")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x141518))
            .text_color(rgb(0xd5d8dc))
            .text_size(px(13.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)))
            .child(self.toolbar(cx))
            .child(self.chips(playhead, cx))
            .child(
                div()
                    .flex_1()
                    .mx(px(16.0))
                    .rounded_lg()
                    .bg(rgb(0x1b1d21))
                    .border_1()
                    .border_color(rgb(0x2c3138))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .relative()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                    if let Some(bounds) = this.plot_bounds.get() {
                                        if let Some(fraction) =
                                            paint::x_fraction(bounds, event.position)
                                        {
                                            this.seek_fraction(fraction);
                                            cx.notify();
                                        }
                                    }
                                }),
                            )
                            .on_scroll_wheel(cx.listener(
                                |this, event: &ScrollWheelEvent, _, cx| {
                                    let delta = match event.delta {
                                        gpui::ScrollDelta::Pixels(pixels) => pixels.y / px(1.0),
                                        gpui::ScrollDelta::Lines(lines) => lines.y * 16.0,
                                    };
                                    if delta.abs() < 0.1 {
                                        return;
                                    }
                                    let factor = if delta > 0.0 { 0.9 } else { 1.1 };
                                    this.zoom(factor);
                                    cx.notify();
                                },
                            ))
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        plot_slot.set(Some(bounds));
                                    },
                                    move |bounds, _, window, _| {
                                        paint::paint_series(
                                            bounds,
                                            window,
                                            &signal.samples,
                                            &demo.gaps,
                                            view,
                                            playhead,
                                            show_band,
                                            measures,
                                            color,
                                        );
                                    },
                                )
                                .size_full(),
                            ),
                    )
                    .child(self.tick_row(&ticks))
                    .child(self.navigator(cx)),
            )
            .child(self.status_bar(reading))
    }
}

impl AnalysisWindow {
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let playing = matches!(self.playback.transport, Transport::Playing { .. });
        div()
            .px(px(16.0))
            .pt(px(12.0))
            .pb(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().text_size(px(16.0)).child("CANFlow"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(0x8b919a))
                            .child("离线波形"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(button(
                        if playing { "暂停" } else { "回放" },
                        playing,
                        cx,
                        |this, cx| {
                            this.toggle_play();
                            cx.notify();
                        },
                    ))
                    .child(button("停止", false, cx, |this, cx| {
                        this.playback.stop();
                        this.playback.seek(this.demo.domain.start);
                        this.set_status("已停止");
                        cx.notify();
                    }))
                    .child(button("放大", false, cx, |this, cx| {
                        this.zoom(0.8);
                        cx.notify();
                    }))
                    .child(button("缩小", false, cx, |this, cx| {
                        this.zoom(1.25);
                        cx.notify();
                    }))
                    .child(button("全程", false, cx, |this, cx| {
                        this.view = this.demo.domain;
                        this.describe_playhead();
                        cx.notify();
                    }))
                    .child(button(
                        if self.show_band {
                            "最小–最大 开"
                        } else {
                            "最小–最大 关"
                        },
                        self.show_band,
                        cx,
                        |this, cx| {
                            this.show_band = !this.show_band;
                            cx.notify();
                        },
                    ))
                    .child(button(
                        if self.measure_armed {
                            "测量间隔 开"
                        } else {
                            "测量间隔"
                        },
                        self.measure_armed,
                        cx,
                        |this, cx| {
                            this.measure_armed = !this.measure_armed;
                            if !this.measure_armed {
                                this.measures = [None, None];
                            }
                            cx.notify();
                        },
                    )),
            )
    }

    fn chips(&self, playhead: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().px(px(16.0)).pb(px(8.0)).flex().gap(px(8.0));
        for (index, signal) in self.demo.signals.iter().enumerate() {
            let value = waveform::value_at(&signal.samples, &self.demo.gaps, playhead);
            let text = match value {
                Some(value) => format!("{value:.1} {}", signal.unit),
                None => "空档".into(),
            };
            let active = index == self.focused;
            let color = series_color(signal.color_index);
            row = row.child(
                div()
                    .id(("chip", index))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded_md()
                    .bg(if active { rgb(0x262a30) } else { rgb(0x1b1d21) })
                    .border_1()
                    .border_color(if active { rgb(0x3c434c) } else { rgb(0x2a2e34) })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.focused = index;
                            this.describe_playhead();
                            cx.notify();
                        }),
                    )
                    .child(div().w(px(10.0)).h(px(10.0)).rounded(px(2.0)).bg(color))
                    .child(signal.name.to_string())
                    .child(div().text_color(rgb(0xf2f4f6)).child(text)),
            );
        }
        row
    }

    fn tick_row(&self, ticks: &[f64]) -> impl IntoElement {
        let mut row = div()
            .h(px(22.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .text_color(rgb(0x8b919a));
        for tick in ticks {
            row = row.child(format_axis(*tick, self.view.span()));
        }
        row
    }

    fn navigator(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let demo = self.demo.clone();
        let signal = demo.signals[self.focused.min(demo.signals.len() - 1)].clone();
        let view = self.view;
        let color = series_color(signal.color_index);
        let nav_slot = self.nav_bounds.clone();
        div()
            .px(px(12.0))
            .pb(px(12.0))
            .h(px(52.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_md()
                    .bg(rgb(0x262a30))
                    .text_size(px(12.0))
                    .child("全程"),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(36.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.dragging_nav = true;
                            if let Some(bounds) = this.nav_bounds.get() {
                                if let Some(fraction) = paint::x_fraction(bounds, event.position) {
                                    this.pan_navigator(fraction);
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        if !this.dragging_nav {
                            return;
                        }
                        if let Some(bounds) = this.nav_bounds.get() {
                            if let Some(fraction) = paint::x_fraction(bounds, event.position) {
                                this.pan_navigator(fraction);
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.dragging_nav = false;
                            cx.notify();
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                nav_slot.set(Some(bounds));
                            },
                            move |bounds, _, window, _| {
                                paint::paint_navigator(
                                    bounds,
                                    window,
                                    &signal.samples,
                                    demo.domain,
                                    view,
                                    color,
                                );
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(0xb7bdc4))
                    .child(format_playhead(self.playhead())),
            )
    }

    fn status_bar(&self, reading: Option<f64>) -> impl IntoElement {
        let _ = reading;
        div()
            .px(px(16.0))
            .py(px(8.0))
            .text_size(px(12.0))
            .text_color(rgb(0x9aa1a9))
            .child(self.status.clone())
    }
}

fn button(
    label: &'static str,
    active: bool,
    cx: &mut Context<AnalysisWindow>,
    on_click: impl Fn(&mut AnalysisWindow, &mut Context<AnalysisWindow>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .px(px(10.0))
        .py(px(4.0))
        .rounded_md()
        .text_size(px(12.0))
        .bg(if active { rgb(0x1d3a42) } else { rgb(0x262a30) })
        .cursor_pointer()
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| on_click(this, cx)),
        )
}
