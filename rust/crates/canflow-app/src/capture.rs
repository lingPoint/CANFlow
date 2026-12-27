//! One analysis session: BLF sequence, DBC mapping, sample store, and decode job.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

use canflow_core::blf::RecordedFrame;
use canflow_core::dbc::{message_match_label, saved_fingerprint_accepts, DatabaseSet};
use canflow_core::decode::{DecodeJob, DecodeRequest};
use canflow_core::project::{
    self, dbc_reference_for, resolve_dbc, DbcReference, ProjectDocument, SignalGroup,
    SignalReference,
};
use canflow_core::replay::{ImportJob, ImportProgress, LoadedCapture, ReplayPlan};
use canflow_core::signal::SignalKey;
use canflow_core::store::{PlotPoint, SampleStore};
use canflow_core::waveform::{Gap, Sample, TimeRange};

static STORE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct Band {
    pub t0: f64,
    pub t1: f64,
    pub low: f64,
    pub high: f64,
}

#[derive(Clone, Debug)]
pub struct SeriesSlice {
    pub key: SignalKey,
    pub unit: String,
    pub samples: Vec<Sample>,
    pub bands: Vec<Band>,
}

#[derive(Clone, Debug)]
pub struct ChannelRow {
    pub channel: u16,
    pub in_blf: bool,
    pub dbc_label: String,
    pub dbc_tip: String,
    pub match_text: String,
}

pub struct CaptureSession {
    pub blf: Vec<PathBuf>,
    pub dbc_files: BTreeMap<u16, PathBuf>,
    pub databases: Option<DatabaseSet>,
    pub signal_refs: Vec<SignalReference>,
    pub available: Vec<SignalKey>,
    pub project_path: Option<PathBuf>,
    project: ProjectDocument,
    pub plan: Option<ReplayPlan>,
    /// Signatures, plan, and frames from the last successful import.
    loaded: Option<LoadedCapture>,
    store_path: PathBuf,
    reader: Option<SampleStore>,
    job: Option<DecodeJob>,
    import_job: Option<ImportJob>,
    pub note: String,
    cached_view: Option<TimeRange>,
    cached_samples: u64,
    pub series: Vec<SeriesSlice>,
    pub overview: Vec<Sample>,
}

impl CaptureSession {
    pub fn new() -> Self {
        let seq = STORE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let store_path =
            std::env::temp_dir().join(format!("canflow-m2-{}-{seq}.sqlite", std::process::id()));
        Self {
            blf: Vec::new(),
            dbc_files: BTreeMap::new(),
            databases: None,
            signal_refs: Vec::new(),
            available: Vec::new(),
            project_path: None,
            project: ProjectDocument::empty(),
            plan: None,
            loaded: None,
            store_path,
            reader: None,
            job: None,
            import_job: None,
            note: String::new(),
            cached_view: None,
            cached_samples: u64::MAX,
            series: Vec::new(),
            overview: Vec::new(),
        }
    }

    pub fn has_blf(&self) -> bool {
        !self.blf.is_empty()
    }

    /// Imported files are still selected, but the in-memory frames were dropped.
    pub fn needs_reimport(&self) -> bool {
        self.has_blf() && self.loaded.is_none()
    }

    pub fn active_keys(&self) -> Vec<SignalKey> {
        let Some(databases) = &self.databases else {
            return Vec::new();
        };
        self.signal_refs
            .iter()
            .filter(|reference| {
                matches!(
                    databases.classify(&reference.key, reference.fingerprint.as_deref()),
                    canflow_core::dbc::SignalStatus::Resolved { .. }
                )
            })
            .map(|reference| reference.key.clone())
            .collect()
    }

