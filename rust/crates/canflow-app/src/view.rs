//! One analysis window. Multi-window rules live in `canflow_core::session`
//! and are driven by the same shortcuts the product will keep.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use canflow_core::demo::{history_capture, DemoCapture};
use canflow_core::replay::{Playback, Transport};
use canflow_core::timeutil::format_playhead;
use canflow_core::waveform::{self, Gap, Sample, StoredBand, TimeRange};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    ActiveTheme as _, Selectable as _, Sizable as _, Theme, ThemeMode,
};
use gpui_kit::{
    canvas, div, prelude::*, px, rgb, size, AnyWindowHandle, App, Bounds, Context, Entity,
    FocusHandle, Global, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollEvent, SharedString, Styled, Subscription, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowOptions,
};

use crate::capture::{Band, CaptureSession};
use crate::launch::Launch;
use crate::tracks::{self, series_color, AXIS_WIDTH};

struct Shell {
    count: usize,
    next_window: usize,
    views: Vec<WeakEntity<AnalysisWindow>>,
}

impl Global for Shell {}

pub fn run(launch: Launch) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            cx.set_global(Shell {
                count: 0,
                next_window: 0,
                views: Vec::new(),
            });
            open_analysis(cx, launch);
            open_analysis(cx, Launch::default());
            cx.activate(true);
        });
}

fn open_analysis(cx: &mut App, launch: Launch) {
    bump_shell(cx, 1);
    let options = window_options(cx);
    let open = gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| AnalysisWindow::new(window, cx, launch));
        remember_window(cx, view.downgrade());
        view
    });
    cx.spawn(async move |cx| {
        if let Err(error) = open.await {
            eprintln!("打开分析窗口失败：{error}");
            cx.update(|cx| bump_shell(cx, -1));
        }
    })
    .detach();
}

fn window_options(cx: &mut App) -> WindowOptions {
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
    }
}

fn bump_shell(cx: &mut App, delta: isize) {
    if cx.try_global::<Shell>().is_none() {
        cx.set_global(Shell {
            count: 0,
            next_window: 0,
            views: Vec::new(),
        });
    }
    let shell = cx.global_mut::<Shell>();
    if delta >= 0 {
        shell.count += delta as usize;
    } else {
        shell.count = shell.count.saturating_sub((-delta) as usize);
    }
}

fn next_window_id(cx: &mut App) -> usize {
    if cx.try_global::<Shell>().is_none() {
        cx.set_global(Shell {
            count: 0,
            next_window: 0,
            views: Vec::new(),
        });
    }
    let shell = cx.global_mut::<Shell>();
    let id = shell.next_window;
    shell.next_window += 1;
    id
}

fn remember_window(cx: &mut App, view: WeakEntity<AnalysisWindow>) {
    if cx.try_global::<Shell>().is_none() {
        cx.set_global(Shell {
            count: 0,
            next_window: 0,
            views: Vec::new(),
        });
    }
    let shell = cx.global_mut::<Shell>();
    shell.views.retain(|existing| existing.upgrade().is_some());
    shell.views.push(view);
}

fn window_status(status: &str) -> bool {
    status.starts_with("切换到下一个分析窗口")
        || status.starts_with("已打开新的分析窗口")
        || status.starts_with("已关闭一个分析窗口")
        || status == "只有一个分析窗口"
        || status == "至少保留一个分析窗口"
        || status == "当前平台没有返回窗口列表"
}

fn refresh_closed_window_status(cx: &mut App) {
    let remaining = shell_count(cx).max(1);
    let views = cx
        .try_global::<Shell>()
        .map(|shell| shell.views.clone())
        .unwrap_or_default();
    for view in views {
        let _ = view.update(cx, |window, cx| {
            if window_status(&window.status) {
                window.set_status(format!("已关闭一个分析窗口，当前 {remaining} 个。"));
                cx.notify();
            }
        });
    }
}

fn shell_count(cx: &App) -> usize {
    cx.try_global::<Shell>()
        .map(|shell| shell.count)
        .unwrap_or(1)
}

