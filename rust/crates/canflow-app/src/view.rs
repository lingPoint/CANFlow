//! One analysis pane. The main window stacks these panes; multi-window
//! rules live in `canflow_core::session`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use canflow_core::blf::RecordedFrame;
use canflow_core::replay::{Playback, ReplayPlan, Transport};
use canflow_core::session::WindowId;
use canflow_core::timeutil::{format_clock_fraction, format_playhead};
use canflow_core::waveform::{self, Gap, Sample, StoredBand, TimeRange};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    switch::Switch,
    tag::Tag,
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, ThemeMode, WindowExt as _,
};
use gpui_kit::{
    canvas, div, prelude::*, px, App, Bounds, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, Render, ScrollEvent, Styled, Subscription, Window,
};

use crate::capture::{Band, CaptureSession, ImportEvent};
use crate::chrome;
use crate::launch::Launch;
use crate::tracks::{self, series_color, TimeLabels, AXIS_WIDTH, RIGHT_GUTTER};

pub(crate) struct AnalysisWindow {
    focus: FocusHandle,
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
    active: bool,
    last_tick: Instant,
    window_id: usize,
    plot_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging_plot: bool,
    drag_origin_x: f32,
    drag_origin_view: TimeRange,
    drag_moved: bool,
    slider: Entity<SliderState>,
    pub(crate) show_display: bool,
    pub(crate) show_files: bool,
    pub(crate) show_raw: bool,
    time_relative: bool,
    raw_frames: Vec<RecordedFrame>,
    raw_note: String,
    _slider: Subscription,
}

