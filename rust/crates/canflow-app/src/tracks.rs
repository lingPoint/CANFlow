//! Signal tracks drawn with GPUI Kit LineChart.
//!
//! Sampling, buckets and gaps stay in `canflow_core::waveform`. This module
//! only turns those slots into Kit charts.

use std::rc::Rc;

use canflow_core::store::SampleStore;
use canflow_core::timeutil::format_chart_time;
use canflow_core::waveform::{
    axis_span_with_bands, chart_slots, chart_spans_with_bands, ChartSlot, Gap, Sample, StoredBand,
    TimeRange,
};
use gpui_kit::component::chart::LineChart;
use gpui_kit::component::plot::AxisLabelPlacement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    canvas, div, point, px, quad, relative, size, App, BorderStyle, Bounds, Hsla, ParentElement,
    SharedString, Styled, Window,
};

/// Width of the y-axis label column. Plot pieces stay aligned because every
/// LineChart in the row uses the same inset: none.
pub const AXIS_WIDTH: f32 = 104.0;
/// Room kept past the last time tick so its label stays inside the plot.
/// Relative offsets such as `12345.678 s` need a little more than a clock label.
pub const RIGHT_GUTTER: f32 = 72.0;

/// How chart axis labels and tooltips write a timestamp.
#[derive(Clone, Copy)]
pub struct TimeLabels {
    pub relative: bool,
    pub origin: f64,
}

impl TimeLabels {
    fn text(self, timestamp: f64, span: f64) -> SharedString {
        format_chart_time(timestamp, span, self.relative, self.origin).into()
    }
}

#[derive(Clone)]
pub struct PlotPoint {
    pub t: f64,
    pub label: SharedString,
    pub value: f64,
    pub time_label: SharedString,
}

/// One visible signal the hover tooltip reads at the cursor time.
#[derive(Clone)]
pub struct HoverSeries {
    pub name: SharedString,
    pub unit: SharedString,
    pub color: Hsla,
    pub key: SharedString,
}

/// Signals checked as shown, plus the raw sample store and capture gaps.
#[derive(Clone)]
pub struct HoverBook {
    pub series: Rc<Vec<HoverSeries>>,
    pub gaps: Rc<Vec<Gap>>,
    pub store: SampleStore,
}

/// Format one hover readout. `None` means the cursor is in a gap or before the first sample.
pub fn hover_reading(value: Option<f64>, unit: &str) -> String {
    match value {
        Some(value) if unit.is_empty() => format!("{value:.2}"),
        Some(value) => format!("{value:.2} {unit}"),
        None => "空档".into(),
    }
}

fn series_reading(book: &HoverBook, series: &HoverSeries, timestamp: f64) -> String {
    if book.gaps.iter().any(|gap| gap.contains(timestamp)) {
        return hover_reading(None, &series.unit);
    }
    let value = book.store.held_value(&series.key, timestamp).ok().flatten();
    hover_reading(value, &series.unit)
}

fn hover_tooltip(point: &PlotPoint, book: &HoverBook, cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    let mut tip = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .max_h(px(280.0))
        .child(div().child(point.time_label.clone()));
    for series in book.series.iter() {
        let reading = series_reading(book, series, point.t);
        tip = tip.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded(px(2.0))
                        .bg(series.color),
                )
                .child(div().child(series.name.clone()))
                .child(div().text_color(theme.muted_foreground).child(reading)),
        );
    }
    tip
}

fn chart_id(
    kind: &'static str,
    window_id: usize,
    signal_index: usize,
    span_index: usize,
) -> String {
    format!("{kind}-{window_id}-{signal_index}-{span_index}")
}

pub fn series_color(index: usize, cx: &App) -> Hsla {
    let theme = cx.theme();
    match index % 6 {
        0 => theme.blue,
        1 => theme.cyan,
        2 => theme.green,
        3 => theme.yellow,
        4 => theme.magenta,
        _ => theme.red,
    }
}

fn band_color(color: Hsla) -> Hsla {
    Hsla {
        a: (color.a * 0.45).clamp(0.0, 1.0),
        ..color
    }
}

pub fn points_for(slots: &[ChartSlot], span: f64, labels: TimeLabels) -> Vec<PlotPoint> {
    slots
        .iter()
        .map(|slot| PlotPoint {
            t: slot.t,
            label: labels.text(slot.t, span),
            value: slot.value,
            time_label: labels.text(slot.t, span),
        })
        .collect()
}

fn x_ticks_for(width_px: f32) -> usize {
    ((width_px / 110.0).round() as usize).clamp(2, 4)
}

