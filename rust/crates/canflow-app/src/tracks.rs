//! Signal tracks drawn with GPUI Kit LineChart.
//!
//! Sampling, buckets and gaps stay in `canflow_core::waveform`. This module
//! only turns those slots into Kit charts.

use canflow_core::timeutil::format_axis;
use canflow_core::waveform::{
    axis_span, chart_slots, chart_spans, ChartSlot, Gap, Sample, TimeRange,
};
use gpui_kit::component::chart::LineChart;
use gpui_kit::component::plot::AxisLabelPlacement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{div, px, relative, App, Hsla, ParentElement, SharedString, Styled};

/// Width of the y-axis label column. Plot pieces stay aligned because every
/// LineChart in the row uses the same inset: none.
const AXIS_WIDTH: f32 = 76.0;

#[derive(Clone)]
pub struct PlotPoint {
    pub label: SharedString,
    pub value: f64,
    pub time_label: SharedString,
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

pub fn points_for(slots: &[ChartSlot], span: f64) -> Vec<PlotPoint> {
    slots
        .iter()
        .map(|slot| PlotPoint {
            label: format_axis(slot.t, span).into(),
            value: slot.value,
            time_label: format_axis(slot.t, span).into(),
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
        .tooltip_title(|point| point.time_label.clone())
        .tooltip_value(move |_, value| format!("{value:.2} {unit_for_tip}").into())
        .y_tick_format(move |value| format!("{value:.1} {unit_for_ticks}"));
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
    )
}

pub fn track_row(
    window_id: usize,
    signal_index: usize,
    samples: &[Sample],
    gaps: &[Gap],
    view: TimeRange,
    width_px: f32,
    unit: &str,
    name: &str,
    color: Hsla,
    show_band: bool,
    show_x_axis: bool,
    show_y_axis: bool,
    muted: Hsla,
) -> gpui_kit::Div {
    let plot_width = if show_y_axis {
        (width_px - AXIS_WIDTH).max(32.0)
    } else {
        width_px.max(32.0)
    };
    let slots = chart_slots(plot_width);
    let spans = chart_spans(samples, gaps, view, slots, show_band);
    let (low, high) = axis_span(samples, gaps, view);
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
        .map(|span| points_for(&span.slots, view.span()))
        .filter(|points| points.len() >= 2)
        .unwrap_or_else(|| {
            vec![
                PlotPoint {
                    label: format_axis(view.start, view.span()).into(),
                    value: low,
                    time_label: format_axis(view.start, view.span()).into(),
                },
                PlotPoint {
                    label: format_axis(view.end, view.span()).into(),
                    value: high,
                    time_label: format_axis(view.end, view.span()).into(),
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
                        points_for(&span.lows, view.span()),
                        band_color(color),
                        (low, high),
                        unit_text.clone(),
                        name_text.clone(),
                        false,
                        false,
                        false,
                        2,
                    ),
                )));
                stack = stack.child(div().absolute().inset_0().child(div().size_full().child(
                    track_chart(
                        chart_id("band-high", window_id, signal_index, span_index),
                        points_for(&span.highs, view.span()),
                        band_color(color),
                        (low, high),
                        unit_text.clone(),
                        name_text.clone(),
                        false,
                        false,
                        false,
                        2,
                    ),
                )));
            }
            stack = stack.child(div().size_full().child(track_chart(
                chart_id("step", window_id, signal_index, span_index),
                points_for(&span.slots, view.span()),
                color,
                (low, high),
                unit_text.clone(),
                name_text.clone(),
                show_x_axis && piece_width >= 180.0,
                false,
                true,
                x_ticks_for(piece_width),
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
    row.child(plots)
}

pub fn overview_chart(
    window_id: usize,
    samples: &[Sample],
    gaps: &[Gap],
    domain: TimeRange,
    width_px: f32,
    unit: &str,
    name: &str,
    color: Hsla,
    muted: Hsla,
) -> gpui_kit::Div {
    let mut row = div().flex().size_full();
    row = row.child(div().w(px(AXIS_WIDTH)).h_full());
    row.child(div().flex_1().h_full().child(track_row(
        window_id,
        usize::MAX,
        samples,
        gaps,
        domain,
        (width_px - AXIS_WIDTH).max(32.0),
        unit,
        name,
        color,
        false,
        false,
        false,
        muted,
    )))
}