impl AnalysisWindow {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        launch: Launch,
        window_id: WindowId,
    ) -> Self {
        let playback = Playback::new(ReplayPlan {
            files: Vec::new(),
            gaps: Vec::new(),
        });
        let initial_view = TimeRange {
            start: 0.0,
            end: 1.0,
        };
        let domain = initial_view;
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
            session: CaptureSession::new(),
            dialogs: crate::editors::Dialogs::new(window, cx),
            playback,
            focused: 0,
            hidden: BTreeSet::new(),
            show_band: false,
            measure_armed: false,
            measures: [None, None],
            status: "离线回放。可从命令行打开：canflow --blf 记录.blf --dbc 0:数据库.dbc".into(),
            active: false,
            last_tick: Instant::now(),
            window_id: window_id.0 as usize,
            plot_bounds: Rc::new(Cell::new(None)),
            dragging_plot: false,
            drag_origin_x: 0.0,
            drag_origin_view: initial_view,
            drag_moved: false,
            slider,
            show_display: false,
            show_files: false,
            show_raw: false,
            time_relative: false,
            raw_frames: Vec::new(),
            raw_note: String::new(),
            _slider: slider_sub,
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
            let result = self.session.begin_blf_import(launch.blf);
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

    pub(crate) fn id(&self) -> usize {
        self.window_id
    }

    pub(crate) fn status_line(&self) -> &str {
        &self.status
    }

    pub(crate) fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    pub(crate) fn is_playing(&self) -> bool {
        matches!(self.playback.transport, Transport::Playing { .. })
    }

    pub(crate) fn is_paused(&self) -> bool {
        matches!(self.playback.transport, Transport::Paused { .. })
    }

    pub(crate) fn is_stopped(&self) -> bool {
        matches!(self.playback.transport, Transport::Stopped)
    }

    pub(crate) fn has_capture(&self) -> bool {
        self.using_capture()
    }

    pub(crate) fn decoding(&self) -> bool {
        self.session.is_running()
    }

    pub(crate) fn importing(&self) -> bool {
        self.session.importing()
    }

    pub(crate) fn playhead_reading(&self) -> Option<f64> {
        self.held_reading(self.focused, self.playhead())
    }

    fn held_reading(&self, index: usize, timestamp: f64) -> Option<f64> {
        if self
            .focused_gaps()
            .iter()
            .any(|gap| gap.contains(timestamp))
        {
            return None;
        }
        let key = self.signal_key(index);
        self.session
            .sample_store()
            .held_value(&key, timestamp)
            .ok()
            .flatten()
    }

    pub(crate) fn start_replay(&mut self) {
        if !self.is_playing() {
            self.toggle_play();
        }
    }

    pub(crate) fn pause_replay(&mut self) {
        if self.is_playing() {
            self.toggle_play();
        }
    }

    pub(crate) fn stop_replay(&mut self) {
        self.session.stop_decode();
        self.playback.stop();
        self.playback.seek(self.domain().start);
        self.set_status("已停止");
    }

    pub(crate) fn toggle_files(&mut self) {
        self.show_files = !self.show_files;
        self.show_display = false;
        self.show_raw = false;
    }

    pub(crate) fn toggle_display(&mut self) {
        self.show_display = !self.show_display;
        self.show_files = false;
        self.show_raw = false;
    }

    pub(crate) fn toggle_raw(&mut self, cx: &mut Context<Self>) {
        self.show_raw = !self.show_raw;
        self.show_display = false;
        self.show_files = false;
        if self.show_raw {
            self.load_raw_frames(cx);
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
        self.session.domain().unwrap_or(TimeRange {
            start: 0.0,
            end: 1.0,
        })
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

    fn focused_unit(&self) -> &str {
        self.session
            .series
            .get(self.focused)
            .map(|series| series.unit.as_str())
            .unwrap_or("")
    }

    fn focused_gaps(&self) -> Vec<Gap> {
        if self.using_capture() {
            self.session.gaps()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn set_status(&mut self, text: impl Into<String>) {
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
        let snapped = self
            .session
            .sample_store()
            .nearest_sample(
                &self.signal_key(self.focused),
                timestamp,
                self.view.start,
                self.view.end,
            )
            .ok()
            .flatten()
            .map(|sample| sample.0)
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
        let at = self.playhead();
        let value = self.held_reading(self.focused, at);
        let reading = match value {
            Some(value) => format!("{value:.1} {}", self.focused_unit()),
            None => "空档".into(),
        };
        let mut text = format!("{} · {reading}", self.format_time(at));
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

    pub(crate) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let key = key.as_str();
        let modifiers = event.keystroke.modifiers;
        let ctrl = modifiers.control || modifiers.platform;
        if ctrl {
            return;
        }
        if key == "left" || key == "right" {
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
        } else {
            return;
        }
        cx.notify();
        cx.stop_propagation();
    }

    fn step_playhead(&mut self, direction: i32) {
        let at = self.playhead();
        let next = self
            .session
            .sample_store()
            .neighbor_sample(&self.signal_key(self.focused), at, direction > 0)
            .ok()
            .flatten();
        if let Some((timestamp, _)) = next {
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

    fn min_view_span(&self) -> f64 {
        let span = self.domain().span();
        if span <= 0.0 {
            0.0
        } else {
            // One millisecond is short enough to separate ordinary CAN frames.
            0.001_f64.min(span)
        }
    }

    fn zoom(&mut self, factor: f64) {
        self.view = waveform::zoom_range(
            self.domain(),
            self.view,
            self.playhead(),
            factor,
            self.min_view_span(),
        );
        self.describe_playhead();
    }

    fn apply_wheel(&mut self, event: &ScrollEvent) -> bool {
        let delta = match event.delta {
            gpui_kit::ScrollDelta::Pixels(pixels) => pixels.y / px(1.0),
            gpui_kit::ScrollDelta::Lines(lines) => lines.y * 16.0,
        };
        if delta.abs() < 0.1 || !self.using_capture() {
            return false;
        }
        let factor = if delta > 0.0 { 0.9 } else { 1.1 };
        self.zoom(factor);
        true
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
        let min_span = self.min_view_span();
        if end_t - start_t < min_span {
            let mid = (start_t + end_t) * 0.5;
            start_t = mid - min_span * 0.5;
            end_t = mid + min_span * 0.5;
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
        self.session
            .series
            .get(index)
            .map(|series| series.key.storage_key())
            .unwrap_or_else(|| format!("capture-{index}"))
    }

    fn signal_count(&self) -> usize {
        if self.using_capture() {
            self.session.series.len()
        } else {
            0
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
        self.session
            .series
            .get(index)
            .map(|series| series.samples.as_slice())
            .unwrap_or(&[])
    }

    fn signal_unit(&self, index: usize) -> String {
        self.session
            .series
            .get(index)
            .map(|series| series.unit.clone())
            .unwrap_or_default()
    }

    fn signal_name(&self, index: usize) -> String {
        self.session
            .series
            .get(index)
            .map(|series| series.key.name.clone())
            .unwrap_or_default()
    }

    fn signal_meta(&self, index: usize) -> String {
        self.session
            .series
            .get(index)
            .map(|series| format!("CH{} · 0x{:X}", series.key.channel, series.key.frame_id))
            .unwrap_or_default()
    }

    fn visible_indices(&self) -> Vec<usize> {
        (0..self.signal_count())
            .filter(|index| self.signal_visible(*index))
            .collect()
    }

    fn hover_book(&self, cx: &App) -> tracks::HoverBook {
        let series = self
            .visible_indices()
            .into_iter()
            .map(|index| tracks::HoverSeries {
                name: self.signal_name(index).into(),
                unit: self.signal_unit(index).into(),
                color: series_color(index, cx),
                key: self.signal_key(index).into(),
            })
            .collect();
        tracks::HoverBook {
            series: Rc::new(series),
            gaps: Rc::new(self.focused_gaps()),
            store: self.session.sample_store(),
        }
    }

    fn plot_width(&self) -> f32 {
        self.plot_bounds
            .get()
            .map(|bounds| bounds.size.width / px(1.0))
            .unwrap_or(640.0)
    }

    fn plot_area(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        let axis = px(AXIS_WIDTH);
        let gutter = px(RIGHT_GUTTER);
        Bounds {
            origin: gpui_kit::point(bounds.origin.x + axis, bounds.origin.y),
            size: gpui_kit::size(
                (bounds.size.width - axis - gutter).max(px(1.0)),
                bounds.size.height,
            ),
        }
    }

    fn plot_width_px(bounds: Bounds<Pixels>) -> f32 {
        ((bounds.size.width / px(1.0)) - AXIS_WIDTH - RIGHT_GUTTER).max(1.0)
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

    pub(crate) fn pick_blf(&mut self) {
        let Some(files) = rfd::FileDialog::new()
            .set_title("导入 BLF")
            .add_filter("BLF", &["blf"])
            .pick_files()
        else {
            return;
        };
        let result = self.session.begin_blf_import(files);
        self.note_result(result);
    }

    pub(crate) fn pick_project(&mut self) {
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

    pub(crate) fn save_project(&mut self) {
        if let Some(path) = self.session.project_path.clone() {
            let result = self.session.save_project(&path);
            self.note_result(result);
            return;
        }
        self.save_project_as();
    }

    pub(crate) fn save_project_as(&mut self) {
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

    fn format_time(&self, timestamp: f64) -> String {
        let fine = self.view.span() < 1.0;
        if self.time_relative {
            let offset = timestamp - self.domain().start;
            if fine {
                format!("{offset:.6} s")
            } else {
                format!("{offset:.3} s")
            }
        } else if fine {
            let civil = format_playhead(timestamp);
            let clock = format_clock_fraction(timestamp, true);
            format!("{} {clock}", civil.split(' ').next().unwrap_or(""))
        } else {
            format_playhead(timestamp)
        }
    }

    pub(crate) fn current_step(&self) -> String {
        if self.session.importing() {
            return "导入中".into();
        }
        if !self.using_capture() {
            return "等待导入".into();
        }
        if self.session.needs_reimport() {
            return "请重新导入".into();
        }
        if self.session.is_running() {
            return "解码中".into();
        }
        match self.playback.transport {
            Transport::Playing { .. } => "回放中".into(),
            Transport::Paused { .. } => "已暂停".into(),
            Transport::Stopped => "等待回放".into(),
        }
    }

    pub(crate) fn decode_progress(&self) -> String {
        if self.session.importing() && !self.session.note.is_empty() {
            self.session.note.clone()
        } else if (self.session.is_running() || self.session.needs_reimport())
            && !self.session.note.is_empty()
        {
            self.session.note.clone()
        } else if self.using_capture() {
            format!("{} 个 BLF", self.session.blf.len())
        } else {
            "未导入".into()
        }
    }

    pub(crate) fn cursor_reading(&self, reading: Option<f64>) -> String {
        let value = match reading {
            Some(value) => format!("{value:.1} {}", self.focused_unit()),
            None => "空档".into(),
        };
        format!(
            "窗口 {}：游标 {} · {} {value}",
            self.window_id,
            self.format_time(self.playhead()),
            self.signal_name(self.focused)
        )
    }

    fn time_labels(&self) -> TimeLabels {
        TimeLabels {
            relative: self.time_relative,
            origin: self.domain().start,
        }
    }

    fn load_raw_frames(&mut self, _cx: &mut Context<Self>) {
        self.raw_frames.clear();
        if self.session.blf.is_empty() {
            self.raw_note = "请先导入 BLF".into();
            return;
        }
        let frames = self.session.recent_frames(1000);
        if frames.is_empty() {
            self.raw_note = if self.session.note.is_empty() {
                "没有可显示的报文".into()
            } else {
                self.session.note.clone()
            };
            return;
        }
        self.raw_note = format!("最近 {} 条报文", frames.len());
        self.raw_frames = frames;
    }

    fn dbc_summary(&self) -> String {
        if self.session.dbc_files.is_empty() {
            "DBC：未配置".into()
        } else {
            format!("DBC：{} 个通道", self.session.dbc_files.len())
        }
    }

    fn blf_summary(&self) -> String {
        if self.session.blf.is_empty() {
            "未导入 BLF".into()
        } else {
            format!("{} 个 BLF", self.session.blf.len())
        }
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
        let playing = matches!(self.playback.transport, Transport::Playing { .. });
        match self.session.poll_import() {
            ImportEvent::Loaded => {
                self.note_result(Ok(()));
                self.adopt_plan();
                cx.notify();
            }
            ImportEvent::Failed(error) => {
                self.status = error;
                cx.notify();
            }
            ImportEvent::Cancelled => {
                if !self.session.note.is_empty() {
                    self.status = self.session.note.clone();
                }
                cx.notify();
            }
            ImportEvent::Running => {
                if !self.session.note.is_empty() {
                    self.status = self.session.note.clone();
                }
            }
            ImportEvent::Idle => {}
        }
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
        if playing || self.session.is_running() || self.session.importing() {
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
        let tracks = self.track_stack(cx);
        let slider = self.time_slider();
        let body = if !self.using_capture() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(20.0))
                .text_color(cx.theme().muted_foreground)
                .child(if self.session.importing() {
                    "正在后台读取 BLF，窗口可继续操作。"
                } else {
                    "导入 BLF 后，再为通道指定 DBC，然后添加信号。"
                })
                .child(
                    Button::new(("empty-import-blf", self.window_id))
                        .primary()
                        .label("导入 BLF")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pick_blf();
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else if self.signal_count() == 0 {
            let configured = !self.session.dbc_files.is_empty();
            let prompt = if configured {
                "添加信号后显示轨道。"
            } else {
                "为通道指定 DBC，然后添加信号。"
            };
            let action = if configured {
                Button::new(("empty-add-signal", self.window_id))
                    .primary()
                    .label("添加信号")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_signals(window, cx);
                        cx.notify();
                    }))
            } else {
                Button::new(("empty-config-dbc", self.window_id))
                    .primary()
                    .label("配置 DBC")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_mapping(window, cx);
                        cx.notify();
                    }))
            };
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(20.0))
                .text_color(cx.theme().muted_foreground)
                .child(prompt)
                .child(action)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .child(
                    h_resizable(("analysis-split", self.window_id))
                        .child(
                            resizable_panel()
                                .size(px(280.0))
                                .size_range(px(180.0)..px(420.0))
                                .child(self.signal_list(playhead, cx)),
                        )
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .child(tracks)
                                .child(slider)
                                .into_any_element(),
                        ),
                )
                .into_any_element()
        };

        let border = if self.active {
            cx.theme().primary
        } else {
            cx.theme().border
        };
        div()
            .id(("analysis", self.window_id))
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(13.0))
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_key(event, window, cx)
                }),
            )
            .child(self.analysis_header(cx))
            .when(self.session.importing(), |this| {
                this.child(self.import_bar(cx))
            })
            .child(body)
            .when(self.show_display, |this| this.child(self.display_panel(cx)))
            .when(self.show_files, |this| this.child(self.files_panel(cx)))
            .when(self.show_raw, |this| this.child(self.raw_panel(cx)))
    }
}