fn live_windows(cx: &App) -> usize {
    // Kit opens windows asynchronously, so the platform stack can lag behind
    // the analysis windows this process has already asked to open.
    let stacked = cx.window_stack().map(|stack| stack.len()).unwrap_or(0);
    stacked.max(cx.windows().len()).max(shell_count(cx))
}

fn open_window_handles(cx: &App) -> Vec<AnyWindowHandle> {
    let mut handles = cx.window_stack().unwrap_or_default();
    for handle in cx.windows() {
        if !handles
            .iter()
            .any(|existing| existing.window_id() == handle.window_id())
        {
            handles.push(handle);
        }
    }
    handles
}

pub(crate) struct AnalysisWindow {
    focus: FocusHandle,
    demo: DemoCapture,
    pub(crate) session: CaptureSession,
    pub(crate) dialogs: crate::editors::Dialogs,
    playback: Playback,
    focused: usize,
    hidden: BTreeSet<String>,
    view: TimeRange,
    show_band: bool,
    measure_armed: bool,
    measures: [Option<f64>; 2],
    status: String,
    focused_once: bool,
    last_tick: Instant,
    window_id: usize,
    plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging_plot: bool,
    drag_origin_x: f32,
    drag_origin_view: TimeRange,
    drag_moved: bool,
    slider: Entity<SliderState>,
    _slider: Subscription,
    _release: gpui_kit::Subscription,
}

