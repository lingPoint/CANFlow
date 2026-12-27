//! Sequential multi-file replay planning.
//!
//! Files play in capture-time order. Overlapping ranges are rejected. Gaps stay
//! on the timeline. Nothing here writes a merged BLF.
//!
//! [`load_sequence`] is the import path: each file is read once, then the plan
//! is built from those frames. [`prepare_sequence`] stays as a convenience that
//! returns only the plan. [`ImportJob`] runs that same path on a background
//! thread and publishes bytes-read progress.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::blf::{self, FileSignature, RecordedFrame};
use crate::error::{Error, Result};
use crate::signal::SignalKey;
use crate::waveform::TimeRange;

#[derive(Clone, Debug, PartialEq)]
pub struct PayloadExtent {
    pub channel: u16,
    pub frame_id: u32,
    pub extended: bool,
    pub max_len: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaptureFile {
    pub path: PathBuf,
    pub first: f64,
    pub last: f64,
    pub frames: u64,
    pub channels: Vec<u16>,
    pub max_payloads: Vec<PayloadExtent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReplayGap {
    pub start: f64,
    pub end: f64,
    pub after: PathBuf,
    pub before: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReplayPlan {
    pub files: Vec<CaptureFile>,
    pub gaps: Vec<ReplayGap>,
}

impl ReplayPlan {
    pub fn start(&self) -> Option<f64> {
        self.files.first().map(|file| file.first)
    }

    pub fn end(&self) -> Option<f64> {
        self.files.last().map(|file| file.last)
    }

    pub fn domain(&self) -> Option<TimeRange> {
        Some(TimeRange {
            start: self.start()?,
            end: self.end()?,
        })
    }

    pub fn clamp(&self, timestamp: f64) -> f64 {
        match (self.start(), self.end()) {
            (Some(start), Some(end)) => timestamp.clamp(start, end),
            _ => timestamp,
        }
    }

    pub fn gap_at(&self, timestamp: f64) -> Option<&ReplayGap> {
        self.gaps
            .iter()
            .find(|gap| timestamp >= gap.start && timestamp < gap.end)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Stopped,
    Paused { at: f64 },
    Playing { at: f64 },
}

impl Transport {
    pub fn at(&self) -> Option<f64> {
        match self {
            Self::Stopped => None,
            Self::Paused { at } | Self::Playing { at } => Some(*at),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Backfill {
    pub signals: Vec<SignalKey>,
    pub prefer: TimeRange,
}

#[derive(Clone, Debug)]
pub struct Playback {
    pub plan: ReplayPlan,
    pub transport: Transport,
    pub selected: Vec<SignalKey>,
}

impl Playback {
    pub fn new(plan: ReplayPlan) -> Self {
        Self {
            plan,
            transport: Transport::Stopped,
            selected: Vec::new(),
        }
    }

    pub fn play(&mut self) {
        let at = match self.transport {
            Transport::Playing { at } | Transport::Paused { at } => at,
            Transport::Stopped => self.plan.start().unwrap_or(0.0),
        };
        self.transport = Transport::Playing { at };
    }

    pub fn pause(&mut self) {
        if let Transport::Playing { at } = self.transport {
            self.transport = Transport::Paused { at };
        }
    }

    pub fn stop(&mut self) {
        self.transport = Transport::Stopped;
    }

    pub fn seek(&mut self, timestamp: f64) {
        let at = self.plan.clamp(timestamp);
        self.transport = match self.transport {
            Transport::Playing { .. } => Transport::Playing { at },
            Transport::Stopped | Transport::Paused { .. } => Transport::Paused { at },
        };
    }

    /// Move a playing head forward. Stops advancing at the end of the plan.
    pub fn advance(&mut self, delta: f64) {
        let Transport::Playing { at } = self.transport else {
            return;
        };
        let Some(end) = self.plan.end() else {
            return;
        };
        let next = at + delta.max(0.0);
        if next >= end {
            self.transport = Transport::Paused { at: end };
        } else {
            self.transport = Transport::Playing { at: next };
        }
    }

    /// Newly selected signals are the ones a later backfill pass should draw.
    /// The visible range is the preferred interval; the rest of the capture follows.
    pub fn select_more(&mut self, signals: &[SignalKey], prefer: TimeRange) -> Backfill {
        let fresh = signals
            .iter()
            .filter(|key| !self.selected.iter().any(|have| have == *key))
            .cloned()
            .collect::<Vec<_>>();
        self.selected.extend(fresh.iter().cloned());
        Backfill {
            signals: fresh,
            prefer,
        }
    }
}

pub fn plan_replays(mut files: Vec<CaptureFile>) -> Result<ReplayPlan> {
    if files.is_empty() {
        return Err(Error::message("请选择至少一个 BLF 文件"));
    }
    for file in &files {
        if !file.first.is_finite() || !file.last.is_finite() || file.last < file.first {
            return Err(Error::message(format!(
                "{}: 无效的采集时间范围",
                file.path.display()
            )));
        }
    }
    files.sort_by(|left, right| {
        left.first.total_cmp(&right.first).then_with(|| {
            left.path
                .to_string_lossy()
                .to_lowercase()
                .cmp(&right.path.to_string_lossy().to_lowercase())
        })
    });
    let mut gaps = Vec::new();
    for pair in files.windows(2) {
        let previous = &pair[0];
        let current = &pair[1];
        if current.first < previous.last {
            return Err(Error::message(format!(
                "时间重叠：{} 结束于 {:.6}，{} 开始于 {:.6}",
                previous.path.display(),
                previous.last,
                current.path.display(),
                current.first
            )));
        }
        if current.first > previous.last {
            gaps.push(ReplayGap {
                start: previous.last,
                end: current.first,
                after: previous.path.clone(),
                before: current.path.clone(),
            });
        }
    }
    Ok(ReplayPlan { files, gaps })
}

pub fn inspect_frames(path: &Path, frames: &[RecordedFrame]) -> Result<CaptureFile> {
    if frames.is_empty() {
        return Err(Error::message(format!(
            "{}: 没有 CAN/CAN FD 数据帧",
            path.display()
        )));
    }
    let mut first = f64::INFINITY;
    let mut last = f64::NEG_INFINITY;
    let mut channels = Vec::new();
    let mut payloads: Vec<PayloadExtent> = Vec::new();
    for frame in frames {
        first = first.min(frame.timestamp);
        last = last.max(frame.timestamp);
        if !channels.contains(&frame.channel) {
            channels.push(frame.channel);
        }
        if let Some(extent) = payloads.iter_mut().find(|item| {
            item.channel == frame.channel
                && item.frame_id == frame.id
                && item.extended == frame.extended
        }) {
            extent.max_len = extent.max_len.max(frame.data.len() as u16);
        } else {
            payloads.push(PayloadExtent {
                channel: frame.channel,
                frame_id: frame.id,
                extended: frame.extended,
                max_len: frame.data.len() as u16,
            });
        }
    }
    channels.sort_unstable();
    payloads.sort_by(|left, right| {
        left.channel
            .cmp(&right.channel)
            .then(left.frame_id.cmp(&right.frame_id))
            .then(left.extended.cmp(&right.extended))
    });
    Ok(CaptureFile {
        path: path.to_path_buf(),
        first,
        last,
        frames: frames.len() as u64,
        channels,
        max_payloads: payloads,
    })
}

pub fn inspect_file(path: &Path) -> Result<CaptureFile> {
    let frames = blf::read_frames(path)?;
    inspect_frames(path, &frames)
}

/// One imported file held for the analysis window.
#[derive(Clone, Debug)]
pub struct LoadedFile {
    pub path: PathBuf,
    pub signature: FileSignature,
    pub frames: Arc<Vec<RecordedFrame>>,
}

/// File signatures, replay plan, and frames from one sequential import.
#[derive(Clone, Debug)]
pub struct LoadedCapture {
    /// Same order as [`ReplayPlan::files`].
    pub files: Vec<LoadedFile>,
    pub plan: ReplayPlan,
}

impl LoadedCapture {
    /// True while every source file still matches the imported signature.
    pub fn still_current(&self) -> bool {
        self.files
            .iter()
            .all(|file| blf::signature_still_current(&file.path, file.signature))
    }

    /// Last `limit` frames across the imported files, then sorted by timestamp.
    ///
    /// Matches [`blf::read_frame_tail`] without opening the BLF again. Only the
    /// tail itself is cloned, so a large capture does not walk every frame.
    pub fn frame_tail(&self, limit: usize) -> Vec<RecordedFrame> {
        if limit == 0 {
            return Vec::new();
        }
        let mut remaining = limit;
        let mut slices = Vec::new();
        for file in self.files.iter().rev() {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(file.frames.len());
            if take == 0 {
                continue;
            }
            slices.push(&file.frames[file.frames.len() - take..]);
            remaining -= take;
        }
        slices.reverse();
        let mut frames: Vec<RecordedFrame> = slices.into_iter().flatten().cloned().collect();
        frames.sort_by(|left, right| left.timestamp.total_cmp(&right.timestamp));
        frames
    }

    pub fn frames_by_file(&self) -> Vec<Arc<Vec<RecordedFrame>>> {
        self.files
            .iter()
            .map(|file| Arc::clone(&file.frames))
            .collect()
    }
}

/// Bytes and file counts for one in-flight import.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportProgress {
    pub bytes_read: u64,
    pub bytes_total: u64,
    pub files_done: usize,
    pub files_total: usize,
    pub current: Option<PathBuf>,
    pub done: bool,
    pub cancelled: bool,
}

impl ImportProgress {
    /// Share of selected BLF bytes already read, 0–100.
    pub fn percent(&self) -> f32 {
        if self.bytes_total == 0 {
            if self.done && !self.cancelled {
                100.0
            } else {
                0.0
            }
        } else {
            ((self.bytes_read as f64 / self.bytes_total as f64) * 100.0).clamp(0.0, 100.0) as f32
        }
    }
}

/// Read each BLF once and build the replay plan from those frames.
pub fn load_sequence(paths: &[PathBuf]) -> Result<LoadedCapture> {
    load_sequence_with(paths, &ImportMeter::new())
}

/// Live counters shared by the import worker and the UI poll.
pub struct ImportMeter {
    stop: AtomicBool,
    completed_bytes: AtomicU64,
    file_bytes: AtomicU64,
    bytes_total: AtomicU64,
    files_done: AtomicUsize,
    files_total: AtomicUsize,
    current: Mutex<Option<PathBuf>>,
    done: AtomicBool,
    cancelled: AtomicBool,
}

impl ImportMeter {
    pub fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            completed_bytes: AtomicU64::new(0),
            file_bytes: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            files_total: AtomicUsize::new(0),
            current: Mutex::new(None),
            done: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> ImportProgress {
        let completed = self.completed_bytes.load(Ordering::Relaxed);
        let current_file = self.file_bytes.load(Ordering::Relaxed);
        ImportProgress {
            bytes_read: completed.saturating_add(current_file),
            bytes_total: self.bytes_total.load(Ordering::Relaxed),
            files_done: self.files_done.load(Ordering::Relaxed),
            files_total: self.files_total.load(Ordering::Relaxed),
            current: self.current.lock().ok().and_then(|slot| slot.clone()),
            done: self.done.load(Ordering::Relaxed),
            cancelled: self.cancelled.load(Ordering::Relaxed),
        }
    }
}

impl Default for ImportMeter {
    fn default() -> Self {
        Self::new()
    }
}

/// Same import as [`load_sequence`], publishing byte progress on `meter`.
///
/// Progress is the number of bytes pulled from the selected BLF files over the
/// sum of those file sizes. Duplicate paths are counted once. Setting the
/// meter stop flag cancels the read.
pub fn load_sequence_with(paths: &[PathBuf], meter: &ImportMeter) -> Result<LoadedCapture> {
    let identities = unique_identities(paths);
    let mut sizes = Vec::with_capacity(identities.len());
    let mut bytes_total = 0_u64;
    for path in &identities {
        if meter.stop.load(Ordering::Relaxed) {
            meter.cancelled.store(true, Ordering::Relaxed);
            return Err(blf::import_cancelled());
        }
        let len = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        bytes_total = bytes_total.saturating_add(len);
        sizes.push(len);
    }
    meter.bytes_total.store(bytes_total, Ordering::Relaxed);
    meter.files_total.store(identities.len(), Ordering::Relaxed);

    let mut files = Vec::new();
    let mut loaded = Vec::new();
    let mut silence = Vec::new();
    let mut completed_bytes = 0_u64;
    for (index, identity) in identities.iter().enumerate() {
        if meter.stop.load(Ordering::Relaxed) {
            meter.cancelled.store(true, Ordering::Relaxed);
            return Err(blf::import_cancelled());
        }
        if let Ok(mut slot) = meter.current.lock() {
            *slot = Some(identity.clone());
        }
        meter.files_done.store(index, Ordering::Relaxed);
        meter
            .completed_bytes
            .store(completed_bytes, Ordering::Relaxed);
        meter.file_bytes.store(0, Ordering::Relaxed);

        let signed =
            match blf::read_signed_frames_controlled(identity, &meter.stop, &meter.file_bytes) {
                Ok(signed) => signed,
                Err(err) => {
                    if blf::is_import_cancelled(&err) {
                        meter.cancelled.store(true, Ordering::Relaxed);
                    }
                    return Err(err);
                }
            };
        let counted = if sizes[index] == 0 {
            meter.file_bytes.load(Ordering::Relaxed)
        } else {
            sizes[index]
        };
        completed_bytes = completed_bytes.saturating_add(counted);
        meter
            .completed_bytes
            .store(completed_bytes, Ordering::Relaxed);
        meter.file_bytes.store(0, Ordering::Relaxed);
        meter.files_done.store(index + 1, Ordering::Relaxed);

        if meter.stop.load(Ordering::Relaxed) {
            meter.cancelled.store(true, Ordering::Relaxed);
            return Err(blf::import_cancelled());
        }
        silence.extend(gaps_in_frames(identity, &signed.frames));
        files.push(inspect_frames(identity, &signed.frames)?);
        loaded.push(LoadedFile {
            path: identity.clone(),
            signature: signed.signature,
            frames: Arc::new(signed.frames),
        });
    }
    if meter.stop.load(Ordering::Relaxed) {
        meter.cancelled.store(true, Ordering::Relaxed);
        return Err(blf::import_cancelled());
    }
    let mut plan = plan_replays(files)?;
    plan.gaps.extend(silence);
    plan.gaps
        .sort_by(|left, right| left.start.total_cmp(&right.start));
    let mut ordered = Vec::with_capacity(plan.files.len());
    for capture in &plan.files {
        let index = loaded
            .iter()
            .position(|file| file.path == capture.path)
            .ok_or_else(|| Error::message("回放计划与已读文件不一致"))?;
        ordered.push(loaded.remove(index));
    }
    meter
        .completed_bytes
        .store(bytes_total.max(completed_bytes), Ordering::Relaxed);
    meter.file_bytes.store(0, Ordering::Relaxed);
    meter.files_done.store(identities.len(), Ordering::Relaxed);
    if let Ok(mut slot) = meter.current.lock() {
        *slot = None;
    }
    meter.done.store(true, Ordering::Relaxed);
    Ok(LoadedCapture {
        files: ordered,
        plan,
    })
}

fn unique_identities(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    for path in paths {
        let identity = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if seen.iter().any(|have: &PathBuf| have == &identity) {
            continue;
        }
        seen.push(identity);
    }
    seen
}

/// Background import. Dropping the job asks it to stop without joining.
pub struct ImportJob {
    meter: Arc<ImportMeter>,
    result: Arc<Mutex<Option<Result<LoadedCapture>>>>,
    join: Option<JoinHandle<()>>,
}

impl ImportJob {
    pub fn spawn(paths: Vec<PathBuf>) -> Self {
        let meter = Arc::new(ImportMeter::new());
        let result = Arc::new(Mutex::new(None));
        let meter_flag = Arc::clone(&meter);
        let result_flag = Arc::clone(&result);
        let join = thread::spawn(move || {
            let outcome = load_sequence_with(&paths, &meter_flag);
            if outcome.is_err() {
                meter_flag.done.store(true, Ordering::Relaxed);
                if matches!(&outcome, Err(err) if blf::is_import_cancelled(err))
                    || meter_flag.stop.load(Ordering::Relaxed)
                {
                    meter_flag.cancelled.store(true, Ordering::Relaxed);
                }
            }
            if let Ok(mut slot) = result_flag.lock() {
                *slot = Some(outcome);
            }
        });
        Self {
            meter,
            result,
            join: Some(join),
        }
    }

    pub fn request_stop(&self) {
        self.meter.request_stop();
    }

    /// Stop the worker and join it off the caller thread.
    pub fn detach(mut self) {
        self.request_stop();
        if let Some(handle) = self.join.take() {
            thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }

    pub fn progress(&self) -> ImportProgress {
        self.meter.snapshot()
    }

    pub fn take_result(&self) -> Option<Result<LoadedCapture>> {
        self.result.lock().ok().and_then(|mut slot| slot.take())
    }
}

impl Drop for ImportJob {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.join.take() {
            thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }
}

pub fn prepare_sequence(paths: &[PathBuf]) -> Result<ReplayPlan> {
    Ok(load_sequence(paths)?.plan)
}

/// A capture is silent when consecutive frames jump farther than the bus cadence.
///
/// The previous sample still holds up to the gap. The gap itself stays empty so
/// a later step chart can break the line instead of drawing across the hole.
fn gaps_in_frames(path: &Path, frames: &[RecordedFrame]) -> Vec<ReplayGap> {
    let mut times: Vec<f64> = frames
        .iter()
        .map(|frame| frame.timestamp)
        .filter(|timestamp| timestamp.is_finite())
        .collect();
    times.sort_by(|left, right| left.total_cmp(right));
    times.dedup();
    if times.len() < 3 {
        return Vec::new();
    }
    let mut deltas: Vec<f64> = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|delta| *delta > 0.0)
        .collect();
    if deltas.is_empty() {
        return Vec::new();
    }
    deltas.sort_by(|left, right| left.total_cmp(right));
    let median = deltas[deltas.len() / 2];
    let threshold = (median * 10.0).max(1.0);
    let mut gaps = Vec::new();
    for pair in times.windows(2) {
        let delta = pair[1] - pair[0];
        if delta > threshold {
            let start = pair[0] + 1e-6;
            if pair[1] > start {
                gaps.push(ReplayGap {
                    start,
                    end: pair[1],
                    after: path.to_path_buf(),
                    before: path.to_path_buf(),
                });
            }
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::SignalKey;

    fn file(name: &str, first: f64, last: f64) -> CaptureFile {
        CaptureFile {
            path: PathBuf::from(name),
            first,
            last,
            frames: 1,
            channels: vec![0],
            max_payloads: Vec::new(),
        }
    }

    #[test]
    fn sorts_by_first_frame_keeps_gaps_and_rejects_overlap() {
        let plan = plan_replays(vec![file("b.blf", 10.0, 12.0), file("a.blf", 0.0, 4.0)]).unwrap();
        assert_eq!(
            plan.files
                .iter()
                .map(|item| item.path.as_os_str())
                .collect::<Vec<_>>(),
            ["a.blf", "b.blf"]
        );
        assert_eq!(plan.gaps.len(), 1);
        assert_eq!(plan.gaps[0].start, 4.0);
        assert_eq!(plan.gaps[0].end, 10.0);
        assert!(plan.gap_at(7.0).is_some());
        assert!(plan.gap_at(4.0).is_some());
        assert!(plan.gap_at(10.0).is_none());

        let touching = plan_replays(vec![file("a.blf", 0.0, 4.0), file("b.blf", 4.0, 5.0)]);
        assert!(touching.unwrap().gaps.is_empty());

        let overlap = plan_replays(vec![file("a.blf", 0.0, 4.0), file("b.blf", 3.9, 6.0)]);
        let message = overlap.unwrap_err().to_string();
        assert!(message.contains("时间重叠"), "{message}");
        assert!(message.contains("a.blf"), "{message}");
    }

    #[test]
    fn silence_inside_one_file_becomes_a_gap() {
        let path = PathBuf::from("capture.blf");
        let mut frames = Vec::new();
        for index in 0..12 {
            frames.push(RecordedFrame {
                timestamp: index as f64 * 0.1,
                channel: 0,
                id: 0x100,
                extended: false,
                fd: false,
                data: vec![0],
            });
        }
        frames.push(RecordedFrame {
            timestamp: 4.5,
            channel: 0,
            id: 0x100,
            extended: false,
            fd: false,
            data: vec![0],
        });
        let gaps = gaps_in_frames(&path, &frames);
        assert_eq!(gaps.len(), 1);
        assert!(gaps[0].start > 1.1 && gaps[0].start < 1.2);
        assert_eq!(gaps[0].end, 4.5);
    }

    #[test]
    fn transport_seek_pause_and_backfill() {
        let plan = plan_replays(vec![file("a.blf", 0.0, 10.0)]).unwrap();
        let mut playback = Playback::new(plan);
        playback.play();
        assert_eq!(playback.transport, Transport::Playing { at: 0.0 });
        playback.advance(3.0);
        playback.pause();
        assert_eq!(playback.transport, Transport::Paused { at: 3.0 });
        playback.seek(12.0);
        assert_eq!(playback.transport, Transport::Paused { at: 10.0 });
        playback.play();
        playback.advance(5.0);
        assert_eq!(playback.transport, Transport::Paused { at: 10.0 });
        let key = SignalKey {
            channel: 0,
            frame_id: 1,
            extended: false,
            name: "Speed".into(),
        };
        let again = key.clone();
        let first = playback.select_more(
            &[key],
            TimeRange {
                start: 1.0,
                end: 2.0,
            },
        );
        assert_eq!(first.signals.len(), 1);
        assert_eq!(first.prefer.start, 1.0);
        let second = playback.select_more(
            &[again],
            TimeRange {
                start: 0.0,
                end: 1.0,
            },
        );
        assert!(second.signals.is_empty());
        playback.stop();
        assert_eq!(playback.transport, Transport::Stopped);
    }

    #[test]
    fn load_sequence_orders_frames_with_the_plan() {
        let dir = std::env::temp_dir().join(format!("canflow-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let early = dir.join("early.blf");
        let late = dir.join("late.blf");
        let stamp = crate::timeutil::CivilTime {
            year: 2026,
            month: 11,
            day: 9,
            hour: 0,
            minute: 0,
            second: 0,
            millis: 0,
        };
        crate::blf::write_log_file(
            &early,
            stamp,
            &[crate::blf::FrameDraft {
                offset_ns: 0,
                channel: 0,
                id: 1,
                extended: false,
                fd: false,
                remote: false,
                data: vec![1],
            }],
            false,
            None,
        )
        .unwrap();
        crate::blf::write_log_file(
            &late,
            stamp,
            &[crate::blf::FrameDraft {
                offset_ns: 10_000_000_000,
                channel: 0,
                id: 2,
                extended: false,
                fd: false,
                remote: false,
                data: vec![2],
            }],
            false,
            None,
        )
        .unwrap();
        let loaded = load_sequence(&[late.clone(), early.clone()]).unwrap();
        assert_eq!(
            loaded.plan.files[0].path,
            std::fs::canonicalize(&early).unwrap()
        );
        assert_eq!(loaded.files[0].path, loaded.plan.files[0].path);
        assert_eq!(loaded.files[1].frames[0].id, 2);
        assert!(loaded.still_current());
        let tail = loaded.frame_tail(1);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].id, 2);
        std::thread::sleep(std::time::Duration::from_millis(20));
        crate::blf::write_log_file(
            &early,
            stamp,
            &[crate::blf::FrameDraft {
                offset_ns: 0,
                channel: 0,
                id: 1,
                extended: false,
                fd: false,
                remote: false,
                data: vec![9, 9],
            }],
            false,
            None,
        )
        .unwrap();
        assert!(!loaded.still_current());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_progress_counts_file_bytes_and_cancel_stops_the_read() {
        let dir = std::env::temp_dir().join(format!("canflow-import-meter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meter.blf");
        crate::blf::write_log_file(
            &path,
            crate::timeutil::CivilTime {
                year: 2026,
                month: 11,
                day: 9,
                hour: 0,
                minute: 0,
                second: 0,
                millis: 0,
            },
            &[crate::blf::FrameDraft {
                offset_ns: 0,
                channel: 0,
                id: 1,
                extended: false,
                fd: false,
                remote: false,
                data: vec![1, 2, 3, 4],
            }],
            false,
            None,
        )
        .unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        let meter = ImportMeter::new();
        let loaded = load_sequence_with(&[path.clone()], &meter).unwrap();
        assert_eq!(loaded.files.len(), 1);
        let progress = meter.snapshot();
        assert!(progress.done);
        assert!(!progress.cancelled);
        assert_eq!(progress.bytes_total, size);
        assert_eq!(progress.bytes_read, size);
        assert!((progress.percent() - 100.0).abs() < f32::EPSILON);

        let cancelled = ImportMeter::new();
        cancelled.request_stop();
        let err = load_sequence_with(&[path], &cancelled).unwrap_err();
        assert!(crate::blf::is_import_cancelled(&err), "{err}");
        assert!(cancelled.snapshot().cancelled);

        let job = ImportJob::spawn(vec![dir.join("missing.blf")]);
        for _ in 0..200 {
            if job.progress().done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let missing = job.take_result().expect("job finished");
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
