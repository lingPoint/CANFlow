//! In-memory sample cache.
//!
//! Each signal keeps time-ordered raw samples plus two overview resolutions.
//! Raw samples stay authoritative for cursors. Overview rows are only a drawing
//! summary. Decode and the UI share one store through a read-write lock.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use crate::error::{Error, Result};

const FINE_BUCKETS: f64 = 25600.0;
const COARSE_FACTOR: i64 = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotPoint {
    pub timestamp: f64,
    pub low: f64,
    pub high: f64,
    pub sample: f64,
}

#[derive(Clone, Debug, Default)]
struct OverviewCell {
    first_ts: f64,
    first_value: f64,
    low: f64,
    high: f64,
}

#[derive(Clone, Debug, Default)]
struct SignalData {
    /// Sorted by timestamp, then value. Exact `(timestamp, value)` pairs are unique.
    samples: Vec<(f64, f64)>,
    fine: BTreeMap<i64, OverviewCell>,
    coarse: BTreeMap<i64, OverviewCell>,
}

#[derive(Debug, Default)]
struct StoreInner {
    signals: HashMap<String, SignalData>,
    overview: Option<(f64, f64)>,
}

#[derive(Clone, Default)]
pub struct SampleStore {
    inner: Arc<RwLock<StoreInner>>,
}

impl std::fmt::Debug for SampleStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SampleStore").finish_non_exhaustive()
    }
}

