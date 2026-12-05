//! Step-curve geometry for offline CAN traces.
//!
//! History-style charts hold each sample until the next one, break the curve
//! across a gap, and may draw a min–max band when several samples share a
//! bucket. This module is the drawing model; the GPUI crate only paints it.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeRange {
    pub start: f64,
    pub end: f64,
}

impl TimeRange {
    pub fn span(self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn contains(self, timestamp: f64) -> bool {
        timestamp >= self.start && timestamp <= self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub value: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    pub start: f64,
    pub end: f64,
}

impl Gap {
    pub fn contains(self, timestamp: f64) -> bool {
        timestamp >= self.start && timestamp < self.end
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StepSegment {
    pub vertices: Vec<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bucket {
    pub t: f64,
    pub first: f64,
    pub low: f64,
    pub high: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavigatorWindow {
    pub left: f64,
    pub width: f64,
}

/// Last sample at or before `timestamp`, unless that instant sits in a gap.
///
/// The previous value runs up to the gap start and does not continue inside it.
/// After the final sample the value holds until the next gap.
pub fn value_at(samples: &[Sample], gaps: &[Gap], timestamp: f64) -> Option<f64> {
    if gaps.iter().any(|gap| gap.contains(timestamp)) {
        return None;
    }
    let mut found = None;
    for sample in samples {
        if sample.t <= timestamp {
            found = Some(sample.value);
        } else {
            break;
        }
    }
    found
}

pub fn step_segments(samples: &[Sample], gaps: &[Gap]) -> Vec<StepSegment> {
    let mut samples: Vec<Sample> = samples
        .iter()
        .copied()
        .filter(|sample| sample.t.is_finite() && sample.value.is_finite())
        .collect();
    samples.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut gaps: Vec<Gap> = gaps
        .iter()
        .copied()
        .filter(|gap| gap.end > gap.start && gap.start.is_finite() && gap.end.is_finite())
        .collect();
    gaps.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut segments = Vec::new();
    let mut current = Vec::new();
    let mut gap_index = 0;
    for sample in samples {
        while gap_index < gaps.len() && gaps[gap_index].end <= sample.t {
            maybe_flush(&mut current, Some(gaps[gap_index].start), &mut segments);
            gap_index += 1;
        }
        if gap_index < gaps.len() && gaps[gap_index].contains(sample.t) {
            continue;
        }
        if let Some(gap) = gaps.get(gap_index) {
            if let Some(last) = current.last() {
                if gap.start > last.t && gap.start < sample.t {
                    maybe_flush(&mut current, Some(gap.start), &mut segments);
                }
            }
        }
        current.push(sample);
    }
    let extend = current.last().and_then(|last| {
        gaps.iter()
            .find(|gap| gap.start > last.t)
            .map(|gap| gap.start)
    });
    maybe_flush(&mut current, extend, &mut segments);
    segments
}

fn maybe_flush(current: &mut Vec<Sample>, extend_to: Option<f64>, out: &mut Vec<StepSegment>) {
    if current.is_empty() {
        return;
    }
    let mut vertices = Vec::new();
    vertices.push((current[0].t, current[0].value));
    for pair in current.windows(2) {
        vertices.push((pair[1].t, pair[0].value));
        vertices.push((pair[1].t, pair[1].value));
    }
    if let Some(end) = extend_to {
        if let Some(&(last_t, last_v)) = vertices.last() {
            if end > last_t {
                vertices.push((end, last_v));
            }
        }
    }
    vertices.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    current.clear();
    if !vertices.is_empty() {
        out.push(StepSegment { vertices });
    }
}

/// Collapse samples in `range` into at most `buckets` min/max buckets.
///
/// `first` is the value at the earliest timestamp in the bucket, which is the
/// step height. `low` and `high` are the band.
pub fn merge_buckets(samples: &[Sample], range: TimeRange, buckets: usize) -> Vec<Bucket> {
    if buckets == 0 || range.end <= range.start {
        return Vec::new();
    }
    let width = (range.end - range.start) / buckets as f64;
    let mut bins: BTreeMap<i64, Bucket> = BTreeMap::new();
    for sample in samples {
        if sample.t < range.start || sample.t > range.end {
            continue;
        }
        let mut index = ((sample.t - range.start) / width).floor() as i64;
        if index >= buckets as i64 {
            index = buckets as i64 - 1;
        }
        if index < 0 {
            index = 0;
        }
        bins.entry(index)
            .and_modify(|bucket| {
                if (sample.t, sample.value) < (bucket.t, bucket.first) {
                    bucket.t = sample.t;
                    bucket.first = sample.value;
                }
                bucket.low = bucket.low.min(sample.value);
                bucket.high = bucket.high.max(sample.value);
            })
            .or_insert(Bucket {
                t: sample.t,
                first: sample.value,
                low: sample.value,
                high: sample.value,
            });
    }
    bins.into_values().collect()
}

pub fn snap_sample(samples: &[Sample], range: TimeRange, timestamp: f64) -> Option<Sample> {
    samples
        .iter()
        .copied()
        .filter(|sample| range.contains(sample.t))
        .min_by(|a, b| {
            (a.t - timestamp)
                .abs()
                .total_cmp(&(b.t - timestamp).abs())
                .then(a.t.total_cmp(&b.t))
        })
}

pub fn interval(start: f64, end: f64) -> f64 {
    (end - start).abs()
}

pub fn navigator_window(domain: TimeRange, view: TimeRange) -> NavigatorWindow {
    let span = (domain.end - domain.start).max(1e-12);
    let start = ((view.start.clamp(domain.start, domain.end)) - domain.start) / span;
    let end = ((view.end.clamp(domain.start, domain.end)) - domain.start) / span;
    NavigatorWindow {
        left: start.clamp(0.0, 1.0),
        width: (end - start).clamp(0.0, 1.0),
    }
}

pub fn zoom_range(
    domain: TimeRange,
    view: TimeRange,
    center: f64,
    factor: f64,
    min_span: f64,
) -> TimeRange {
    if !(factor.is_finite() && factor > 0.0) || domain.end <= domain.start {
        return view;
    }
    let center = center.clamp(view.start.min(view.end), view.start.max(view.end));
    let mut start = center - (center - view.start) * factor;
    let mut end = center + (view.end - center) * factor;
    if end - start < min_span {
        let mid = (start + end) * 0.5;
        start = mid - min_span * 0.5;
        end = mid + min_span * 0.5;
    }
    clamp_span(domain, start, end)
}

pub fn pan_range(domain: TimeRange, view: TimeRange, delta: f64) -> TimeRange {
    if domain.end <= domain.start {
        return view;
    }
    let span = view.span();
    if span >= domain.span() {
        return domain;
    }
    let mut start = view.start + delta;
    let mut end = view.end + delta;
    if start < domain.start {
        start = domain.start;
        end = start + span;
    }
    if end > domain.end {
        end = domain.end;
        start = end - span;
    }
    TimeRange { start, end }
}

fn clamp_span(domain: TimeRange, mut start: f64, mut end: f64) -> TimeRange {
    let span = (end - start).max(0.0);
    if span >= domain.span() {
        return domain;
    }
    if start < domain.start {
        start = domain.start;
        end = start + span;
    }
    if end > domain.end {
        end = domain.end;
        start = end - span;
    }
    TimeRange { start, end }
}

/// Vertical scale for a step chart.
///
/// Samples inside the viewport count, and so does the value held across it when
/// the nearest samples sit just outside. A constant trace is padded so the
/// curve is not divided by zero.
pub fn axis_span(samples: &[Sample], gaps: &[Gap], view: TimeRange) -> (f64, f64) {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    let mut consider = |value: f64| {
        if value.is_finite() {
            low = low.min(value);
            high = high.max(value);
        }
    };
    if let Some(value) = value_at(samples, gaps, view.start) {
        consider(value);
    }
    for sample in samples {
        if sample.t >= view.start && sample.t <= view.end {
            consider(sample.value);
        }
    }
    if view.end > view.start {
        if let Some(value) = value_at(samples, gaps, view.end) {
            consider(value);
        }
    }
    pad_axis(low, high)
}

pub fn pad_axis(low: f64, high: f64) -> (f64, f64) {
    if !low.is_finite() || !high.is_finite() {
        return (0.0, 1.0);
    }
    if (high - low).abs() < 1e-9 {
        return (low - 1.0, high + 1.0);
    }
    let pad = (high - low) * 0.12;
    (low - pad, high + pad)
}

pub fn even_ticks(range: TimeRange, count: usize) -> Vec<f64> {
    if count == 0 || range.end <= range.start {
        return Vec::new();
    }
    if count == 1 {
        return vec![range.start];
    }
    (0..count)
        .map(|index| range.start + range.span() * index as f64 / (count - 1) as f64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: f64, value: f64) -> Sample {
        Sample { t, value }
    }

    #[test]
    fn steps_hold_and_gaps_break_the_curve() {
        let samples = [
            sample(0.0, 1.0),
            sample(2.0, 3.0),
            sample(5.0, 9.0),
            sample(6.0, 5.0),
            sample(8.0, 5.0),
        ];
        let gaps = [Gap {
            start: 4.0,
            end: 6.0,
        }];
        let segments = step_segments(&samples, &gaps);
        assert_eq!(segments.len(), 2);
        assert_eq!(
            segments[0].vertices,
            vec![(0.0, 1.0), (2.0, 1.0), (2.0, 3.0), (4.0, 3.0)]
        );
        assert_eq!(segments[1].vertices, vec![(6.0, 5.0), (8.0, 5.0)]);
        assert!(value_at(&samples, &gaps, 3.0) == Some(3.0));
        assert_eq!(value_at(&samples, &gaps, 4.0), None);
        assert_eq!(value_at(&samples, &gaps, 5.5), None);
        assert_eq!(value_at(&samples, &gaps, 6.0), Some(5.0));
        assert_eq!(value_at(&samples, &gaps, 9.0), Some(5.0));
        assert_eq!(value_at(&samples, &gaps, -1.0), None);
    }

    #[test]
    fn buckets_keep_min_max_and_first_value() {
        let samples = [sample(0.0, 1.0), sample(0.4, 5.0), sample(0.6, 2.0)];
        let buckets = merge_buckets(
            &samples,
            TimeRange {
                start: 0.0,
                end: 1.0,
            },
            1,
        );
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].first, 1.0);
        assert_eq!(buckets[0].low, 1.0);
        assert_eq!(buckets[0].high, 5.0);
    }

    #[test]
    fn snap_stays_inside_the_visible_range() {
        let samples = [sample(0.0, 1.0), sample(5.0, 2.0), sample(9.0, 3.0)];
        let range = TimeRange {
            start: 4.0,
            end: 8.0,
        };
        let snapped = snap_sample(&samples, range, 4.1).unwrap();
        assert_eq!(snapped.t, 5.0);
        assert!(snap_sample(&samples, range, 0.0).unwrap().t == 5.0);
        assert_eq!(interval(5.0, 9.0), 4.0);
    }

    #[test]
    fn zoom_pan_and_navigator_stay_in_domain() {
        let domain = TimeRange {
            start: 0.0,
            end: 100.0,
        };
        let view = TimeRange {
            start: 0.0,
            end: 100.0,
        };
        let zoomed = zoom_range(domain, view, 50.0, 0.5, 1.0);
        assert_eq!(
            zoomed,
            TimeRange {
                start: 25.0,
                end: 75.0
            }
        );
        let panned = pan_range(
            domain,
            TimeRange {
                start: 90.0,
                end: 100.0,
            },
            20.0,
        );
        assert_eq!(
            panned,
            TimeRange {
                start: 90.0,
                end: 100.0,
            }
        );
        let window = navigator_window(
            domain,
            TimeRange {
                start: 25.0,
                end: 75.0,
            },
        );
        assert!((window.left - 0.25).abs() < 1e-9);
        assert!((window.width - 0.5).abs() < 1e-9);
    }

    #[test]
    fn held_value_sets_the_scale_when_the_viewport_has_no_sample() {
        let samples = [sample(0.0, 1000.0), sample(10.0, 1000.0)];
        let view = TimeRange {
            start: 4.0,
            end: 6.0,
        };
        let (low, high) = axis_span(&samples, &[], view);
        assert!(low < 1000.0 && high > 1000.0, "{low}..{high}");
        assert!((high - low) > 1.0);
        let (flat_low, flat_high) = pad_axis(5.0, 5.0);
        assert_eq!((flat_low, flat_high), (4.0, 6.0));
    }
}
