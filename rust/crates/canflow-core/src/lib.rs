//! Offline CAN/CAN FD analysis core for the Rust rewrite of CANFlow.
//!
//! The shipping product remains the Python 3.1.4 application. This crate holds
//! the library behavior that rewrite will keep: BLF frames and a container time
//! index, DBC decode, a WAL sample store, and sequential multi-file replay
//! planning. It does not record a live bus.
//!
//! Licensed under the PolyForm Noncommercial License 1.0.0. See `LICENSE.md`
//! at the repository root.

#![forbid(unsafe_code)]

pub mod blf;
pub mod dbc;
pub mod decode;
pub mod demo;
pub mod error;
pub mod project;
pub mod replay;
pub mod session;
pub mod signal;
pub mod store;
pub mod timeutil;
pub mod waveform;

pub use error::{Error, Result};
pub use signal::SignalKey;

#[cfg(test)]
mod integration {
    use super::*;
    use crate::blf::{write_log_file, FrameDraft, IndexedRead};
    use crate::dbc::DatabaseSet;
    use crate::replay::prepare_sequence;
    use crate::store::SampleStore;
    use crate::timeutil::CivilTime;
    use std::path::PathBuf;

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

    fn draft(offset_ns: u64, data: Vec<u8>) -> FrameDraft {
        FrameDraft {
            offset_ns,
            channel: 0,
            id: 256,
            extended: false,
            fd: false,
            remote: false,
            data,
        }
    }

    #[test]
    fn sequence_decode_and_sample_store() {
        let dir = std::env::temp_dir().join(format!("canflow-int-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let early = dir.join("early.blf");
        let late = dir.join("late.blf");
        let overlap = dir.join("overlap.blf");
        let dbc_path = dir.join("engine.dbc");
        std::fs::write(
            &dbc_path,
            r#"
BO_ 256 Engine: 8 ECU
 SG_ EngineSpeed : 0|16@1+ (0.125,0) [0|8031.875] "rpm" Vector__XXX
"#,
        )
        .unwrap();
        let payload = vec![0x40, 0x1F, 0, 0, 0, 0, 0, 0];
        write_log_file(
            &early,
            stamp(),
            &[
                draft(0, payload.clone()),
                draft(1_000_000_000, payload.clone()),
            ],
            false,
            None,
        )
        .unwrap();
        write_log_file(
            &late,
            stamp(),
            &[
                draft(10_000_000_000, payload.clone()),
                draft(11_000_000_000, payload),
            ],
            true,
            None,
        )
        .unwrap();
        write_log_file(
            &overlap,
            stamp(),
            &[draft(500_000_000, vec![0, 0])],
            true,
            None,
        )
        .unwrap();

        let plan = prepare_sequence(&[late.clone(), early.clone()]).unwrap();
        assert_eq!(plan.files[0].path, std::fs::canonicalize(&early).unwrap());
        assert_eq!(plan.gaps.len(), 1);
        assert!((plan.gaps[0].end - plan.gaps[0].start - 9.0).abs() < 1e-4);
        let rejected = prepare_sequence(&[early.clone(), overlap]);
        assert!(rejected.unwrap_err().to_string().contains("时间重叠"));

        let db = DatabaseSet::load(&[(0, dbc_path.as_path())]).unwrap();
        let key = SignalKey {
            channel: 0,
            frame_id: 256,
            extended: false,
            name: "EngineSpeed".into(),
        };
        let frames = blf::read_frames(&early).unwrap();
        let rows: Vec<(String, f64, f64)> = frames
            .iter()
            .flat_map(|frame| {
                db.decode(frame, &[key.clone()])
                    .into_iter()
                    .map(|(decoded, value)| (decoded.storage_key(), frame.timestamp, value))
            })
            .collect();
        assert_eq!(rows.len(), 2);
        assert!((rows[0].2 - 1000.0).abs() < 1e-6);

        let db_path = dir.join("samples.sqlite");
        let mut store = SampleStore::open(&db_path).unwrap();
        store.write_samples(&rows).unwrap();
        let found = store
            .nearest_sample(
                &key.storage_key(),
                rows[0].1,
                plan.files[0].first,
                plan.files[1].last,
            )
            .unwrap()
            .unwrap();
        assert!((found.1 - 1000.0).abs() < 1e-6);

        let index = blf::index_containers(&late).unwrap();
        assert!(index.reliable);
        let IndexedRead::Frames(ranged) = index.read_range(&late, rows[0].1, rows[0].1).unwrap()
        else {
            panic!("late file index incomplete");
        };
        assert!(ranged.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Compare a Python 3.1.4 export with a core export once real samples exist.
    ///
    /// `CANFLOW_GOLDEN_DIR` holds `python-samples.csv` and `rust-samples.csv`.
    /// Each file is `storage_key,timestamp,value` with a header row. Timestamps
    /// may differ by less than 1e-6 s and values by less than 1e-4. Do not commit
    /// customer BLF or DBC files; see `rust/README.md`.
    #[test]
    #[ignore = "needs CANFLOW_GOLDEN_DIR; see rust/README.md"]
    fn golden_csv_against_python_314() {
        let dir = PathBuf::from(std::env::var("CANFLOW_GOLDEN_DIR").expect("CANFLOW_GOLDEN_DIR"));
        let python =
            parse_samples(&std::fs::read_to_string(dir.join("python-samples.csv")).unwrap());
        let rust = parse_samples(&std::fs::read_to_string(dir.join("rust-samples.csv")).unwrap());
        assert_eq!(python.len(), rust.len());
        for (left, right) in python.iter().zip(rust.iter()) {
            assert_eq!(left.0, right.0);
            assert!((left.1 - right.1).abs() < 1e-6, "{} vs {}", left.1, right.1);
            assert!((left.2 - right.2).abs() < 1e-4, "{} vs {}", left.2, right.2);
        }
    }

    fn parse_samples(text: &str) -> Vec<(String, f64, f64)> {
        text.lines()
            .skip(1)
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut parts = line.split(',');
                let key = parts.next().unwrap().to_string();
                let timestamp = parts.next().unwrap().parse().unwrap();
                let value = parts.next().unwrap().parse().unwrap();
                (key, timestamp, value)
            })
            .collect()
    }
}