pub fn track_chart(
    id: impl Into<gpui_kit::ElementId>,
    data: Vec<PlotPoint>,
    color: Hsla,
    y_domain: (f64, f64),
    unit: SharedString,
    name: SharedString,
    x_axis: bool,
    y_axis: bool,
    interactive: bool,
    x_ticks: usize,
    hover: Option<HoverBook>,
) -> LineChart<PlotPoint, SharedString, f64> {
    let unit_for_ticks = unit.clone();
    let unit_for_tip = unit.clone();
    let mut chart = LineChart::new(data)
        .id(id)
        .x(|point| point.label.clone())
        .y(|point| point.value)
        .step_after()
        .appear(false)
        .stroke(color)
        .y_domain(y_domain.0, y_domain.1)
        .y_axis(y_axis)
        .y_axis_label_placement(AxisLabelPlacement::Outside)
        .x_axis(x_axis)
        .interactive(interactive)
        .name(name)
        .y_tick_format(move |value| format!("{value:.1} {unit_for_ticks}"));
    if let Some(book) = hover {
        chart = chart.tooltip_content(move |point, _, cx| hover_tooltip(point, &book, cx));
    } else {
        chart = chart
            .tooltip_title(|point| point.time_label.clone())
            .tooltip_value(move |_, value| format!("{value:.2} {unit_for_tip}").into());
    }
    if x_axis {
        chart = chart.x_tick_count(x_ticks);
    }
    if y_axis {
        chart = chart.y_tick_count(4);
    }
    chart
}

fn axis_chart(
    window_id: usize,
    signal_index: usize,
    data: Vec<PlotPoint>,
    color: Hsla,
    y_domain: (f64, f64),
    unit: SharedString,
    name: SharedString,
) -> LineChart<PlotPoint, SharedString, f64> {
    track_chart(
        chart_id("axis", window_id, signal_index, 0),
        data,
        Hsla { a: 0.0, ..color },
        y_domain,
        unit,
        name,
        false,
        true,
        false,
        2,
        None,
    )
}

pub fn track_row(
    window_id: usize,
    signal_index: usize,
    samples: &[Sample],
    gaps: &[Gap],
    bands: &[StoredBand],
    view: TimeRange,
    width_px: f32,
    unit: &str,
    name: &str,
    color: Hsla,
    show_band: bool,
    show_x_axis: bool,
    show_y_axis: bool,
    muted: Hsla,
    labels: TimeLabels,
    hover: Option<HoverBook>,
) -> gpui_kit::Div {
    let plot_width = if show_y_axis {
        (width_px - AXIS_WIDTH - RIGHT_GUTTER).max(32.0)
    } else {
        (width_px - RIGHT_GUTTER).max(32.0)
    };
    let slots = chart_slots(plot_width);
    let spans = chart_spans_with_bands(samples, gaps, view, slots, show_band, bands);
    let (low, high) = axis_span_with_bands(samples, gaps, view, bands);
    let view_span = view.span().max(1e-12);
    let unit_text: SharedString = unit.to_string().into();
    let name_text: SharedString = name.to_string().into();

    let mut pieces: Vec<(TimeRange, Option<usize>)> = Vec::new();
    let mut cursor = view.start;
    for (index, span) in spans.iter().enumerate() {
        if span.range.start > cursor {
            pieces.push((
                TimeRange {
                    start: cursor,
                    end: span.range.start,
                },
                None,
            ));
        }
        pieces.push((span.range, Some(index)));
        cursor = span.range.end;
    }
    if cursor < view.end {
        pieces.push((
            TimeRange {
                start: cursor,
                end: view.end,
            },
            None,
        ));
    }
    if pieces.is_empty() {
        pieces.push((view, None));
    }

    let axis_data = spans
        .first()
        .map(|span| points_for(&span.slots, view.span(), labels))
        .filter(|points| points.len() >= 2)
        .unwrap_or_else(|| {
            vec![
                PlotPoint {
                    t: view.start,
                    label: labels.text(view.start, view.span()),
                    value: low,
                    time_label: labels.text(view.start, view.span()),
                },
                PlotPoint {
                    t: view.end,
                    label: labels.text(view.end, view.span()),
                    value: high,
                    time_label: labels.text(view.end, view.span()),
                },
            ]
        });

    let mut plots = div().flex().flex_1().h_full();
    for (span_index_or_gap, (range, span_index)) in pieces.into_iter().enumerate() {
        let share = ((range.end - range.start) / view_span).clamp(0.0, 1.0) as f32;
        let piece_width = plot_width * share.max(0.001);
        let mut cell = div().h_full().w(relative(share.max(0.001)));
        if let Some(span_index) = span_index {
            let span = &spans[span_index];
            let mut stack = div().relative().size_full();
            if show_band && !span.lows.is_empty() {
                stack = stack.child(div().absolute().inset_0().child(div().size_full().child(
                    track_chart(
                        chart_id("band-low", window_id, signal_index, span_index),
                        points_for(&span.lows, view.span(), labels),
                        band_color(color),
                        (low, high),
                        unit_text.clone(),
                        name_text.clone(),
                        false,
                        false,
                        false,
                        2,
                        None,
                    ),
                )));
                stack = stack.child(div().absolute().inset_0().child(div().size_full().child(
                    track_chart(
                        chart_id("band-high", window_id, signal_index, span_index),
                        points_for(&span.highs, view.span(), labels),
                        band_color(color),
                        (low, high),
                        unit_text.clone(),
                        name_text.clone(),
                        false,
                        false,
                        false,
                        2,
                        None,
                    ),
                )));
            }
            stack = stack.child(div().size_full().child(track_chart(
                chart_id("step", window_id, signal_index, span_index),
                points_for(&span.slots, view.span(), labels),
                color,
                (low, high),
                unit_text.clone(),
                name_text.clone(),
                show_x_axis && piece_width >= 180.0,
                false,
                true,
                x_ticks_for(piece_width),
                hover.clone(),
            )));
            cell = cell.child(stack);
        } else {
            cell = cell.bg(muted);
        }
        let _ = span_index_or_gap;
        plots = plots.child(cell);
    }

    let mut row = div().flex().size_full();
    if show_y_axis {
        row = row.child(div().w(px(AXIS_WIDTH)).h_full().overflow_hidden().child(
            div().size_full().child(axis_chart(
                window_id,
                signal_index,
                axis_data,
                color,
                (low, high),
                unit_text,
                name_text,
            )),
        ));
    }
    row.child(plots).child(div().w(px(RIGHT_GUTTER)).h_full())
}