impl AnalysisWindow {
    fn import_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let progress = self.session.import_progress().unwrap_or_default();
        let percent = progress.percent();
        let indeterminate = progress.bytes_total == 0;
        let label = if self.session.note.is_empty() {
            "正在导入 BLF".to_string()
        } else {
            self.session.note.clone()
        };
        div()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().text_size(px(12.0)).child(label))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(if indeterminate {
                                "读取中".into()
                            } else {
                                format!("{percent:.0}%")
                            }),
                    ),
            )
            .child(
                Progress::new(("blf-import-progress", self.window_id))
                    .value(percent)
                    .loading(indeterminate)
                    .small()
                    .accessibility_label("BLF 导入进度"),
            )
    }

    fn analysis_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tag = if self.session.importing() {
            Tag::info().small().child("导入中")
        } else if !self.using_capture() {
            Tag::secondary().small().child("等待导入")
        } else if matches!(self.playback.transport, Transport::Playing { .. }) {
            Tag::info().small().child("回放中")
        } else {
            Tag::secondary().small().child("等待回放")
        };
        div()
            .px(px(12.0))
            .py(px(6.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .bg(cx.theme().title_bar)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().text_size(px(13.0)).child(if self.active {
                format!("分析窗口 {} · 当前", self.window_id)
            } else {
                format!("分析窗口 {}", self.window_id)
            }))
            .child(tag)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.blf_summary()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.dbc_summary()),
            )
            .child(div().flex_1())
            .child(
                Button::new(("fit-x", self.window_id))
                    .ghost()
                    .small()
                    .label("水平适配")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view = this.domain();
                        this.describe_playhead();
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("fit-y", self.window_id))
                    .ghost()
                    .small()
                    .label("垂直适配")
                    .tooltip("纵轴按当前视野里的样本自动适配")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_status("纵轴已按当前视野自动适配");
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("measure", self.window_id))
                    .ghost()
                    .small()
                    .label(if self.measure_armed {
                        "测量间隔 开"
                    } else {
                        "测量间隔"
                    })
                    .selected(self.measure_armed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.measure_armed = !this.measure_armed;
                        if !this.measure_armed {
                            this.measures = [None, None];
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("clear-marks", self.window_id))
                    .ghost()
                    .small()
                    .label("清除标记")
                    .disabled(self.measures[0].is_none() && self.measures[1].is_none())
                    .tooltip(if self.measures[0].is_none() {
                        "当前没有测量标记"
                    } else {
                        "清除当前窗口的测量标记"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.measures = [None, None];
                        this.measure_armed = false;
                        this.describe_playhead();
                        cx.notify();
                    })),
            )
    }

    fn signal_list(&self, playhead: f64, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let visible_count = self.visible_indices().len();
        let mut list = div()
            .id(("signal-list", self.window_id))
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .overflow_y_scroll()
            .flex()
            .flex_col();
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(6.0))
                .border_b_1()
                .border_color(theme.sidebar_border)
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(div().w(px(28.0)).child("显示"))
                .child(div().flex_1().child("名称"))
                .child(div().w(px(72.0)).child("游标值")),
        );
        for index in 0..self.signal_count() {
            let unit = self.signal_unit(index);
            let name = self.signal_name(index);
            let meta = self.signal_meta(index);
            let key = self.signal_key(index);
            let visible = self.signal_visible(index);
            let value = self.held_reading(index, playhead);
            let text = if !visible {
                "隐藏".into()
            } else {
                match value {
                    Some(value) => format!("{value:.1} {unit}"),
                    None => "空档".into(),
                }
            };
            let color = series_color(index, cx);
            let active = index == self.focused;
            list = list.child(
                div()
                    .id(("signal-row", self.window_id * 10_000 + index))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(theme.sidebar_border)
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
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().w(px(8.0)).h(px(8.0)).rounded(px(2.0)).bg(color))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted_foreground)
                                    .child(meta),
                            ),
                    )
                    .child(div().w(px(72.0)).text_color(theme.foreground).child(text)),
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
        list.child(
            div()
                .px(px(8.0))
                .py(px(8.0))
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(format!(
                    "显示 {visible_count} / {} 个信号 · 点击名称聚焦轨道",
                    self.signal_count()
                )),
        )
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
                if this.apply_wheel(event) {
                    cx.stop_propagation();
                    cx.notify();
                }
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
        let row_count = visible.len();
        let last = row_count - 1;
        let hover = self.hover_book(cx);
        let plot_width = (width - AXIS_WIDTH - RIGHT_GUTTER).max(32.0);
        let mut frame_tracks = Vec::new();
        for (row, index) in visible.into_iter().enumerate() {
            let bands = self.signal_bands(index);
            let samples = self.signal_samples(index);
            let mark = self
                .session
                .series
                .get(index)
                .is_some_and(|series| series.raw)
                && tracks::frames_are_separable(samples, view, plot_width);
            if mark {
                let (low, high) =
                    waveform::axis_span_with_bands(samples, &gaps, view, &bands);
                frame_tracks.push(tracks::FrameTrack {
                    samples: samples.to_vec(),
                    gaps: gaps.clone(),
                    color: series_color(index, cx),
                    y_domain: (low, high),
                    show_x_axis: row == last,
                    row,
                    row_count,
                });
            }
            stack = stack.child(div().flex_1().min_h(px(72.0)).child(tracks::track_row(
                self.window_id,
                index,
                samples,
                &gaps,
                &bands,
                view,
                width,
                &self.signal_unit(index),
                &self.signal_name(index),
                series_color(index, cx),
                self.show_band && !mark,
                row == last,
                true,
                muted,
                self.time_labels(),
                Some(hover.clone()),
            )));
        }
        let theme = cx.theme();
        if !frame_tracks.is_empty() {
            stack = stack.child(tracks::frame_overlay(view, frame_tracks));
        }
        stack.child(tracks::cursor_overlay(
            view,
            self.playhead(),
            self.measures,
            theme.foreground,
            theme.yellow,
        ))
    }

    fn time_slider(&self) -> impl IntoElement {
        div()
            .px(px(12.0))
            .pb(px(8.0))
            .child(Slider::new(&self.slider).accessibility_label("可见时间范围"))
    }

    fn overlay_card(cx: &App) -> gpui_kit::Div {
        div()
            .absolute()
            .top(px(8.0))
            .right(px(16.0))
            .w(px(420.0))
            .max_h(px(420.0))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .occlude()
    }

    fn display_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().is_dark();
        Self::overlay_card(cx)
            .id(("display-settings-panel", self.window_id))
            .child(div().text_size(px(14.0)).child("显示设置"))
            .child(
                Switch::new(("theme-dark", self.window_id))
                    .label("深色")
                    .checked(dark)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        let mode = if *checked {
                            ThemeMode::Dark
                        } else {
                            ThemeMode::Light
                        };
                        chrome::set_theme(mode, cx);
                        this.set_status(if mode.is_dark() {
                            "已切换到深色"
                        } else {
                            "已切换到浅色"
                        });
                        cx.notify();
                    })),
            )
            .child(
                Switch::new(("time-relative", self.window_id))
                    .label("相对时间")
                    .checked(self.time_relative)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.time_relative = *checked;
                        this.describe_playhead();
                        cx.notify();
                    })),
            )
            .child(
                Switch::new(("min-max", self.window_id))
                    .label("最小–最大")
                    .checked(self.show_band)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.show_band = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Button::new(("close-display", self.window_id))
                    .ghost()
                    .small()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_display = false;
                        cx.notify();
                    })),
            )
    }

    fn files_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap(px(4.0));
        if self.session.blf.is_empty() {
            list = list.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("还没有导入 BLF"),
            );
        } else {
            for (index, path) in self.session.blf.iter().enumerate() {
                list = list.child(
                    div()
                        .id(("blf-file", self.window_id * 10_000 + index))
                        .text_size(px(12.0))
                        .child(path.display().to_string()),
                );
            }
        }
        Self::overlay_card(cx)
            .id(("file-manager-panel", self.window_id))
            .child(div().text_size(px(14.0)).child("文件管理"))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child("按首帧采集时间排序后回放。导入失败或取消会保留原列表。"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(
                        Button::new(("files-import", self.window_id))
                            .small()
                            .label("导入 BLF")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_blf();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(("close-files", self.window_id))
                            .ghost()
                            .small()
                            .label("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_files = false;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn raw_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id(("raw-frame-list", self.window_id))
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (index, frame) in self.raw_frames.iter().enumerate() {
            let kind = if frame.fd { "CAN FD" } else { "CAN" };
            let id = if frame.extended {
                format!("{:08X}x", frame.id)
            } else {
                format!("{:03X}", frame.id)
            };
            let data = frame
                .data
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            list = list.child(
                div()
                    .id(("raw-frame", self.window_id * 10_000 + index))
                    .text_size(px(11.0))
                    .child(format!(
                        "{}  ch{}  {id}  {kind}  {data}",
                        self.format_time(frame.timestamp),
                        frame.channel
                    )),
            );
        }
        Self::overlay_card(cx)
            .id(("raw-frames-panel", self.window_id))
            .w(px(560.0))
            .child(div().text_size(px(14.0)).child("原始报文"))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.raw_note.clone()),
            )
            .child(list)
            .child(
                Button::new(("close-raw", self.window_id))
                    .ghost()
                    .small()
                    .label("关闭")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_raw = false;
                        cx.notify();
                    })),
            )
    }
}