impl SampleStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn write_samples(&self, rows: &[(String, f64, f64)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        for (_, timestamp, value) in rows {
            if !timestamp.is_finite() || !value.is_finite() {
                return Err(Error::message("样本时间或数值不是有限数"));
            }
        }
        let mut ordered = rows.to_vec();
        ordered.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then(left.1.total_cmp(&right.1))
                .then(left.2.total_cmp(&right.2))
        });
        let mut inner = self.write_guard()?;
        if let Some((origin, step)) = inner.overview {
            merge_overview_rows(&mut inner.signals, &ordered, origin, step);
        }
        let mut index = 0;
        while index < ordered.len() {
            let signal = ordered[index].0.clone();
            let start = index;
            while index < ordered.len() && ordered[index].0 == signal {
                index += 1;
            }
            let incoming: Vec<(f64, f64)> = ordered[start..index]
                .iter()
                .map(|(_, timestamp, value)| (*timestamp, *value))
                .collect();
            let data = inner.signals.entry(signal).or_default();
            merge_samples(&mut data.samples, &incoming);
        }
        Ok(())
    }

    pub fn configure_overview(&self, first: f64, last: f64) -> Result<()> {
        if !first.is_finite() || !last.is_finite() || last < first {
            return Err(Error::message("无效的总览时间范围"));
        }
        let mut inner = self.write_guard()?;
        if inner.overview.is_none() {
            let step = ((last - first) / FINE_BUCKETS).max(1e-6);
            inner.overview = Some((first, step));
            let rows: Vec<(String, f64, f64)> = inner
                .signals
                .iter()
                .flat_map(|(signal, data)| {
                    data.samples
                        .iter()
                        .map(move |(timestamp, value)| (signal.clone(), *timestamp, *value))
                })
                .collect();
            merge_overview_rows(&mut inner.signals, &rows, first, step);
        }
        Ok(())
    }

    pub fn nearest_sample(
        &self,
        signal: &str,
        timestamp: f64,
        start: f64,
        end: f64,
    ) -> Result<Option<(f64, f64)>> {
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(None);
        };
        let before = last_in_range(&data.samples, start, timestamp.min(end), true);
        let after = first_in_range(&data.samples, timestamp.max(start), end);
        let closer = |left: (f64, f64), right: (f64, f64)| {
            if (left.0 - timestamp).abs() <= (right.0 - timestamp).abs() {
                left
            } else {
                right
            }
        };
        Ok(match (before, after) {
            (Some(left), Some(right)) => Some(closer(left, right)),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        })
    }

    /// Raw samples that draw the current view, including the frame held at `start`.
    ///
    /// The held frame keeps the step curve connected when the window opens
    /// between two samples. Samples inside `[start, end]` are the frames
    /// themselves, not a decimated display bin.
    pub fn view_samples(&self, signal: &str, start: f64, end: f64) -> Result<Vec<(f64, f64)>> {
        if end < start {
            return Ok(Vec::new());
        }
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(Vec::new());
        };
        let lo = lower_bound_ts(&data.samples, start);
        let hi = upper_bound_ts(&data.samples, end);
        let mut samples = Vec::with_capacity(hi.saturating_sub(lo) + 1);
        if lo > 0 && data.samples[lo - 1].0 < start {
            samples.push(data.samples[lo - 1]);
        }
        samples.extend_from_slice(&data.samples[lo..hi]);
        Ok(samples)
    }

    /// Neighboring raw frame of `timestamp`. `forward` looks later in the log.
    pub fn neighbor_sample(
        &self,
        signal: &str,
        timestamp: f64,
        forward: bool,
    ) -> Result<Option<(f64, f64)>> {
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(None);
        };
        if forward {
            let index = data
                .samples
                .partition_point(|sample| sample.0 <= timestamp + 1e-9);
            Ok(data.samples.get(index).copied())
        } else {
            let index = data
                .samples
                .partition_point(|sample| sample.0 < timestamp - 1e-9);
            Ok(index.checked_sub(1).map(|index| data.samples[index]))
        }
    }

    /// Raw value held at `timestamp`: the last sample at or before that instant.
    pub fn held_value(&self, signal: &str, timestamp: f64) -> Result<Option<f64>> {
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(None);
        };
        Ok(
            last_in_range(&data.samples, f64::NEG_INFINITY, timestamp, true)
                .map(|(_, value)| value),
        )
    }

    pub fn plot_points(
        &self,
        signal: &str,
        start: f64,
        end: f64,
        max_bins: usize,
    ) -> Result<Vec<PlotPoint>> {
        if max_bins == 0 {
            return Err(Error::message("max_bins must be positive"));
        }
        if end <= start {
            return Ok(Vec::new());
        }
        let inner = self.read_guard()?;
        let width = (end - start) / max_bins as f64;
        if let Some((origin, step)) = inner.overview {
            if width >= step {
                let data = inner.signals.get(signal);
                let points = overview_points(data, start, end, max_bins, origin, step);
                let samples = data.map(|data| data.samples.as_slice()).unwrap_or(&[]);
                return Ok(hold_into_view(samples, start, points));
            }
        }
        let Some(data) = inner.signals.get(signal) else {
            return Ok(Vec::new());
        };
        Ok(hold_into_view(
            &data.samples,
            start,
            raw_plot_points(&data.samples, start, end, width),
        ))
    }

    pub fn overview_extent(&self, signal: &str) -> Result<Option<(f64, f64)>> {
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(None);
        };
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let mut any = false;
        for cell in data.fine.values().chain(data.coarse.values()) {
            any = true;
            if cell.low < low {
                low = cell.low;
            }
            if cell.high > high {
                high = cell.high;
            }
        }
        Ok(any.then_some((low, high)))
    }

    /// Points where a real sample exists on both sides of a viewport edge.
    pub fn viewport_edges(&self, signal: &str, start: f64, end: f64) -> Result<Vec<(f64, f64)>> {
        let inner = self.read_guard()?;
        let Some(data) = inner.signals.get(signal) else {
            return Ok(Vec::new());
        };
        let mut edges = Vec::new();
        for boundary in [start, end] {
            let before = last_in_range(&data.samples, f64::NEG_INFINITY, boundary, false);
            let after = first_in_range(&data.samples, boundary, f64::INFINITY);
            if let (Some((left_t, left_v)), Some((right_t, right_v))) = (before, after) {
                if left_t < boundary && boundary < right_t {
                    let ratio = (boundary - left_t) / (right_t - left_t);
                    edges.push((boundary, left_v + ratio * (right_v - left_v)));
                }
            }
        }
        Ok(edges)
    }

    fn read_guard(&self) -> Result<std::sync::RwLockReadGuard<'_, StoreInner>> {
        self.inner
            .read()
            .map_err(|_| Error::message("样本库锁已损坏"))
    }

    fn write_guard(&self) -> Result<std::sync::RwLockWriteGuard<'_, StoreInner>> {
        self.inner
            .write()
            .map_err(|_| Error::message("样本库锁已损坏"))
    }
}

fn sample_order(left: (f64, f64), right: (f64, f64)) -> std::cmp::Ordering {
    left.0.total_cmp(&right.0).then(left.1.total_cmp(&right.1))
}

fn same_sample(left: (f64, f64), right: (f64, f64)) -> bool {
    left.0 == right.0 && left.1 == right.1
}

