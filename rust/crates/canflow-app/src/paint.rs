//! Custom plot for the analysis window.
//!
//! Step curves, gap hatching, a min–max band and the navigator window are drawn
//! with GPUI paths. This is not the Argus renderer and does not use a chart crate.
//! GPUI Kit supplies the window chrome; the plot itself stays on this painter.

use canflow_core::waveform::{
    axis_span, merge_buckets, pad_axis, step_segments, Gap, Sample, TimeRange,
};

#[derive(Clone, Copy, Debug)]
pub struct DrawnBand {
    pub t0: f64,
    pub t1: f64,
    pub low: f64,
    pub high: f64,
}
use gpui_kit::{point, px, quad, Bounds, Hsla, PathBuilder, Pixels, Point, Window};

pub fn paint_series(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    samples: &[Sample],
    gaps: &[Gap],
    view: TimeRange,
    playhead: f64,
    show_band: bool,
    measures: [Option<f64>; 2],
    bands: &[DrawnBand],
    color: Hsla,
) {
    if view.span() <= 0.0 || bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
        return;
    }
    let visible = samples
        .iter()
        .copied()
        .filter(|sample| sample.t >= view.start - view.span() && sample.t <= view.end + view.span())
        .collect::<Vec<_>>();
    let (low, high) = axis_span(samples, gaps, view);
    for gap in gaps {
        if gap.end > view.start && gap.start < view.end {
            hatch(bounds, window, view, *gap);
        }
    }
    for tick in vertical_ticks(view, 6) {
        let x = x_at(bounds, view, tick);
        stroke_line(
            window,
            point(x, bounds.origin.y),
            point(x, bounds.origin.y + bounds.size.height),
            px(1.0),
            hsla(1.0, 1.0, 1.0, 0.06),
        );
    }
    let segments = step_segments(&visible, gaps);
    if show_band {
        if bands.is_empty() {
            let band_source: Vec<Sample> = samples
                .iter()
                .copied()
                .filter(|sample| view.contains(sample.t))
                .collect();
            if band_source.len() > 80 {
                for bucket in merge_buckets(&band_source, view, 72) {
                    if bucket.high <= bucket.low {
                        continue;
                    }
                    let next = band_source
                        .iter()
                        .find(|sample| sample.t > bucket.t)
                        .map(|sample| sample.t)
                        .unwrap_or(view.end);
                    fill_rect(
                        bounds,
                        window,
                        view,
                        low,
                        high,
                        bucket.t,
                        next,
                        bucket.low,
                        bucket.high,
                        with_alpha(color, 0.22),
                    );
                }
            }
        } else {
            for band in bands {
                if band.high <= band.low || band.t1 <= band.t0 {
                    continue;
                }
                fill_rect(
                    bounds,
                    window,
                    view,
                    low,
                    high,
                    band.t0,
                    band.t1,
                    band.low,
                    band.high,
                    with_alpha(color, 0.22),
                );
            }
        }
    }
    for segment in &segments {
        fill_under(
            bounds,
            window,
            view,
            low,
            high,
            &segment.vertices,
            with_alpha(color, 0.28),
        );
        stroke_poly(
            window,
            bounds,
            view,
            low,
            high,
            &segment.vertices,
            px(1.6),
            color,
        );
    }
    for mark in measures.into_iter().flatten() {
        if view.contains(mark) {
            let x = x_at(bounds, view, mark);
            stroke_line(
                window,
                point(x, bounds.origin.y),
                point(x, bounds.origin.y + bounds.size.height),
                px(1.0),
                hsla(0.12, 0.65, 0.72, 0.9),
            );
        }
    }
    if view.contains(playhead) {
        let x = x_at(bounds, view, playhead);
        stroke_line(
            window,
            point(x, bounds.origin.y),
            point(x, bounds.origin.y + bounds.size.height),
            px(1.0),
            hsla(0.0, 0.0, 0.86, 0.85),
        );
        if let Some(value) = canflow_core::waveform::value_at(samples, gaps, playhead) {
            let center = point(x, y_at(bounds, low, high, value));
            dot(window, center, color);
        }
    }
}