    pub fn gaps(&self) -> Vec<Gap> {
        self.plan
            .as_ref()
            .map(|plan| {
                plan.gaps
                    .iter()
                    .map(|gap| Gap {
                        start: gap.start,
                        end: gap.end,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn domain(&self) -> Option<TimeRange> {
        self.plan.as_ref().and_then(|plan| plan.domain())
    }

    /// Synchronous import used by tests. The window uses [`Self::begin_blf_import`].
    #[cfg(test)]
    pub fn set_blf(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        if paths.is_empty() {
            return Err("请选择至少一个 BLF 文件".into());
        }
        self.cancel_import();
        let loaded = canflow_core::replay::load_sequence(&paths).map_err(|err| err.to_string())?;
        self.attach_loaded(loaded);
        Ok(())
    }

    /// Start reading BLF files on a background thread. The previous capture stays
    /// until this import succeeds.
    pub fn begin_blf_import(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        if paths.is_empty() {
            return Err("请选择至少一个 BLF 文件".into());
        }
        self.cancel_import();
        self.import_job = Some(ImportJob::spawn(paths));
        self.note = "正在导入 BLF".into();
        Ok(())
    }

    pub fn importing(&self) -> bool {
        self.import_job.is_some()
    }

    pub fn import_progress(&self) -> Option<ImportProgress> {
        self.import_job.as_ref().map(ImportJob::progress)
    }

    pub fn cancel_import(&mut self) {
        if let Some(job) = self.import_job.take() {
            job.detach();
        }
    }

    /// Poll the import thread and attach frames when the worker finishes.
    pub fn poll_import(&mut self) -> ImportEvent {
        let Some(job) = self.import_job.as_ref() else {
            return ImportEvent::Idle;
        };
        let progress = job.progress();
        if !progress.done {
            self.note = import_note(&progress);
            return ImportEvent::Running;
        }
        let Some(result) = job.take_result() else {
            return ImportEvent::Running;
        };
        self.import_job = None;
        match result {
            Ok(loaded) => {
                self.attach_loaded(loaded);
                ImportEvent::Loaded
            }
            Err(err) if canflow_core::blf::is_import_cancelled(&err) => {
                self.note = "导入已取消".into();
                ImportEvent::Cancelled
            }
            Err(err) => {
                self.note = err.to_string();
                ImportEvent::Failed(err.to_string())
            }
        }
    }

    fn attach_loaded(&mut self, loaded: LoadedCapture) {
        if let Some(job) = self.job.take() {
            job.detach();
        }
        self.blf = loaded
            .plan
            .files
            .iter()
            .map(|file| file.path.clone())
            .collect();
        self.plan = Some(loaded.plan.clone());
        self.loaded = Some(loaded);
        self.note = format!("已载入 {} 个 BLF", self.blf.len());
        self.restart_decode();
    }

    /// Frames for the raw-message panel, taken from the window cache.
    pub fn recent_frames(&mut self, limit: usize) -> Vec<RecordedFrame> {
        if self.drop_stale_cache() {
            return Vec::new();
        }
        self.loaded
            .as_ref()
            .map(|loaded| loaded.frame_tail(limit))
            .unwrap_or_default()
    }

    pub fn set_dbc(&mut self, channel: u16, path: &Path) -> Result<(), String> {
        self.assign_dbc(channel, path, true)
    }

    /// Dialog assignment does not invent a selection. The signal list does that.
    pub fn assign_dbc(
        &mut self,
        channel: u16,
        path: &Path,
        select_if_empty: bool,
    ) -> Result<(), String> {
        let previous = self.dbc_files.insert(channel, path.to_path_buf());
        if let Err(error) = self.reload_databases() {
            match previous {
                Some(path) => {
                    self.dbc_files.insert(channel, path);
                }
                None => {
                    self.dbc_files.remove(&channel);
                }
            }
            let _ = self.reload_databases();
            return Err(error);
        }
        if select_if_empty && self.active_keys().is_empty() {
            self.select_first(3);
        }
        self.note = format!("通道 {channel} 已配置 DBC");
        self.restart_decode();
        Ok(())
    }

    pub fn remove_channel(&mut self, channel: u16) {
        self.dbc_files.remove(&channel);
        self.project.mappings.retain(|item| item.channel != channel);
        self.signal_refs.retain(|item| item.key.channel != channel);
        if let Err(error) = self.reload_databases() {
            self.note = error;
        } else {
            self.note = format!("已删除通道 {channel} 的映射");
        }
        self.restart_decode();
    }

    pub fn set_signal_checked(&mut self, key: &SignalKey, checked: bool) {
        let present = self.signal_refs.iter().any(|item| &item.key == key);
        if checked == present {
            return;
        }
        if checked {
            let fingerprint = self
                .databases
                .as_ref()
                .and_then(|databases| databases.fingerprint(key));
            self.signal_refs
                .push(SignalReference::new(key.clone(), fingerprint));
            self.note = format!("已选择 {}", key.name);
        } else {
            self.signal_refs.retain(|item| &item.key != key);
            self.note = format!("已取消 {}", key.name);
        }
        self.cached_view = None;
        self.restart_decode();
    }

    pub fn channel_rows(&self, extra: &BTreeSet<u16>) -> Vec<ChannelRow> {
        let mut recorded = BTreeSet::new();
        let mut observed: BTreeMap<u16, BTreeSet<(u32, bool)>> = BTreeMap::new();
        if let Some(plan) = &self.plan {
            for file in &plan.files {
                recorded.extend(file.channels.iter().copied());
                for item in &file.max_payloads {
                    recorded.insert(item.channel);
                    observed
                        .entry(item.channel)
                        .or_default()
                        .insert((item.frame_id, item.extended));
                }
            }
        }
        let mut channels: BTreeSet<u16> = recorded.clone();
        channels.extend(self.dbc_files.keys().copied());
        channels.extend(self.project.mappings.iter().map(|item| item.channel));
        channels.extend(extra.iter().copied());
        channels
            .into_iter()
            .map(|channel| {
                self.channel_row(channel, recorded.contains(&channel), observed.get(&channel))
            })
            .collect()
    }

    pub fn apply_group(&mut self, group: &SignalGroup, append: bool) -> String {
        let Some(databases) = self.databases.clone() else {
            return "请先配置 DBC".into();
        };
        let available: BTreeSet<_> = self.available.iter().cloned().collect();
        let mut matched = Vec::new();
        let mut missing = 0usize;
        let mut conflicts = 0usize;
        for reference in &group.signals {
            if !available.contains(&reference.key) {
                missing += 1;
                continue;
            }
            let Some(current) = databases.fingerprint(&reference.key) else {
                conflicts += 1;
                continue;
            };
            if !saved_fingerprint_accepts(reference.fingerprint.as_deref(), &current) {
                conflicts += 1;
                continue;
            }
            matched.push(SignalReference::new(reference.key.clone(), Some(current)));
        }
        let matched_count = matched.len();
        if append {
            for reference in matched {
                if self
                    .signal_refs
                    .iter()
                    .any(|have| have.key == reference.key)
                {
                    continue;
                }
                self.signal_refs.push(reference);
            }
        } else {
            self.signal_refs = matched;
        }
        self.cached_view = None;
        self.restart_decode();
        let mut detail = format!("已应用 {matched_count} 个信号");
        if missing > 0 || conflicts > 0 {
            detail.push_str(&format!("；缺失 {missing}，定义冲突 {conflicts}"));
        }
        self.note = detail.clone();
        detail
    }

    fn channel_row(
        &self,
        channel: u16,
        in_blf: bool,
        observed: Option<&BTreeSet<(u32, bool)>>,
    ) -> ChannelRow {
        if let Some(path) = self.dbc_files.get(&channel) {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let match_text = match observed {
                Some(ids) if !ids.is_empty() => {
                    let defined = self
                        .databases
                        .as_ref()
                        .map(|databases| databases.defined_frames(channel))
                        .unwrap_or_default();
                    let defined: BTreeSet<_> = defined.into_iter().collect();
                    let matched = ids.iter().filter(|id| defined.contains(id)).count();
                    if self.databases.is_none() {
                        "DBC 无法读取".into()
                    } else {
                        message_match_label(matched, ids.len())
                    }
                }
                _ => "无 BLF 报文".into(),
            };
            return ChannelRow {
                channel,
                in_blf,
                dbc_label: name,
                dbc_tip: path.display().to_string(),
                match_text,
            };
        }
        if let Some(saved) = self
            .project
            .mappings
            .iter()
            .find(|item| item.channel == channel)
        {
            let missing = saved
                .absolute_path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(saved.absolute_path.as_str());
            return ChannelRow {
                channel,
                in_blf,
                dbc_label: format!("缺失：{missing}"),
                dbc_tip: saved.absolute_path.clone(),
                match_text: "DBC 缺失".into(),
            };
        }
        ChannelRow {
            channel,
            in_blf,
            dbc_label: "未指定".into(),
            dbc_tip: String::new(),
            match_text: "未配置 DBC".into(),
        }
    }

    pub fn open_project(&mut self, path: &Path) -> Result<(), String> {
        let document = project::load_project(path).map_err(|err| err.to_string())?;
        self.project_path = Some(path.to_path_buf());
        self.project = document.clone();
        self.dbc_files.clear();
        let mut missing = Vec::new();
        let mut changed = Vec::new();
        for reference in &document.mappings {
            match resolve_dbc(reference, path).map_err(|err| err.to_string())? {
                resolved if resolved.path.is_some() => {
                    let dbc = resolved.path.unwrap();
                    if resolved.sha256_differs {
                        changed.push(reference.channel);
                    }
                    self.dbc_files.insert(reference.channel, dbc);
                }
                _ => missing.push(reference.channel),
            }
        }
        self.signal_refs = document.selected.clone();
        self.reload_databases()?;
        self.note = if missing.is_empty() && changed.is_empty() {
            format!("已打开项目 {}", path.display())
        } else {
            format!(
                "已打开项目。缺失通道 {:?}，内容变化通道 {:?}",
                missing, changed
            )
        };
        self.restart_decode();
        Ok(())
    }

    pub fn save_project(&mut self, path: &Path) -> Result<(), String> {
        let mappings = self.mapping_refs(path)?;
        let selected = self.selection_refs();
        self.project.set_mappings(mappings);
        self.project.set_selected(selected);
        project::save_project(path, &self.project).map_err(|err| err.to_string())?;
        self.project_path = Some(path.to_path_buf());
        self.note = format!("已保存 {}", path.display());
        Ok(())
    }

    pub fn import_group(&mut self, path: &Path) -> Result<(), String> {
        let group = project::load_signal_group(path).map_err(|err| err.to_string())?;
        let mut added = 0;
        for reference in group.signals {
            if self
                .signal_refs
                .iter()
                .any(|have| have.key == reference.key)
            {
                continue;
            }
            self.signal_refs.push(reference);
            added += 1;
        }
        self.note = format!("已追加信号组，新增 {added} 个");
        self.cached_view = None;
        self.restart_decode();
        Ok(())
    }

    /// Poll the decode thread. Returns true when the chart cache should refresh.
    pub fn poll(&mut self) -> bool {
        if self.drop_stale_cache() {
            return true;
        }
        let Some(job) = &self.job else {
            return false;
        };
        let progress = job.progress();
        if let Some(plan) = progress.plan.clone() {
            if self.plan.as_ref().map(|have| have.files.len()) != Some(plan.files.len())
                || self.plan.is_none()
            {
                self.plan = Some(plan);
            }
        }
        if let Some(error) = progress.error.clone() {
            self.note = error;
        } else if !progress.done {
            self.note = format!("解码中 · {} 个样本", progress.samples);
        } else if progress.cancelled {
            self.note = format!("解码已停止 · {} 个样本", progress.samples);
        } else if progress.samples > 0 {
            self.note = format!("解码完成 · {} 个样本", progress.samples);
        }
        let changed = progress.samples != self.cached_samples || progress.done;
        if progress.done {
            self.job = None;
        }
        if progress.samples > 0 {
            self.ensure_reader();
        }
        changed
    }

    pub fn is_running(&self) -> bool {
        self.job.is_some()
    }

    pub fn stop_decode(&mut self) {
        if let Some(job) = self.job.take() {
            job.detach();
            self.note = "已请求停止解码".into();
        }
    }

    pub fn invalidate(&mut self) {
        self.cached_view = None;
    }

    pub fn refresh(&mut self, view: TimeRange) {
        let generation = self
            .job
            .as_ref()
            .map(|job| job.progress().samples)
            .unwrap_or(self.cached_samples);
        if self.cached_view == Some(view)
            && generation == self.cached_samples
            && !self.series.is_empty()
        {
            return;
        }
        if self.needs_reimport() {
            self.series.clear();
            self.overview.clear();
            return;
        }
        self.ensure_reader();
        let Some(reader) = &self.reader else {
            self.series.clear();
            return;
        };
        let keys = self.active_keys();
        let mut series = Vec::new();
        for key in keys {
            let points = reader
                .plot_points(&key.storage_key(), view.start, view.end, 900)
                .unwrap_or_default();
            series.push(SeriesSlice {
                unit: self
                    .databases
                    .as_ref()
                    .map(|databases| databases.unit(&key))
                    .unwrap_or_default(),
                samples: points
                    .iter()
                    .map(|point| Sample {
                        t: point.timestamp,
                        value: point.sample,
                    })
                    .collect(),
                bands: bands_from(&points, view.end),
                key,
            });
        }
        self.series = series;
        if let Some(domain) = self.domain() {
            if let Some(key) = self.series.first().map(|series| series.key.clone()) {
                let overview = reader
                    .plot_points(&key.storage_key(), domain.start, domain.end, 160)
                    .unwrap_or_default();
                self.overview = overview
                    .into_iter()
                    .map(|point| Sample {
                        t: point.timestamp,
                        value: point.sample,
                    })
                    .collect();
            }
        }
        self.cached_view = Some(view);
        self.cached_samples = generation;
    }

    fn select_first(&mut self, count: usize) {
        let Some(databases) = &self.databases else {
            return;
        };
        for key in self.available.iter().take(count) {
            let fingerprint = databases.fingerprint(key);
            self.signal_refs
                .push(SignalReference::new(key.clone(), fingerprint));
        }
    }

    fn reload_databases(&mut self) -> Result<(), String> {
        if self.dbc_files.is_empty() {
            self.databases = None;
            self.available.clear();
            return Ok(());
        }
        let mapping: Vec<(u16, &Path)> = self
            .dbc_files
            .iter()
            .map(|(channel, path)| (*channel, path.as_path()))
            .collect();
        let databases = DatabaseSet::load(&mapping).map_err(|err| err.to_string())?;
        self.available = databases.available();
        self.databases = Some(databases);
        Ok(())
    }

    fn restart_decode(&mut self) {
        if let Some(job) = self.job.take() {
            job.detach();
        }
        self.cached_view = None;
        self.reader = None;
        self.remove_store_files();
        if self.drop_stale_cache() {
            return;
        }
        let Some(databases) = self.databases.clone() else {
            return;
        };
        let signals = self.active_keys();
        if self.blf.is_empty() || signals.is_empty() {
            return;
        }
        let Some(loaded) = self.loaded.as_ref() else {
            self.note = "请重新导入 BLF".into();
            return;
        };
        self.job = Some(DecodeJob::spawn(DecodeRequest {
            blf: self.blf.clone(),
            databases,
            signals,
            store_path: self.store_path.clone(),
            plan: loaded.plan.clone(),
            frames: loaded.frames_by_file(),
        }));
        self.cached_samples = 0;
    }

    /// Drop cached frames when the imported file signature no longer matches.
    fn drop_stale_cache(&mut self) -> bool {
        let Some(loaded) = self.loaded.as_ref() else {
            return false;
        };
        if loaded.still_current() {
            return false;
        }
        if let Some(job) = self.job.take() {
            job.detach();
        }
        self.loaded = None;
        self.reader = None;
        self.series.clear();
        self.overview.clear();
        self.cached_view = None;
        self.cached_samples = u64::MAX;
        self.remove_store_files();
        self.note = "BLF 已变化，请重新导入".into();
        true
    }

    fn remove_store_files(&self) {
        let _ = std::fs::remove_file(&self.store_path);
        let _ = std::fs::remove_file(sidecar(&self.store_path, "-wal"));
        let _ = std::fs::remove_file(sidecar(&self.store_path, "-shm"));
    }

    fn ensure_reader(&mut self) {
        if self.needs_reimport() || self.reader.is_some() || !self.store_path.is_file() {
            return;
        }
        self.reader = SampleStore::open(&self.store_path).ok();
    }

    fn mapping_refs(&self, project_path: &Path) -> Result<Vec<DbcReference>, String> {
        let mut mappings = Vec::new();
        for (channel, path) in &self.dbc_files {
            mappings.push(
                dbc_reference_for(*channel, path, project_path).map_err(|err| err.to_string())?,
            );
        }
        for old in &self.project.mappings {
            if !self.dbc_files.contains_key(&old.channel) {
                mappings.push(old.clone());
            }
        }
        mappings.sort_by_key(|item| item.channel);
        Ok(mappings)
    }

    pub(crate) fn selection_refs(&self) -> Vec<SignalReference> {
        self.signal_refs
            .iter()
            .map(|reference| {
                let current = self
                    .databases
                    .as_ref()
                    .and_then(|databases| databases.fingerprint(&reference.key));
                match current {
                    Some(fingerprint)
                        if saved_fingerprint_accepts(
                            reference.fingerprint.as_deref(),
                            &fingerprint,
                        ) =>
                    {
                        reference.clone().with_fingerprint(Some(fingerprint))
                    }
                    _ => reference.clone(),
                }
            })
            .collect()
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.cancel_import();
        self.job.take();
        self.reader.take();
        self.loaded.take();
        self.remove_store_files();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportEvent {
    Idle,
    Running,
    Loaded,
    Failed(String),
    Cancelled,
}

fn import_note(progress: &ImportProgress) -> String {
    let name = progress
        .current
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "BLF".into());
    if progress.bytes_total == 0 {
        format!(
            "正在导入 {name} · {}/{}",
            progress
                .files_done
                .saturating_add(1)
                .min(progress.files_total.max(1)),
            progress.files_total.max(1)
        )
    } else {
        let current_index = if progress.current.is_some() {
            progress
                .files_done
                .saturating_add(1)
                .min(progress.files_total.max(1))
        } else {
            progress.files_done.min(progress.files_total.max(1))
        };
        format!(
            "正在导入 {name} · {:.0}% · {current_index}/{}",
            progress.percent(),
            progress.files_total.max(1)
        )
    }
}

fn bands_from(points: &[PlotPoint], end: f64) -> Vec<Band> {
    let mut bands = Vec::new();
    for (index, point) in points.iter().enumerate() {
        if point.high > point.low {
            let t1 = points
                .get(index + 1)
                .map(|next| next.timestamp)
                .unwrap_or(end);
            bands.push(Band {
                t0: point.timestamp,
                t1,
                low: point.low,
                high: point.high,
            });
        }
    }
    bands
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use canflow_core::blf::{write_log_file, FrameDraft};
    use canflow_core::timeutil::CivilTime;

    fn stamp() -> CivilTime {
        CivilTime {
            year: 2026,
            month: 11,
            day: 9,
            hour: 0,
            minute: 0,
            second: 0,
            millis: 0,
        }
    }

    fn write_one(path: &Path, id: u32, data: Vec<u8>) {
        write_log_file(
            path,
            stamp(),
            &[FrameDraft {
                offset_ns: 1_000_000_000,
                channel: 0,
                id,
                extended: false,
                fd: false,
                remote: false,
                data,
            }],
            false,
            None,
        )
        .unwrap();
    }

    #[test]
    fn import_keeps_frames_and_drops_them_when_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("canflow-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one.blf");
        write_one(&path, 0x10, vec![1, 2, 3, 4]);

        let mut session = CaptureSession::new();
        session.set_blf(vec![path.clone()]).unwrap();
        assert!(!session.needs_reimport());
        assert_eq!(session.recent_frames(10).len(), 1);
        assert_eq!(session.recent_frames(10)[0].id, 0x10);

        let replacement = dir.join("two.blf");
        write_one(&replacement, 0x20, vec![9]);
        session.set_blf(vec![replacement.clone()]).unwrap();
        assert_eq!(session.recent_frames(10)[0].id, 0x20);

        std::thread::sleep(std::time::Duration::from_millis(20));
        write_one(&replacement, 0x20, vec![8, 8]);
        assert!(session.recent_frames(10).is_empty());
        assert!(session.needs_reimport());
        assert!(session.note.contains("重新导入"));

        drop(session);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn wait_for_import(session: &mut CaptureSession) -> ImportEvent {
        for _ in 0..400 {
            match session.poll_import() {
                ImportEvent::Running | ImportEvent::Idle if session.importing() => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                event => return event,
            }
        }
        panic!("import did not finish");
    }

    #[test]
    fn background_import_attaches_frames_and_a_second_import_cancels_the_first() {
        let dir = std::env::temp_dir().join(format!("canflow-bg-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.blf");
        let second = dir.join("second.blf");
        write_one(&first, 0x11, vec![1]);
        write_one(&second, 0x22, vec![2]);

        let mut session = CaptureSession::new();
        session.begin_blf_import(vec![first.clone()]).unwrap();
        assert!(session.importing());
        assert_eq!(wait_for_import(&mut session), ImportEvent::Loaded);
        assert_eq!(session.recent_frames(10)[0].id, 0x11);

        session.begin_blf_import(vec![second.clone()]).unwrap();
        session.begin_blf_import(vec![first.clone()]).unwrap();
        assert_eq!(wait_for_import(&mut session), ImportEvent::Loaded);
        assert_eq!(session.recent_frames(10)[0].id, 0x11);

        let bulky = dir.join("bulky.blf");
        let drafts: Vec<_> = (0..8_000)
            .map(|index| FrameDraft {
                offset_ns: (index + 1) * 1_000_000,
                channel: 0,
                id: 0x33,
                extended: false,
                fd: false,
                remote: false,
                data: vec![3; 8],
            })
            .collect();
        write_log_file(&bulky, stamp(), &drafts, false, Some(80)).unwrap();
        session.begin_blf_import(vec![bulky]).unwrap();
        session.cancel_import();
        assert!(!session.importing());
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(session.recent_frames(10)[0].id, 0x11);

        drop(session);
        let _ = std::fs::remove_dir_all(dir);
    }
}
