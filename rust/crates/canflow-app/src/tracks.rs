//! Signal tracks drawn with GPUI Kit LineChart.
//!
//! Sampling, buckets and gaps stay in `canflow_core::waveform`. This module
//! only turns those slots into Kit charts.

use std::rc::Rc;

use canflow_core::timeutil::format_chart_time;
use canflow_core::waveform::{
    self, axis_span_with_bands, chart_slots, chart_spans_with_bands, ChartSlot, Gap, Sample,
    StoredBand, TimeRange,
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
    pub samples: Rc<Vec<Sample>>,
}

/// Signals checked as shown, plus the capture gaps shared by every track.
#[derive(Clone)]
pub struct HoverBook {
    pub series: Rc<Vec<HoverSeries>>,
    pub gaps: Rc<Vec<Gap>>,
}

/// Step value of one signal at `timestamp`, matching the track readout.
pub fn hover_reading(samples: &[Sample], gaps: &[Gap], timestamp: f64, unit: &str) -> String {
    match waveform::value_at(samples, gaps, timestamp) {
        Some(value) if unit.is_empty() => format!("{value:.2}"),
        Some(value) => format!("{value:.2} {unit}"),
        None => "空档".into(),
    }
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
        let reading = hover_reading(&series.samples, &book.gaps, point.t, &series.unit);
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
    use canflow_core::waveform::{Gap, Sample};

    #[test]
    fn hover_reading_holds_the_step_and_marks_a_gap() {
        let samples = [Sample { t: 1.0, value: 2.0 }, Sample { t: 2.0, value: 4.5 }];
        let gaps = [Gap {
            start: 3.0,
            end: 4.0,
        }];
        assert_eq!(hover_reading(&samples, &gaps, 1.5, "null"), "2.00 null");
        assert_eq!(hover_reading(&samples, &gaps, 2.5, ""), "4.50");
        assert_eq!(hover_reading(&samples, &gaps, 3.2, "null"), "空档");
        assert_eq!(hover_reading(&samples, &gaps, 0.5, "Unitless"), "空档");
    }
}