pub fn paint_navigator(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    samples: &[Sample],
    domain: TimeRange,
    view: TimeRange,
    color: Hsla,
    background: Hsla,
    border: Hsla,
    highlight: Hsla,
    radius: Pixels,
) {
    window.paint_quad(quad(
        bounds,
        radius,
        background,
        px(1.0),
        border,
        Default::default(),
    ));
    let inner = inset(bounds, px(6.0));
    let buckets = merge_buckets(samples, domain, 96);
    let (low, high) = if buckets.is_empty() {
        (0.0, 1.0)
    } else {
        let low = buckets
            .iter()
            .map(|bucket| bucket.low)
            .fold(f64::INFINITY, f64::min);
        let high = buckets
            .iter()
            .map(|bucket| bucket.high)
            .fold(f64::NEG_INFINITY, f64::max);
        pad_axis(low, high)
    };
    let mut vertices = Vec::new();
    for bucket in &buckets {
        vertices.push((bucket.t, bucket.first));
    }
    let segments = step_segments(
        &vertices
            .iter()
            .map(|(t, value)| Sample {
                t: *t,
                value: *value,
            })
            .collect::<Vec<_>>(),
        &[],
    );
    for segment in &segments {
        stroke_poly(
            window,
            inner,
            domain,
            low,
            high,
            &segment.vertices,
            px(1.1),
            color,
        );
    }
    let window_span = canflow_core::waveform::navigator_window(domain, view);
    let left = inner.origin.x + inner.size.width * window_span.left as f32;
    let width = (inner.size.width * window_span.width as f32).max(px(8.0));
    let highlight_bounds = Bounds {
        origin: point(left, inner.origin.y),
        size: gpui_kit::size(width, inner.size.height),
    };
    window.paint_quad(quad(
        highlight_bounds,
        radius,
        with_alpha(highlight, 0.16),
        px(1.5),
        highlight,
        Default::default(),
    ));
}

