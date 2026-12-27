//! Decode selected signals from imported frames into the sample store.
//!
//! [`decode_capture`] is the synchronous body. [`DecodeJob`] runs it on a
//! background thread and can be stopped between files and sample batches.
//! After import the caller supplies the replay plan and frames; decode does
//! not open the BLF again.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::blf::RecordedFrame;
use crate::dbc::DatabaseSet;
use crate::error::{Error, Result};
use crate::replay::ReplayPlan;
use crate::signal::SignalKey;
use crate::store::SampleStore;

#[derive(Clone, Debug)]
pub struct DecodeRequest {
    pub blf: Vec<PathBuf>,
    pub databases: DatabaseSet,
    pub signals: Vec<SignalKey>,
    pub store_path: PathBuf,
    /// Replay plan from the import that produced [`Self::frames`].
    pub plan: ReplayPlan,
    /// Frames in [`ReplayPlan::files`] order. One `Arc` per file.
    pub frames: Vec<Arc<Vec<RecordedFrame>>>,
}

#[derive(Clone, Debug)]
pub struct DecodeReport {
    pub plan: ReplayPlan,
    pub samples: u64,
    pub cancelled: bool,
}

#[derive(Clone, Debug)]
pub struct DecodeProgress {
    pub samples: u64,
    pub done: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub plan: Option<ReplayPlan>,
}

/// Run the decode on the current thread. `stop` is polled between files and batches.
pub fn decode_capture(request: &DecodeRequest, stop: &AtomicBool) -> Result<DecodeReport> {
    let plan = request.plan.clone();
    if request.frames.len() != plan.files.len() {
        return Err(Error::message("解码帧与回放计划不一致"));
    }
    if request.signals.is_empty() {
        return Ok(DecodeReport {
            plan,
            samples: 0,
            cancelled: false,
        });
    }
    let mut store = SampleStore::open(&request.store_path)?;
    let mut written = 0_u64;
    for frames in &request.frames {
        if stop.load(Ordering::Relaxed) {
            return Ok(DecodeReport {
                plan,
                samples: written,
                cancelled: true,
            });
        }
        written += decode_file(
            frames,
            &request.databases,
            &request.signals,
            &mut store,
            stop,
        )?;
        if stop.load(Ordering::Relaxed) {
            return Ok(DecodeReport {
                plan,
                samples: written,
                cancelled: true,
            });
        }
    }
    if let (Some(start), Some(end)) = (plan.start(), plan.end()) {
        store.configure_overview(start, end)?;
    }
    Ok(DecodeReport {
        plan,
        samples: written,
        cancelled: false,
    })
}

fn decode_file(
    frames: &[RecordedFrame],
    databases: &DatabaseSet,
    signals: &[SignalKey],
    store: &mut SampleStore,
    stop: &AtomicBool,
) -> Result<u64> {
    let mut written = 0_u64;
    let mut batch = Vec::new();
    for frame in frames {
        if stop.load(Ordering::Relaxed) {
            if !batch.is_empty() {
                store.write_samples(&batch)?;
                written += batch.len() as u64;
            }
            return Ok(written);
        }
        if batch.len() >= 4_000 {
            store.write_samples(&batch)?;
            written += batch.len() as u64;
            batch.clear();
        }
        for (key, value) in databases.decode(frame, signals) {
            batch.push((key.storage_key(), frame.timestamp, value));
        }
    }
    if !batch.is_empty() {
        store.write_samples(&batch)?;
        written += batch.len() as u64;
    }
    Ok(written)
}

/// Background decode. Dropping the job asks it to stop and joins the thread.
pub struct DecodeJob {
    stop: Arc<AtomicBool>,
    samples: Arc<AtomicU64>,
    done: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    plan: Arc<Mutex<Option<ReplayPlan>>>,
    join: Option<JoinHandle<()>>,
}