/// One track whose raw frames should be marked on top of the step curve.
#[derive(Clone)]
pub struct FrameTrack {
    pub samples: Vec<Sample>,
    pub gaps: Vec<Gap>,
    pub color: Hsla,
    pub y_domain: (f64, f64),
    pub show_x_axis: bool,
    /// Index of this track among every visible row, including rows without marks.
    pub row: usize,
    pub row_count: usize,
}

pub fn frame_overlay(view: TimeRange, tracks: Vec<FrameTrack>) -> impl gpui_kit::IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            paint_frame_tracks(bounds, window, view, &tracks);
        },
    )
    .absolute()
    .size_full()
}

/// Place one visible row inside the stacked plot. Rows without frame marks still
/// occupy a slot, so a marked signal keeps its own band.
fn frame_row_bounds(
    stack: Bounds<gpui_kit::Pixels>,
    row: usize,
    row_count: usize,
) -> Bounds<gpui_kit::Pixels> {
    let row_count = row_count.max(1);
    let row = row.min(row_count - 1);
    let row_height = stack.size.height / row_count as f32;
    Bounds {
        origin: point(
            stack.origin.x,
            stack.origin.y + row_height * row as f32,
        ),
        size: size(stack.size.width, row_height),
    }
}

fn paint_frame_tracks(
    bounds: Bounds<gpui_kit::Pixels>,
    window: &mut Window,
    view: TimeRange,
    tracks: &[FrameTrack],
) {
    if tracks.is_empty() || view.span() <= 0.0 {
        return;
    }
    for track in tracks {
        let row = frame_row_bounds(bounds, track.row, track.row_count);
        paint_frames(
            row,
            window,
            &track.samples,
            &track.gaps,
            view,
            track.y_domain,
            track.color,
            track.show_x_axis,
            true,
        );
    }
}

/// True when neighboring frames are far enough apart to draw as separate marks.
pub fn frames_are_separable(samples: &[Sample], view: TimeRange, plot_width: f32) -> bool {
    let count = samples
        .iter()
        .filter(|sample| sample.t >= view.start && sample.t <= view.end)
        .count();
    count > 0 && (count == 1 || plot_width / count as f32 >= 6.0)
}