pub fn x_fraction(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<f32> {
    if bounds.size.width <= px(0.0) {
        return None;
    }
    let fraction = (position.x - bounds.origin.x) / bounds.size.width;
    Some(fraction.clamp(0.0, 1.0))
}

fn vertical_ticks(view: TimeRange, count: usize) -> Vec<f64> {
    canflow_core::waveform::even_ticks(view, count)
        .into_iter()
        .skip(1)
        .take(count.saturating_sub(2))
        .collect()
}

fn x_at(bounds: Bounds<Pixels>, view: TimeRange, timestamp: f64) -> Pixels {
    let fraction = ((timestamp - view.start) / view.span()) as f32;
    bounds.origin.x + bounds.size.width * fraction.clamp(0.0, 1.0)
}

fn y_at(bounds: Bounds<Pixels>, low: f64, high: f64, value: f64) -> Pixels {
    let span = high - low;
    let fraction = if span.abs() < 1e-9 {
        0.5
    } else {
        ((value - low) / span) as f32
    };
    bounds.origin.y + bounds.size.height * (1.0 - fraction.clamp(0.0, 1.0))
}

fn fill_under(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    view: TimeRange,
    low: f64,
    high: f64,
    vertices: &[(f64, f64)],
    color: Hsla,
) {
    if vertices.len() < 2 {
        return;
    }
    let mut builder = PathBuilder::fill();
    let first = vertices[0];
    builder.move_to(point(
        x_at(bounds, view, first.0),
        y_at(bounds, low, high, first.1),
    ));
    for vertex in &vertices[1..] {
        builder.line_to(point(
            x_at(bounds, view, vertex.0),
            y_at(bounds, low, high, vertex.1),
        ));
    }
    let bottom = bounds.origin.y + bounds.size.height;
    builder.line_to(point(
        x_at(bounds, view, vertices.last().unwrap().0),
        bottom,
    ));
    builder.line_to(point(x_at(bounds, view, first.0), bottom));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_poly(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    view: TimeRange,
    low: f64,
    high: f64,
    vertices: &[(f64, f64)],
    width: Pixels,
    color: Hsla,
) {
    if vertices.len() < 2 {
        return;
    }
    let mut builder = PathBuilder::stroke(width);
    let first = vertices[0];
    builder.move_to(point(
        x_at(bounds, view, first.0),
        y_at(bounds, low, high, first.1),
    ));
    for vertex in &vertices[1..] {
        builder.line_to(point(
            x_at(bounds, view, vertex.0),
            y_at(bounds, low, high, vertex.1),
        ));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn fill_rect(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    view: TimeRange,
    axis_low: f64,
    axis_high: f64,
    t0: f64,
    t1: f64,
    low: f64,
    high: f64,
    color: Hsla,
) {
    let mut builder = PathBuilder::fill();
    builder.move_to(point(
        x_at(bounds, view, t0),
        y_at(bounds, axis_low, axis_high, high),
    ));
    builder.line_to(point(
        x_at(bounds, view, t1),
        y_at(bounds, axis_low, axis_high, high),
    ));
    builder.line_to(point(
        x_at(bounds, view, t1),
        y_at(bounds, axis_low, axis_high, low),
    ));
    builder.line_to(point(
        x_at(bounds, view, t0),
        y_at(bounds, axis_low, axis_high, low),
    ));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_line(
    window: &mut Window,
    from: Point<Pixels>,
    to: Point<Pixels>,
    width: Pixels,
    color: Hsla,
) {
    let mut builder = PathBuilder::stroke(width);
    builder.move_to(from);
    builder.line_to(to);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn dot(window: &mut Window, center: Point<Pixels>, color: Hsla) {
    let bounds = Bounds {
        origin: point(center.x - px(3.5), center.y - px(3.5)),
        size: gpui_kit::size(px(7.0), px(7.0)),
    };
    window.paint_quad(quad(
        bounds,
        px(3.5),
        color,
        px(0.0),
        gpui_kit::transparent_black(),
        Default::default(),
    ));
}

fn hatch(bounds: Bounds<Pixels>, window: &mut Window, view: TimeRange, gap: Gap) {
    let left = x_at(bounds, view, gap.start.max(view.start));
    let right = x_at(bounds, view, gap.end.min(view.end));
    if right <= left {
        return;
    }
    let top = bounds.origin.y;
    let bottom = bounds.origin.y + bounds.size.height;
    let color = hsla(0.6, 0.05, 0.55, 0.28);
    let step = px(7.0);
    let mut cursor = left - (bottom - top);
    while cursor < right {
        let start_x = cursor.max(left);
        let end_x = (cursor + (bottom - top)).min(right);
        if end_x > start_x {
            let start_y = top + (start_x - cursor);
            let end_y = top + (end_x - cursor);
            stroke_line(
                window,
                point(start_x, start_y),
                point(end_x, end_y),
                px(1.0),
                color,
            );
        }
        cursor += step;
    }
}

fn inset(bounds: Bounds<Pixels>, pad: Pixels) -> Bounds<Pixels> {
    Bounds {
        origin: point(bounds.origin.x + pad, bounds.origin.y + pad),
        size: gpui_kit::size(
            (bounds.size.width - pad * 2.0).max(px(0.0)),
            (bounds.size.height - pad * 2.0).max(px(0.0)),
        ),
    }
}

fn hsla(h: f32, s: f32, l: f32, a: f32) -> Hsla {
    Hsla { h, s, l, a }
}

fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

pub fn series_color(index: usize) -> Hsla {
    match index % 3 {
        0 => hsla(0.53, 0.72, 0.62, 1.0),
        1 => hsla(0.10, 0.62, 0.62, 1.0),
        _ => hsla(0.42, 0.45, 0.64, 1.0),
    }
}