fn merge_samples(samples: &mut Vec<(f64, f64)>, incoming: &[(f64, f64)]) {
    if incoming.is_empty() {
        return;
    }
    if samples.is_empty() {
        for sample in incoming {
            if samples
                .last()
                .is_none_or(|last| !same_sample(*last, *sample))
            {
                samples.push(*sample);
            }
        }
        return;
    }
    if sample_order(*samples.last().unwrap(), incoming[0]) != std::cmp::Ordering::Greater
        && incoming
            .windows(2)
            .all(|pair| sample_order(pair[0], pair[1]) != std::cmp::Ordering::Greater)
    {
        for sample in incoming {
            match samples.last() {
                Some(last) if same_sample(*last, *sample) => {}
                Some(last) if sample_order(*last, *sample) == std::cmp::Ordering::Greater => {
                    insert_sample(samples, *sample);
                }
                _ => samples.push(*sample),
            }
        }
        return;
    }
    for sample in incoming {
        insert_sample(samples, *sample);
    }
}

fn insert_sample(samples: &mut Vec<(f64, f64)>, sample: (f64, f64)) {
    match samples.binary_search_by(|probe| sample_order(*probe, sample)) {
        Ok(_) => {}
        Err(index) => samples.insert(index, sample),
    }
}

fn merge_overview_rows(
    signals: &mut HashMap<String, SignalData>,
    rows: &[(String, f64, f64)],
    origin: f64,
    step: f64,
) {
    let mut fine: HashMap<(String, i64), [f64; 4]> = HashMap::new();
    for (signal, timestamp, value) in rows {
        let bucket = ((*timestamp - origin) / step).floor() as i64;
        merge_bucket(
            &mut fine,
            (signal.clone(), bucket),
            *timestamp,
            *value,
            *value,
            *value,
        );
    }
    let mut coarse: HashMap<(String, i64), [f64; 4]> = HashMap::new();
    for ((signal, bucket), values) in &fine {
        merge_bucket(
            &mut coarse,
            (signal.clone(), bucket.div_euclid(COARSE_FACTOR)),
            values[0],
            values[1],
            values[2],
            values[3],
        );
    }
    apply_overview(signals, &fine, true);
    apply_overview(signals, &coarse, false);
}