fn paint_frames(
    bounds: Bounds<gpui_kit::Pixels>,
    window: &mut Window,
    samples: &[Sample],
    gaps: &[Gap],
    view: TimeRange,
    y_domain: (f64, f64),
    color: Hsla,
    show_x_axis: bool,
    show_y_axis: bool,
) {
    if view.span() <= 0.0 || y_domain.1 <= y_domain.0 {
        return;
    }
    let plot_left = if show_y_axis {
        bounds.origin.x + px(AXIS_WIDTH)
    } else {
        bounds.origin.x
    };
    let plot_width = if show_y_axis {
        (bounds.size.width - px(AXIS_WIDTH) - px(RIGHT_GUTTER)).max(px(1.0))
    } else {
        (bounds.size.width - px(RIGHT_GUTTER)).max(px(1.0))
    };
    // Match LineChart: 10px headroom above the domain, and the x-axis gutter
    // only on the row that draws time labels. TEXT_SIZE 10 + TEXT_GAP 2 * 4.
    let axis_gap = if show_x_axis { 18.0 } else { 0.0 };
    let plot_height = (bounds.size.height / px(1.0) - axis_gap).max(1.0);
    let radius = 3.5;
    for sample in samples {
        if sample.t < view.start || sample.t > view.end {
            continue;
        }
        if gaps.iter().any(|gap| gap.contains(sample.t)) {
            continue;
        }
        if !sample.value.is_finite() {
            continue;
        }
        let fraction = ((sample.t - view.start) / view.span()).clamp(0.0, 1.0) as f32;
        let x = plot_left + plot_width * fraction;
        let y_frac = ((sample.value - y_domain.0) / (y_domain.1 - y_domain.0)).clamp(0.0, 1.0) as f32;
        let y = bounds.origin.y + px(plot_height - (plot_height - 10.0) * y_frac);
        window.paint_quad(quad(
            Bounds {
                origin: point(x - px(radius), y - px(radius)),
                size: size(px(radius * 2.0), px(radius * 2.0)),
            },
            px(radius),
            color,
            px(0.0),
            color,
            BorderStyle::Solid,
        ));
    }
}

pub fn cursor_overlay(
    view: TimeRange,
    playhead: f64,
    measures: [Option<f64>; 2],
    playhead_color: Hsla,
    measure_color: Hsla,
) -> impl gpui_kit::IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            paint_cursor(
                bounds,
                window,
                view,
                playhead,
                measures,
                playhead_color,
                measure_color,
            );
        },
    )
    .absolute()
    .size_full()
}

fn paint_cursor(
    bounds: Bounds<gpui_kit::Pixels>,
    window: &mut Window,
    view: TimeRange,
    playhead: f64,
    measures: [Option<f64>; 2],
    playhead_color: Hsla,
    measure_color: Hsla,
) {
    if view.span() <= 0.0 {
        return;
    }
    let plot_left = bounds.origin.x + px(AXIS_WIDTH);
    let plot_width = (bounds.size.width - px(AXIS_WIDTH) - px(RIGHT_GUTTER)).max(px(1.0));
    let mut marks = Vec::new();
    for mark in measures.into_iter().flatten() {
        marks.push((mark, measure_color));
    }
    marks.push((playhead, playhead_color));
    for (timestamp, color) in marks {
        if timestamp < view.start || timestamp > view.end {
            continue;
        }
        let fraction = ((timestamp - view.start) / view.span()).clamp(0.0, 1.0) as f32;
        let x = plot_left + plot_width * fraction;
        window.paint_quad(quad(
            Bounds {
                origin: point(x, bounds.origin.y),
                size: size(px(1.0), bounds.size.height),
            },
            px(0.0),
            color,
            px(0.0),
            color,
            BorderStyle::Solid,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::hover_reading;

    use super::{frame_row_bounds, frames_are_separable};
    use canflow_core::waveform::{Sample, TimeRange};
    use gpui_kit::{point, px, size, Bounds};

    #[test]
    fn hover_reading_formats_a_value_or_a_gap() {
        assert_eq!(hover_reading(Some(2.0), "null"), "2.00 null");
        assert_eq!(hover_reading(Some(4.5), ""), "4.50");
        assert_eq!(hover_reading(None, "null"), "空档");
    }

    #[test]
    fn frame_marks_use_the_visible_row_even_when_another_row_has_none() {
        // A marked row keeps its own slot when a neighboring visible row is too dense to mark.
        let stack = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(400.0), px(200.0)),
        };
        let top = frame_row_bounds(stack, 0, 2);
        let bottom = frame_row_bounds(stack, 1, 2);
        assert_eq!(top.origin.y, px(0.0));
        assert_eq!(top.size.height, px(100.0));
        assert_eq!(bottom.origin.y, px(100.0));
        assert_eq!(bottom.size.height, px(100.0));
    }

    #[test]
    fn frame_marks_appear_only_when_frames_have_room() {
        let view = TimeRange {
            start: 0.0,
            end: 1.0,
        };
        let sparse = [
            Sample { t: 0.1, value: 1.0 },
            Sample { t: 0.4, value: 2.0 },
        ];
        let dense: Vec<Sample> = (0..200)
            .map(|index| Sample {
                t: index as f64 / 200.0,
                value: 1.0,
            })
            .collect();
        assert!(frames_are_separable(&sparse, view, 800.0));
        assert!(!frames_are_separable(&dense, view, 800.0));
    }
}