impl AnalysisWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>, launch: Launch) -> Self {
        let _ = window;
        let release = cx.on_release(|_this, cx| {
            bump_shell(cx, -1);
            refresh_closed_window_status(cx);
        });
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
        let initial_view = demo.initial_view;
        let domain = demo.domain;
        let slider = cx.new(|_| {
            let nav = waveform::navigator_window(domain, initial_view);
            SliderState::new()
                .min(0.0)
                .max(1000.0)
                .step(1.0)
                .default_value((
                    (nav.left * 1000.0) as f32,
                    ((nav.left + nav.width) * 1000.0) as f32,
                ))
        });
        let slider_sub = cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
            let value = match event {
                SliderEvent::Change(value) | SliderEvent::Release(value) => *value,
            };
            this.apply_slider(value.start(), value.end());
            cx.notify();
        });
        let mut view = AnalysisWindow {
            focus: cx.focus_handle(),
            view: initial_view,
            demo,
            session: CaptureSession::new(),
            dialogs: crate::editors::Dialogs::load(),
            playback,
            focused: 0,
            hidden: BTreeSet::new(),
            show_band: true,
            measure_armed: false,
            measures: [None, None],
            status: "离线回放。可从命令行打开：canflow --blf 记录.blf --dbc 0:数据库.dbc".into(),
            focused_once: false,
            last_tick: Instant::now(),
            window_id: next_window_id(cx),
            plot_bounds: Rc::new(Cell::new(None)),
            dragging_plot: false,
            drag_origin_x: 0.0,
            drag_origin_view: initial_view,
            drag_moved: false,
            slider,
            _slider: slider_sub,
            _release: release,
        };
        view.apply_launch(launch);
        view
    }

    fn apply_launch(&mut self, launch: Launch) {
        if let Some(path) = launch.project {
            let result = self.session.open_project(&path);
            self.note_result(result);
        }
        for (channel, path) in launch.dbc {
            let result = self.session.set_dbc(channel, &path);
            self.note_result(result);
        }
        if let Some(path) = launch.group {
            let result = self.session.import_group(&path);
            self.note_result(result);
        }
        if !launch.blf.is_empty() {
            let result = self.session.set_blf(launch.blf);
            self.note_result(result);
        }
        self.adopt_plan();
    }

    pub(crate) fn note_result(&mut self, result: Result<(), String>) {
        if let Err(error) = result {
            self.status = error;
        } else if !self.session.note.is_empty() {
            self.status = self.session.note.clone();
        }
    }

    fn adopt_plan(&mut self) {
        let Some(plan) = self.session.plan.clone() else {
            return;
        };
        let Some(domain) = plan.domain() else {
            return;
        };
        let mut playback = Playback::new(plan);
        playback.seek(domain.start);
        self.playback = playback;
        let span = domain.span();
        let shown = if span > 6.0 * 3600.0 {
            span * 0.35
        } else {
            span
        };
        self.view = TimeRange {
            start: domain.start,
            end: (domain.start + shown).min(domain.end),
        };
        self.focused = 0;
        self.measures = [None, None];
    }

    fn domain(&self) -> TimeRange {
        self.session.domain().unwrap_or(self.demo.domain)
    }

    fn using_capture(&self) -> bool {
        self.session.has_blf()
    }

    fn playhead(&self) -> f64 {
        self.playback
            .transport
            .at()
            .unwrap_or_else(|| self.domain().start)
    }

    fn focused_samples(&self) -> &[Sample] {
        if self.using_capture() {
            self.session
                .series
                .get(self.focused)
                .map(|series| series.samples.as_slice())
                .unwrap_or(&[])
        } else {
            self.demo
                .signals
                .get(self.focused)
                .map(|signal| signal.samples.as_slice())
                .unwrap_or(&[])
        }
    }

    fn focused_unit(&self) -> &str {
        if self.using_capture() {
            self.session
                .series
                .get(self.focused)
                .map(|series| series.unit.as_str())
                .unwrap_or("")
        } else {
            self.demo
                .signals
                .get(self.focused)
                .map(|signal| signal.unit)
                .unwrap_or("")
        }
    }

    fn focused_gaps(&self) -> Vec<Gap> {
        if self.using_capture() {
            self.session.gaps()
        } else {
            self.demo.gaps.clone()
        }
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
        let snapped = waveform::snap_sample(self.focused_samples(), self.view, timestamp)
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
        let gaps = self.focused_gaps();
        let at = self.playhead();
        let value = waveform::value_at(self.focused_samples(), &gaps, at);
        let reading = match value {
            Some(value) => format!("{value:.1} {}", self.focused_unit()),
            None => "空档".into(),
        };
        let mut text = format!("{} · {reading}", format_playhead(at));
        if let (Some(start), Some(end)) = (self.measures[0], self.measures[1]) {
            text.push_str(&format!(" · 间隔 {:.3} s", waveform::interval(start, end)));
        }
        if matches!(self.playback.transport, Transport::Playing { .. }) {
            text.push_str(" · 回放中");
        }
        if self.session.is_running() && !self.session.note.is_empty() {
            text.push_str(" · ");
            text.push_str(&self.session.note);
        }
        self.status = text;
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.handle_key(event, &mut self.session) {
            self.note_result(Ok(()));
            cx.notify();
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let key = key.as_str();
        let modifiers = event.keystroke.modifiers;
        let ctrl = modifiers.control || modifiers.platform;
        if ctrl && modifiers.shift && key == "n" {
            open_analysis(cx, Launch::default());
            self.set_status(format!(
                "已打开新的分析窗口，当前 {} 个。",
                live_windows(cx)
            ));
        } else if ctrl && !modifiers.shift && key == "w" {
            if live_windows(cx) <= 1 {
                self.set_status("至少保留一个分析窗口");
            } else {
                window.remove_window();
            }
        } else if ctrl && key == "tab" {
            self.cycle_window(window, cx);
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
            self.view = self.domain();
            self.describe_playhead();
        }
        cx.notify();
    }

    fn step_playhead(&mut self, direction: i32) {
        let at = self.playhead();
        let samples = self.focused_samples();
        let next = if direction > 0 {
            samples.iter().find(|sample| sample.t > at + 1e-9)
        } else {
            samples.iter().rev().find(|sample| sample.t < at - 1e-9)
        };
        if let Some(sample) = next {
            let timestamp = sample.t;
            self.playback.seek(timestamp);
            if timestamp < self.view.start || timestamp > self.view.end {
                self.view = waveform::pan_range(
                    self.domain(),
                    self.view,
                    timestamp - (self.view.start + self.view.span() * 0.5),
                );
            }
            self.describe_playhead();
        }
    }

    fn zoom(&mut self, factor: f64) {
        self.view = waveform::zoom_range(self.domain(), self.view, self.playhead(), factor, 30.0);
        self.describe_playhead();
    }

    fn apply_slider(&mut self, start: f32, end: f32) {
        let domain = self.domain();
        if domain.span() <= 0.0 {
            return;
        }
        let mut start_t = domain.start + f64::from(start) / 1000.0 * domain.span();
        let mut end_t = domain.start + f64::from(end) / 1000.0 * domain.span();
        if end_t < start_t {
            std::mem::swap(&mut start_t, &mut end_t);
        }
        if end_t - start_t < 30.0 {
            let mid = (start_t + end_t) * 0.5;
            start_t = mid - 15.0;
            end_t = mid + 15.0;
        }
        start_t = start_t.clamp(domain.start, domain.end);
        end_t = end_t.clamp(domain.start, domain.end);
        if end_t <= start_t {
            self.view = domain;
        } else {
            self.view = TimeRange {
                start: start_t,
                end: end_t,
            };
        }
        self.describe_playhead();
    }

    fn sync_slider(&self, window: &mut Window, cx: &mut Context<Self>) {
        let nav = waveform::navigator_window(self.domain(), self.view);
        let start = (nav.left * 1000.0) as f32;
        let end = ((nav.left + nav.width) * 1000.0) as f32;
        let current = self.slider.read(cx).value();
        if (current.start() - start).abs() < 0.5 && (current.end() - end).abs() < 0.5 {
            return;
        }
        self.slider.update(cx, |state, cx| {
            state.set_value((start, end), window, cx);
        });
    }

    fn signal_key(&self, index: usize) -> String {
        if self.using_capture() {
            self.session
                .series
                .get(index)
                .map(|series| series.key.storage_key())
                .unwrap_or_else(|| format!("capture-{index}"))
        } else {
            self.demo
                .signals
                .get(index)
                .map(|signal| signal.name.to_string())
                .unwrap_or_else(|| format!("demo-{index}"))
        }
    }

    fn signal_count(&self) -> usize {
        if self.using_capture() {
            self.session.series.len()
        } else {
            self.demo.signals.len()
        }
    }

    fn signal_visible(&self, index: usize) -> bool {
        !self.hidden.contains(&self.signal_key(index))
    }

    fn signal_bands(&self, index: usize) -> Vec<StoredBand> {
        if !self.using_capture() {
            return Vec::new();
        }
        self.session
            .series
            .get(index)
            .map(|series| {
                series
                    .bands
                    .iter()
                    .map(|band: &Band| StoredBand {
                        t0: band.t0,
                        t1: band.t1,
                        low: band.low,
                        high: band.high,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn signal_samples(&self, index: usize) -> &[Sample] {
        if self.using_capture() {
            self.session
                .series
                .get(index)
                .map(|series| series.samples.as_slice())
                .unwrap_or(&[])
        } else {
            self.demo
                .signals
                .get(index)
                .map(|signal| signal.samples.as_slice())
                .unwrap_or(&[])
        }
    }

    fn signal_unit(&self, index: usize) -> String {
        if self.using_capture() {
            self.session
                .series
                .get(index)
                .map(|series| series.unit.clone())
                .unwrap_or_default()
        } else {
            self.demo
                .signals
                .get(index)
                .map(|signal| signal.unit.to_string())
                .unwrap_or_default()
        }
    }

    fn signal_name(&self, index: usize) -> String {
        if self.using_capture() {
            self.session
                .series
                .get(index)
                .map(|series| series.key.name.clone())
                .unwrap_or_default()
        } else {
            self.demo
                .signals
                .get(index)
                .map(|signal| signal.name.to_string())
                .unwrap_or_default()
        }
    }

    fn signal_meta(&self, index: usize) -> String {
        if self.using_capture() {
            self.session
                .series
                .get(index)
                .map(|series| format!("CH{} · 0x{:X}", series.key.channel, series.key.frame_id))
                .unwrap_or_default()
        } else {
            "演示".into()
        }
    }

    fn visible_indices(&self) -> Vec<usize> {
        (0..self.signal_count())
            .filter(|index| self.signal_visible(*index))
            .collect()
    }

    fn plot_width(&self) -> f32 {
        self.plot_bounds
            .get()
            .map(|bounds| bounds.size.width / px(1.0))
            .unwrap_or(640.0)
    }

    fn plot_area(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let axis = px(AXIS_WIDTH);
        Bounds {
            origin: gpui_kit::point(bounds.origin.x + axis, bounds.origin.y),
            size: gpui_kit::size((bounds.size.width - axis).max(px(1.0)), bounds.size.height),
        }
    }

    fn plot_width_px(bounds: Bounds<Pixels>) -> f32 {
        ((bounds.size.width / px(1.0)) - AXIS_WIDTH).max(1.0)
    }

    fn x_fraction(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<f32> {
        if bounds.size.width <= px(0.0) {
            return None;
        }
        if position.x < bounds.origin.x {
            return None;
        }
        let fraction = (position.x - bounds.origin.x) / bounds.size.width;
        Some(fraction.clamp(0.0, 1.0))
    }

    fn cycle_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stack = open_window_handles(cx);
        if stack.is_empty() {
            self.set_status("当前平台没有返回窗口列表");
            return;
        }
        if stack.len() < 2 {
            if live_windows(cx) > stack.len() {
                self.set_status("新的分析窗口还在打开");
            } else {
                self.set_status("只有一个分析窗口");
            }
            return;
        }
        let current = window.window_handle();
        let index = stack
            .iter()
            .position(|handle| handle.window_id() == current.window_id())
            .unwrap_or(0);
        let next = stack[(index + 1) % stack.len()];
        let _ = next.update(cx, |_view, next_window, _cx| next_window.activate_window());
        self.set_status(format!(
            "切换到下一个分析窗口（{} / {}）",
            index + 1,
            stack.len()
        ));
    }

    fn pick_blf(&mut self) {
        let Some(files) = rfd::FileDialog::new()
            .set_title("导入 BLF")
            .add_filter("BLF", &["blf"])
            .pick_files()
        else {
            return;
        };
        let result = self.session.set_blf(files);
        self.note_result(result);
        self.adopt_plan();
    }

    fn pick_project(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("打开项目")
            .add_filter("CANFlow 项目", &["json"])
            .pick_file()
        else {
            return;
        };
        let result = self.session.open_project(&path);
        self.note_result(result);
        self.adopt_plan();
    }

    fn save_project_as(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("保存项目")
            .set_file_name("project.canflow.json")
            .add_filter("CANFlow 项目", &["json"])
            .save_file()
        else {
            return;
        };
        let path = ensure_suffix(path, ".canflow.json");
        let result = self.session.save_project(&path);
        self.note_result(result);
    }
}

fn ensure_suffix(path: std::path::PathBuf, suffix: &str) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if text.ends_with(suffix) {
        path
    } else {
        std::path::PathBuf::from(format!("{text}{suffix}"))
    }
}

impl Render for AnalysisWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus, cx);
        }
        let playing = matches!(self.playback.transport, Transport::Playing { .. });
        if self.session.poll() {
            self.session.invalidate();
            if self.session.plan.is_some()
                && self.playback.plan.files.first().map(|file| file.frames)
                    != self
                        .session
                        .plan
                        .as_ref()
                        .and_then(|plan| plan.files.first())
                        .map(|file| file.frames)
            {
                self.adopt_plan();
            }
        }
        if self.using_capture() {
            self.session.refresh(self.view);
        }
        if playing || self.session.is_running() {
            if playing {
                let now = Instant::now();
                let dt = now.duration_since(self.last_tick).as_secs_f64().min(0.1);
                self.last_tick = now;
                let speed = self.domain().span() / 48.0;
                self.playback.advance(dt * speed);
                self.describe_playhead();
            }
            window.request_animation_frame();
        }

        self.sync_slider(window, cx);
        let playhead = self.playhead();
        let reading = waveform::value_at(self.focused_samples(), &self.focused_gaps(), playhead);
        let tracks = self.track_stack(cx);
        let overview = self.overview_bar(cx);

        div()
            .id("analysis")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(rgb(0x141518))
            .text_color(rgb(0xd5d8dc))
            .text_size(px(13.0))
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_key(event, window, cx)
                }),
            )
            .child(self.toolbar(cx))
            .child(
                div().flex_1().child(
                    h_resizable(("analysis-split", self.window_id))
                        .child(
                            resizable_panel()
                                .size(px(260.0))
                                .size_range(px(180.0)..px(420.0))
                                .child(self.signal_list(playhead, cx)),
                        )
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .child(tracks)
                                .child(overview)
                                .into_any_element(),
                        ),
                ),
            )
            .child(self.status_bar(reading))
            .child(crate::editors::layer(self, cx))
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
                    .flex_col()
                    .gap(px(6.0))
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
                            .child(button("import-blf", "导入 BLF", false, cx, |this, cx| {
                                this.pick_blf();
                                cx.notify();
                            }))
                            .child(button("config-dbc", "配置 DBC", false, cx, |this, cx| {
                                this.dialogs.open_mapping(&this.session);
                                cx.notify();
                            }))
                            .child(button(
                                "add-signal",
                                "添加信号",
                                false,
                                cx,
                                |this, cx| {
                                    this.dialogs.open_signals();
                                    cx.notify();
                                },
                            ))
                            .child(button(
                                "open-project",
                                "打开项目",
                                false,
                                cx,
                                |this, cx| {
                                    this.pick_project();
                                    cx.notify();
                                },
                            ))
                            .child(button(
                                "save-project",
                                "保存项目",
                                false,
                                cx,
                                |this, cx| {
                                    this.save_project_as();
                                    cx.notify();
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(button(
                        "play",
                        if playing { "暂停" } else { "回放" },
                        playing,
                        cx,
                        |this, cx| {
                            this.toggle_play();
                            cx.notify();
                        },
                    ))
                    .child(button("stop", "停止", false, cx, |this, cx| {
                        this.session.stop_decode();
                        this.playback.stop();
                        this.playback.seek(this.domain().start);
                        this.set_status("已停止");
                        cx.notify();
                    }))
                    .child(button("zoom-in", "放大", false, cx, |this, cx| {
                        this.zoom(0.8);
                        cx.notify();
                    }))
                    .child(button("zoom-out", "缩小", false, cx, |this, cx| {
                        this.zoom(1.25);
                        cx.notify();
                    }))
                    .child(button("fit", "全程", false, cx, |this, cx| {
                        this.view = this.demo.domain;
                        this.describe_playhead();
                        cx.notify();
                    }))
                    .child(button(
                        "band",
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
                        "measure",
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

    fn signal_list(&self, playhead: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let gaps = self.focused_gaps();
        let theme = cx.theme();
        let mut list = div()
            .id(("signal-list", self.window_id))
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(4.0));
        for index in 0..self.signal_count() {
            let samples = self.signal_samples(index);
            let unit = self.signal_unit(index);
            let name = self.signal_name(index);
            let meta = self.signal_meta(index);
            let key = self.signal_key(index);
            let visible = self.signal_visible(index);
            let value = waveform::value_at(samples, &gaps, playhead);
            let text = match value {
                Some(value) => format!("{value:.1} {unit}"),
                None => "空档".into(),
            };
            let color = series_color(index, cx);
            let active = index == self.focused;
            list = list.child(
                div()
                    .id(("signal-row", index))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        theme.sidebar_accent
                    } else {
                        theme.sidebar
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.focused = index;
                            this.describe_playhead();
                            cx.notify();
                        }),
                    )
                    .child(
                        Checkbox::new(format!("signal-visible-{}-{}", self.window_id, index))
                            .checked(visible)
                            .accessibility_label(format!("显示 {name}"))
                            .on_change(cx.listener({
                                let key = key.clone();
                                move |this, checked, _, cx| {
                                    if *checked {
                                        this.hidden.remove(&key);
                                    } else {
                                        this.hidden.insert(key.clone());
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().w(px(10.0)).h(px(10.0)).rounded(px(2.0)).bg(color))
                    .child(
                        div().flex_1().flex().flex_col().child(name).child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.muted_foreground)
                                .child(meta),
                        ),
                    )
                    .child(div().text_color(theme.foreground).child(text)),
            );
        }
        if self.using_capture() {
            for reference in &self.session.signal_refs {
                let resolved = self
                    .session
                    .active_keys()
                    .iter()
                    .any(|key| key == &reference.key);
                if resolved {
                    continue;
                }
                list = list.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_size(px(11.0))
                        .text_color(theme.warning)
                        .child(format!("未解析 {}", reference.key.name)),
                );
            }
        }
        list
    }

    fn track_stack(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let gaps = self.focused_gaps();
        let view = self.view;
        let width = self.plot_width();
        let visible = self.visible_indices();
        let plot_slot = self.plot_bounds.clone();
        let muted = cx.theme().muted;
        let mut stack = div()
            .id(("tracks", self.window_id))
            .flex_1()
            .relative()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.dragging_plot = true;
                    this.drag_moved = false;
                    this.drag_origin_x = event.position.x / px(1.0);
                    this.drag_origin_view = this.view;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.dragging_plot {
                    return;
                }
                let Some(bounds) = this.plot_bounds.get() else {
                    return;
                };
                let width = Self::plot_width_px(bounds);
                let dx = event.position.x / px(1.0) - this.drag_origin_x;
                if dx.abs() > 3.0 {
                    this.drag_moved = true;
                }
                if this.drag_moved {
                    let delta = -f64::from(dx / width) * this.drag_origin_view.span();
                    this.view = waveform::pan_range(this.domain(), this.drag_origin_view, delta);
                    this.describe_playhead();
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if this.dragging_plot && !this.drag_moved {
                        if let Some(bounds) = this.plot_bounds.get() {
                            if let Some(fraction) =
                                Self::x_fraction(Self::plot_area(bounds), event.position)
                            {
                                this.seek_fraction(fraction);
                            }
                        }
                    }
                    this.dragging_plot = false;
                    this.drag_moved = false;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = match event.delta {
                    gpui_kit::ScrollDelta::Pixels(pixels) => pixels.y / px(1.0),
                    gpui_kit::ScrollDelta::Lines(lines) => lines.y * 16.0,
                };
                if delta.abs() < 0.1 {
                    return;
                }
                let factor = if delta > 0.0 { 0.9 } else { 1.1 };
                this.zoom(factor);
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, _, _| {
                        plot_slot.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        if visible.is_empty() {
            return stack.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .child("勾选左侧信号以显示轨道"),
            );
        }
        let last = visible.len() - 1;
        for (row, index) in visible.into_iter().enumerate() {
            let bands = self.signal_bands(index);
            stack = stack.child(div().flex_1().min_h(px(72.0)).child(tracks::track_row(
                self.window_id,
                index,
                self.signal_samples(index),
                &gaps,
                &bands,
                view,
                width,
                &self.signal_unit(index),
                &self.signal_name(index),
                series_color(index, cx),
                self.show_band,
                row == last,
                true,
                muted,
            )));
        }
        let theme = cx.theme();
        stack.child(tracks::cursor_overlay(
            view,
            self.playhead(),
            self.measures,
            theme.foreground,
            theme.yellow,
        ))
    }

    fn overview_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let gaps = self.focused_gaps();
        let domain = self.domain();
        let focused = self.focused.min(self.signal_count().saturating_sub(1));
        let samples = if self.using_capture() && !self.session.overview.is_empty() {
            self.session.overview.as_slice()
        } else {
            self.signal_samples(focused)
        };
        let color = series_color(focused, cx);
        div()
            .px(px(12.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().h(px(48.0)).child(tracks::overview_chart(
                self.window_id,
                samples,
                &gaps,
                domain,
                self.plot_width(),
                &self.signal_unit(focused),
                &self.signal_name(focused),
                color,
                cx.theme().muted,
            )))
            .child(Slider::new(&self.slider).accessibility_label("可见时间范围"))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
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

pub(crate) fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    cx: &mut Context<AnalysisWindow>,
    on_click: impl Fn(&mut AnalysisWindow, &mut Context<AnalysisWindow>) + 'static,
) -> Button {
    let mut control = Button::new(id).small().label(label).selected(active);
    if active {
        control = control.primary();
    }
    control.on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
}
