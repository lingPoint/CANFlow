//! SQLite sample cache.
//!
//! The schema follows CANFlow 3.1.4: a WAL sample table plus two overview
//! resolutions. Raw samples stay authoritative for cursors. Overview rows are
//! only a drawing summary.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotPoint {
    pub timestamp: f64,
    pub low: f64,
    pub high: f64,
    pub sample: f64,
}

pub struct SampleStore {
    conn: Connection,
}

impl SampleStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        Self::configure(conn)
    }

    fn configure(conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(30))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS samples (
                signal TEXT NOT NULL,
                timestamp REAL NOT NULL,
                value REAL NOT NULL,
                PRIMARY KEY (signal, timestamp, value)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS overview_config (origin REAL, step REAL);
            CREATE TABLE IF NOT EXISTS overview (
                signal TEXT,
                level INTEGER,
                bucket INTEGER,
                first_ts REAL,
                first_value REAL,
                low REAL,
                high REAL,
                PRIMARY KEY (signal, level, bucket)
            ) WITHOUT ROWID;",
        )?;
        Ok(Self { conn })
    }

    pub fn journal_mode(&self) -> Result<String> {
        let mode: String = self
            .conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    pub fn write_samples(&mut self, rows: &[(String, f64, f64)]) -> Result<()> {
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
        let tx = self.conn.transaction()?;
        for (signal, timestamp, value) in &ordered {
            tx.execute(
                "INSERT OR IGNORE INTO samples VALUES (?1, ?2, ?3)",
                params![signal, timestamp, value],
            )?;
        }
        if let Some((origin, step)) = overview_config(&tx)? {
            write_overview(&tx, &ordered, origin, step)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn configure_overview(&mut self, first: f64, last: f64) -> Result<()> {
        if !first.is_finite() || !last.is_finite() || last < first {
            return Err(Error::message("无效的总览时间范围"));
        }
        let tx = self.conn.transaction()?;
        if overview_config(&tx)?.is_none() {
            let step = ((last - first) / 25600.0).max(1e-6);
            tx.execute(
                "INSERT INTO overview_config VALUES (?1, ?2)",
                params![first, step],
            )?;
            let mut stmt = tx.prepare("SELECT signal, timestamp, value FROM samples")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, f64>(1)?,
                        row.get::<_, f64>(2)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(stmt);
            for chunk in rows.chunks(16_000) {
                write_overview(&tx, chunk, first, step)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn nearest_sample(
        &self,
        signal: &str,
        timestamp: f64,
        start: f64,
        end: f64,
    ) -> Result<Option<(f64, f64)>> {
        let before = self
            .conn
            .query_row(
                "SELECT timestamp, value FROM samples
                 WHERE signal = ?1 AND timestamp >= ?2 AND timestamp <= ?3
                 ORDER BY timestamp DESC LIMIT 1",
                params![signal, start, timestamp.min(end)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let after = self
            .conn
            .query_row(
                "SELECT timestamp, value FROM samples
                 WHERE signal = ?1 AND timestamp >= ?2 AND timestamp <= ?3
                 ORDER BY timestamp ASC LIMIT 1",
                params![signal, timestamp.max(start), end],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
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
        let width = (end - start) / max_bins as f64;
        if let Some((origin, step)) = overview_config(&self.conn)? {
            if width >= step {
                return Ok(overview_points(
                    &self.conn, signal, start, end, max_bins, origin, step,
                )?);
            }
        }
        let mut stmt = self.conn.prepare(
            "WITH bins AS (
                SELECT CAST((timestamp - ?1) / ?2 AS INTEGER) AS bucket,
                       MIN(timestamp) AS first_ts,
                       MIN(value) AS low,
                       MAX(value) AS high
                FROM samples
                WHERE signal = ?3 AND timestamp BETWEEN ?4 AND ?5
                GROUP BY bucket
            )
            SELECT first_ts, low, high,
                (SELECT value FROM samples
                 WHERE signal = ?3 AND timestamp = first_ts
                 ORDER BY value LIMIT 1) AS sample_value
            FROM bins ORDER BY bucket",
        )?;
        let rows = stmt.query_map(params![start, width, signal, start, end], |row| {
            Ok(PlotPoint {
                timestamp: row.get(0)?,
                low: row.get(1)?,
                high: row.get(2)?,
                sample: row.get(3)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::from)
    }

    pub fn overview_extent(&self, signal: &str) -> Result<Option<(f64, f64)>> {
        // MIN/MAX always yields one row; both columns are NULL when the signal is absent.
        self.conn
            .query_row(
                "SELECT MIN(low), MAX(high) FROM overview WHERE signal = ?1",
                [signal],
                |row| {
                    let low: Option<f64> = row.get(0)?;
                    let high: Option<f64> = row.get(1)?;
                    Ok(low.zip(high))
                },
            )
            .map_err(Error::from)
    }

    /// Points where a real sample exists on both sides of a viewport edge.
    pub fn viewport_edges(&self, signal: &str, start: f64, end: f64) -> Result<Vec<(f64, f64)>> {
        let mut edges = Vec::new();
        for boundary in [start, end] {
            let before = self
                .conn
                .query_row(
                    "SELECT timestamp, value FROM samples
                     WHERE signal = ?1 AND timestamp <= ?2
                     ORDER BY timestamp DESC, value ASC LIMIT 1",
                    params![signal, boundary],
                    |row| Ok((row.get::<_, f64>(0)?, row.get::<_, f64>(1)?)),
                )
                .optional()?;
            let after = self
                .conn
                .query_row(
                    "SELECT timestamp, value FROM samples
                     WHERE signal = ?1 AND timestamp >= ?2
                     ORDER BY timestamp ASC, value ASC LIMIT 1",
                    params![signal, boundary],
                    |row| Ok((row.get::<_, f64>(0)?, row.get::<_, f64>(1)?)),
                )
                .optional()?;
            if let (Some((left_t, left_v)), Some((right_t, right_v))) = (before, after) {
                if left_t < boundary && boundary < right_t {
                    let ratio = (boundary - left_t) / (right_t - left_t);
                    edges.push((boundary, left_v + ratio * (right_v - left_v)));
                }
            }
        }
        Ok(edges)
    }
}

fn overview_config(conn: &Connection) -> Result<Option<(f64, f64)>> {
    conn.query_row("SELECT origin, step FROM overview_config", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })
    .optional()
    .map_err(Error::from)
}

fn write_overview(
    conn: &Connection,
    rows: &[(String, f64, f64)],
    origin: f64,
    step: f64,
) -> Result<()> {
    let mut fine: HashMap<(String, i64), [f64; 4]> = HashMap::new();
    for (signal, timestamp, value) in rows {
        let bucket = ((*timestamp - origin) / step).floor() as i64;
        merge(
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
        merge(
            &mut coarse,
            (signal.clone(), bucket.div_euclid(16)),
            values[0],
            values[1],
            values[2],
            values[3],
        );
    }
    for (summary, level) in [(&fine, 0_i64), (&coarse, 1_i64)] {
        for ((signal, bucket), values) in summary {
            conn.execute(
                "INSERT INTO overview VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(signal, level, bucket) DO UPDATE SET
                 first_ts = MIN(first_ts, excluded.first_ts),
                 first_value = CASE
                     WHEN excluded.first_ts < first_ts THEN excluded.first_value
                     WHEN excluded.first_ts = first_ts THEN MIN(first_value, excluded.first_value)
                     ELSE first_value END,
                 low = MIN(low, excluded.low),
                 high = MAX(high, excluded.high)",
                params![signal, level, bucket, values[0], values[1], values[2], values[3]],
            )?;
        }
    }
    Ok(())
}

fn merge(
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

fn overview_points(
    conn: &Connection,
    signal: &str,
    start: f64,
    end: f64,
    max_bins: usize,
    origin: f64,
    mut step: f64,
) -> Result<Vec<PlotPoint>> {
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
    let mut stmt = conn.prepare(
        "SELECT first_ts, first_value, low, high FROM overview
         WHERE signal = ?1 AND level = ?2 AND bucket >= ?3 AND bucket < ?4
         ORDER BY bucket",
    )?;
    let rows = stmt.query_map(params![signal, level, first_bucket, stop_bucket], |row| {
        Ok((
            row.get::<_, f64>(0)?,
            row.get::<_, f64>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, f64>(3)?,
        ))
    })?;
    for row in rows {
        let (timestamp, value, low, high) = row?;
        let bucket = bin_index(timestamp, start, width, max_bins);
        merge_bin(&mut bins, bucket, timestamp, value, low, high);
    }
    drop(stmt);
    let guard = ulp(start).max(ulp(end)).max(ulp(origin)) * 2.0;
    for (lo, hi) in [
        (start, (left + guard).min(end)),
        ((right - guard).max(start), end),
    ] {
        let mut stmt = conn.prepare(
            "SELECT timestamp, value FROM samples
             WHERE signal = ?1 AND timestamp BETWEEN ?2 AND ?3",
        )?;
        let rows = stmt.query_map(params![signal, lo, hi], |row| {
            Ok((row.get::<_, f64>(0)?, row.get::<_, f64>(1)?))
        })?;
        for row in rows {
            let (timestamp, value) = row?;
            let bucket = bin_index(timestamp, start, width, max_bins);
            merge_bin(&mut bins, bucket, timestamp, value, value, value);
        }
    }
    let mut ordered: Vec<_> = bins.into_iter().collect();
    ordered.sort_by_key(|(bucket, _)| *bucket);
    Ok(ordered
        .into_iter()
        .map(|(_, values)| PlotPoint {
            timestamp: values[0],
            sample: values[1],
            low: values[2],
            high: values[3],
        })
        .collect())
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

    fn temp_db() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "canflow-store-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn wal_samples_nearest_and_minmax_bins() {
        let path = temp_db();
        let mut store = SampleStore::open(&path).unwrap();
        assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");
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
        let _ = std::fs::remove_file(path);
    }
}