fn apply_overview(
    signals: &mut HashMap<String, SignalData>,
    summary: &HashMap<(String, i64), [f64; 4]>,
    fine: bool,
) {
    for ((signal, bucket), values) in summary {
        let data = signals.entry(signal.clone()).or_default();
        let target = if fine {
            data.fine.entry(*bucket)
        } else {
            data.coarse.entry(*bucket)
        };
        match target {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(OverviewCell {
                    first_ts: values[0],
                    first_value: values[1],
                    low: values[2],
                    high: values[3],
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let cell = slot.get_mut();
                if (values[0], values[1]) < (cell.first_ts, cell.first_value) {
                    cell.first_ts = values[0];
                    cell.first_value = values[1];
                }
                if values[2] < cell.low {
                    cell.low = values[2];
                }
                if values[3] > cell.high {
                    cell.high = values[3];
                }
            }
        }
    }
}

fn merge_bucket(
    target: &mut HashMap<(String, i64), [f64; 4]>,
    key: (String, i64),
    timestamp: f64,
    value: f64,
    low: f64,
    high: f64,
) {
    match target.get_mut(&key) {
        None => {
            target.insert(key, [timestamp, value, low, high]);
        }
        Some(item) => {
            if (timestamp, value) < (item[0], item[1]) {
                item[0] = timestamp;
                item[1] = value;
            }
            if low < item[2] {
                item[2] = low;
            }
            if high > item[3] {
                item[3] = high;
            }
        }
    }
}

fn lower_bound_ts(samples: &[(f64, f64)], timestamp: f64) -> usize {
    samples.partition_point(|sample| sample.0 < timestamp)
}

fn upper_bound_ts(samples: &[(f64, f64)], timestamp: f64) -> usize {
    samples.partition_point(|sample| sample.0 <= timestamp)
}

/// Last sample in `[start, end]`. When `prefer_high_value` is set, a timestamp
/// tie keeps the largest value, matching `ORDER BY timestamp DESC LIMIT 1`.
fn last_in_range(
    samples: &[(f64, f64)],
    start: f64,
    end: f64,
    prefer_high_value: bool,
) -> Option<(f64, f64)> {
    if end < start {
        return None;
    }
    let lo = lower_bound_ts(samples, start);
    let hi = upper_bound_ts(samples, end);
    if lo >= hi {
        return None;
    }
    if prefer_high_value {
        return Some(samples[hi - 1]);
    }
    let timestamp = samples[hi - 1].0;
    let mut index = hi - 1;
    while index > lo && samples[index - 1].0 == timestamp {
        index -= 1;
    }
    Some(samples[index])
}

/// First sample in `[start, end]`. Timestamp ties keep the smallest value.
fn first_in_range(samples: &[(f64, f64)], start: f64, end: f64) -> Option<(f64, f64)> {
    if end < start {
        return None;
    }
    let lo = lower_bound_ts(samples, start);
    let hi = upper_bound_ts(samples, end);
    (lo < hi).then_some(samples[lo])
}

/// Keep the sample that is still held at the left edge of the view.
///
/// A zoomed window can sit between two frames. The step curve still has to
/// start from the last frame at or before `start`, or the trace disappears.
fn hold_into_view(
    samples: &[(f64, f64)],
    start: f64,
    mut points: Vec<PlotPoint>,
) -> Vec<PlotPoint> {
    if points.first().is_some_and(|point| point.timestamp <= start) {
        return points;
    }
    let index = lower_bound_ts(samples, start);
    if index == 0 {
        return points;
    }
    let (timestamp, value) = samples[index - 1];
    points.insert(
        0,
        PlotPoint {
            timestamp,
            sample: value,
            low: value,
            high: value,
        },
    );
    points
}

fn raw_plot_points(samples: &[(f64, f64)], start: f64, end: f64, width: f64) -> Vec<PlotPoint> {
    let lo = lower_bound_ts(samples, start);
    let hi = upper_bound_ts(samples, end);
    let mut bins: BTreeMap<i64, [f64; 4]> = BTreeMap::new();
    for &(timestamp, value) in &samples[lo..hi] {
        let bucket = ((timestamp - start) / width) as i64;
        match bins.get_mut(&bucket) {
            None => {
                bins.insert(bucket, [timestamp, value, value, value]);
            }
            Some(item) => {
                if timestamp < item[0] || (timestamp == item[0] && value < item[1]) {
                    item[0] = timestamp;
                    item[1] = value;
                }
                if value < item[2] {
                    item[2] = value;
                }
                if value > item[3] {
                    item[3] = value;
                }
            }
        }
    }
    bins.into_values()
        .map(|values| PlotPoint {
            timestamp: values[0],
            sample: values[1],
            low: values[2],
            high: values[3],
        })
        .collect()
}

fn overview_points(
    data: Option<&SignalData>,
    start: f64,
    end: f64,
    max_bins: usize,
    origin: f64,
    mut step: f64,
) -> Vec<PlotPoint> {
    let width = (end - start) / max_bins as f64;
    let level = if step * 16.0 <= width { 1 } else { 0 };
    step *= 16f64.powi(level);
    let mut first_bucket = ((start - origin) / step).ceil() as i64 + 1;
    let stop_bucket = ((end - origin) / step).floor() as i64 - 1;
    let mut left = origin + first_bucket as f64 * step;
    let mut right = origin + stop_bucket as f64 * step;
    if right <= left {
        first_bucket = stop_bucket;
        left = end;
        right = end;
    }
    let mut bins: HashMap<i64, [f64; 4]> = HashMap::new();
    if let Some(data) = data {
        let overview = if level == 1 { &data.coarse } else { &data.fine };
        for cell in overview
            .range(first_bucket..stop_bucket)
            .map(|(_, cell)| cell)
        {
            let plot_bucket = bin_index(cell.first_ts, start, width, max_bins);
            merge_bin(
                &mut bins,
                plot_bucket,
                cell.first_ts,
                cell.first_value,
                cell.low,
                cell.high,
            );
        }
        let guard = ulp(start).max(ulp(end)).max(ulp(origin)) * 2.0;
        for (lo, hi) in [
            (start, (left + guard).min(end)),
            ((right - guard).max(start), end),
        ] {
            let from = lower_bound_ts(&data.samples, lo);
            let to = upper_bound_ts(&data.samples, hi);
            for &(timestamp, value) in &data.samples[from..to] {
                let plot_bucket = bin_index(timestamp, start, width, max_bins);
                merge_bin(&mut bins, plot_bucket, timestamp, value, value, value);
            }
        }
    }
    let mut ordered: Vec<_> = bins.into_iter().collect();
    ordered.sort_by_key(|(bucket, _)| *bucket);
    ordered
        .into_iter()
        .map(|(_, values)| PlotPoint {
            timestamp: values[0],
            sample: values[1],
            low: values[2],
            high: values[3],
        })
        .collect()
}

fn bin_index(timestamp: f64, start: f64, width: f64, max_bins: usize) -> i64 {
    let mut bucket = ((timestamp - start) / width) as i64;
    if bucket < 0 {
        bucket = 0;
    }
    if bucket > max_bins as i64 {
        bucket = max_bins as i64;
    }
    bucket
}

fn merge_bin(
    bins: &mut HashMap<i64, [f64; 4]>,
    bucket: i64,
    timestamp: f64,
    value: f64,
    low: f64,
    high: f64,
) {
    match bins.get_mut(&bucket) {
        None => {
            bins.insert(bucket, [timestamp, value, low, high]);
        }
        Some(item) => {
            if (timestamp, value) < (item[0], item[1]) {
                item[0] = timestamp;
                item[1] = value;
            }
            if low < item[2] {
                item[2] = low;
            }
            if high > item[3] {
                item[3] = high;
            }
        }
    }
}

fn ulp(value: f64) -> f64 {
    if value == 0.0 {
        f64::MIN_POSITIVE
    } else {
        let bits = value.abs().to_bits();
        let next = f64::from_bits(bits + 1);
        (next - value.abs()).abs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_samples_nearest_and_minmax_bins() {
        let store = SampleStore::new();
        let rows = vec![
            ("Speed".into(), 0.0, 1.0),
            ("Speed".into(), 0.0, 1.0),
            ("Speed".into(), 0.2, 5.0),
            ("Speed".into(), 0.4, 2.0),
            ("Speed".into(), 10.0, 3.0),
        ];
        store.write_samples(&rows).unwrap();
        let nearest = store
            .nearest_sample("Speed", 0.3, 0.0, 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(nearest.0, 0.2);
        assert_eq!(nearest.1, 5.0);
        let points = store.plot_points("Speed", 0.0, 1.0, 2).unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].low, 1.0);
        assert_eq!(points[0].high, 5.0);
        assert_eq!(points[0].sample, 1.0);
        store.configure_overview(0.0, 25600.0).unwrap();
        let extent = store.overview_extent("Speed").unwrap().unwrap();
        assert_eq!(extent, (1.0, 5.0));
        store.write_samples(&[("Speed".into(), 20.0, 9.0)]).unwrap();
        let extent = store.overview_extent("Speed").unwrap().unwrap();
        assert_eq!(extent, (1.0, 9.0));
        let wide = store.plot_points("Speed", 0.0, 100.0, 4).unwrap();
        let low = wide
            .iter()
            .map(|point| point.low)
            .fold(f64::INFINITY, f64::min);
        let high = wide
            .iter()
            .map(|point| point.high)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            low <= 1.0 && high >= 9.0,
            "wide plot lost extrema: {wide:?}"
        );
        let edges = store.viewport_edges("Speed", 0.1, 0.3).unwrap();
        assert_eq!(edges.len(), 2);
        assert!((edges[0].0 - 0.1).abs() < 1e-9);
    }

    #[test]
    fn zoomed_window_keeps_the_frame_held_from_before_it() {
        let store = SampleStore::new();
        store
            .write_samples(&[("Speed".into(), 1.0, 4.0), ("Speed".into(), 5.0, 9.0)])
            .unwrap();
        let points = store.plot_points("Speed", 2.0, 3.0, 900).unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].timestamp, 1.0);
        assert_eq!(points[0].sample, 4.0);
        assert_eq!(store.held_value("Speed", 2.5).unwrap(), Some(4.0));
        assert_eq!(store.held_value("Speed", 5.0).unwrap(), Some(9.0));
        assert_eq!(store.held_value("Speed", 0.5).unwrap(), None);
        assert_eq!(
            store.view_samples("Speed", 2.0, 3.0).unwrap(),
            vec![(1.0, 4.0)]
        );
        assert_eq!(
            store.view_samples("Speed", 1.0, 5.0).unwrap(),
            vec![(1.0, 4.0), (5.0, 9.0)]
        );
        assert_eq!(
            store.neighbor_sample("Speed", 1.0, true).unwrap(),
            Some((5.0, 9.0))
        );
        assert_eq!(
            store.neighbor_sample("Speed", 5.0, false).unwrap(),
            Some((1.0, 4.0))
        );
    }

    #[test]
    fn cloned_store_shares_writes_across_threads() {
        let store = SampleStore::new();
        let writer = store.clone();
        let handle = std::thread::spawn(move || {
            writer.write_samples(&[("Speed".into(), 1.0, 4.0)]).unwrap();
            writer.configure_overview(0.0, 10.0).unwrap();
        });
        handle.join().unwrap();
        let nearest = store
            .nearest_sample("Speed", 1.0, 0.0, 2.0)
            .unwrap()
            .unwrap();
        assert_eq!(nearest, (1.0, 4.0));
        assert_eq!(store.overview_extent("Speed").unwrap(), Some((4.0, 4.0)));
    }
}