impl DecodeJob {
    pub fn spawn(request: DecodeRequest) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let plan = Arc::new(Mutex::new(None));
        let stop_flag = Arc::clone(&stop);
        let samples_flag = Arc::clone(&samples);
        let done_flag = Arc::clone(&done);
        let cancelled_flag = Arc::clone(&cancelled);
        let error_flag = Arc::clone(&error);
        let plan_flag = Arc::clone(&plan);
        let join = thread::spawn(move || {
            let outcome = decode_capture(&request, &stop_flag);
            match outcome {
                Ok(report) => {
                    samples_flag.store(report.samples, Ordering::Relaxed);
                    if let Ok(mut slot) = plan_flag.lock() {
                        *slot = Some(report.plan);
                    }
                    cancelled_flag.store(report.cancelled, Ordering::Relaxed);
                }
                Err(err) => {
                    if let Ok(mut slot) = error_flag.lock() {
                        *slot = Some(err.to_string());
                    }
                }
            }
            done_flag.store(true, Ordering::Relaxed);
        });
        Self {
            stop,
            samples,
            done,
            cancelled,
            error,
            plan,
            join: Some(join),
        }
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Detach a stop request so the caller does not wait on the UI thread.
    pub fn detach(mut self) {
        self.request_stop();
        if let Some(handle) = self.join.take() {
            thread::spawn(move || {
                let _ = handle.join();
            });
        }
    }

    pub fn progress(&self) -> DecodeProgress {
        DecodeProgress {
            samples: self.samples.load(Ordering::Relaxed),
            done: self.done.load(Ordering::Relaxed),
            cancelled: self.cancelled.load(Ordering::Relaxed),
            error: self.error.lock().ok().and_then(|slot| slot.clone()),
            plan: self.plan.lock().ok().and_then(|slot| slot.clone()),
        }
    }
}

impl Drop for DecodeJob {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blf::{write_log_file, FrameDraft};
    use crate::signal::SignalKey;
    use crate::store::SampleStore;
    use crate::timeutil::CivilTime;
    use std::sync::atomic::AtomicBool;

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

    #[test]
    fn decode_writes_physical_samples_and_stop_is_safe() {
        let dir = std::env::temp_dir().join(format!("canflow-decode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let blf = dir.join("engine.blf");
        let dbc_path = dir.join("engine.dbc");
        std::fs::write(
            &dbc_path,
            r#"
BO_ 256 Engine: 8 ECU
 SG_ EngineSpeed : 0|16@1+ (0.125,0) [0|8031.875] "rpm" Vector__XXX
"#,
        )
        .unwrap();
        write_log_file(
            &blf,
            stamp(),
            &[
                FrameDraft {
                    offset_ns: 0,
                    channel: 0,
                    id: 256,
                    extended: false,
                    fd: false,
                    remote: false,
                    data: vec![0x40, 0x1F, 0, 0, 0, 0, 0, 0],
                },
                FrameDraft {
                    offset_ns: 2_000_000_000,
                    channel: 0,
                    id: 256,
                    extended: false,
                    fd: false,
                    remote: false,
                    data: vec![0x80, 0x3E, 0, 0, 0, 0, 0, 0],
                },
            ],
            true,
            None,
        )
        .unwrap();
        let databases = DatabaseSet::load(&[(0, dbc_path.as_path())]).unwrap();
        let key = SignalKey {
            channel: 0,
            frame_id: 256,
            extended: false,
            name: "EngineSpeed".into(),
        };
        let store_path = dir.join("samples.sqlite");
        let loaded = crate::replay::load_sequence(&[blf.clone()]).unwrap();
        let request = DecodeRequest {
            blf: vec![blf.clone()],
            databases,
            signals: vec![key.clone()],
            store_path: store_path.clone(),
            plan: loaded.plan.clone(),
            frames: loaded.frames_by_file(),
        };
        let report = decode_capture(&request, &AtomicBool::new(false)).unwrap();
        assert!(!report.cancelled);
        assert_eq!(report.samples, 2);
        let store = SampleStore::open(&store_path).unwrap();
        let nearest = store
            .nearest_sample(
                &key.storage_key(),
                report.plan.start().unwrap(),
                0.0,
                1.0e20,
            )
            .unwrap()
            .unwrap();
        assert!((nearest.1 - 1000.0).abs() < 1e-6, "{}", nearest.1);

        std::fs::remove_file(&blf).unwrap();
        let second_store = dir.join("samples-again.sqlite");
        let again = DecodeRequest {
            store_path: second_store.clone(),
            ..request.clone()
        };
        let second = decode_capture(&again, &AtomicBool::new(false)).unwrap();
        assert_eq!(second.samples, 2);
        let store = SampleStore::open(&second_store).unwrap();
        let nearest = store
            .nearest_sample(
                &key.storage_key(),
                second.plan.start().unwrap(),
                0.0,
                1.0e20,
            )
            .unwrap()
            .unwrap();
        assert!((nearest.1 - 1000.0).abs() < 1e-6, "{}", nearest.1);

        let job = DecodeJob::spawn(request);
        job.request_stop();
        drop(job);
        let _ = std::fs::remove_dir_all(dir);
    }
}
