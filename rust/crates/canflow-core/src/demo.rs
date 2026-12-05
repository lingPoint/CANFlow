//! Synthetic capture used by the desktop window and by geometry tests.
//!
//! The shape is a multi-day offline trace with a gap, not a system monitor.

use crate::waveform::{Gap, Sample, TimeRange};

#[derive(Clone, Debug)]
pub struct DemoSignal {
    pub name: &'static str,
    pub unit: &'static str,
    pub color_index: usize,
    pub samples: Vec<Sample>,
}

#[derive(Clone, Debug)]
pub struct DemoCapture {
    pub domain: TimeRange,
    pub gaps: Vec<Gap>,
    pub signals: Vec<DemoSignal>,
    pub initial_view: TimeRange,
    pub initial_playhead: f64,
}

/// 2026-11-09 00:00:00 UTC. Labels then read like the History reference.
const ORIGIN: f64 = 1_794_182_400.0;

pub fn history_capture() -> DemoCapture {
    let hour = 3600.0;
    let gap = Gap {
        start: ORIGIN + 36.0 * hour,
        end: ORIGIN + 54.0 * hour,
    };
    let domain = TimeRange {
        start: ORIGIN,
        end: ORIGIN + 90.0 * hour,
    };
    let step = 600.0;
    let mut engines = Vec::new();
    let mut speeds = Vec::new();
    let mut temps = Vec::new();
    let mut cursor = domain.start;
    let mut index = 0_i32;
    while cursor <= domain.end {
        if !gap.contains(cursor) {
            let engine = engine_level(index);
            engines.push(Sample {
                t: cursor,
                value: engine,
            });
            speeds.push(Sample {
                t: cursor,
                value: (engine / 32.0).round() + (index % 3) as f64,
            });
            temps.push(Sample {
                t: cursor,
                value: 78.0 + (index % 7) as f64 * 1.5 + ((index / 12) % 5) as f64,
            });
            index += 1;
        }
        cursor += step;
    }
    DemoCapture {
        domain,
        initial_view: TimeRange {
            start: ORIGIN + 24.0 * hour,
            end: ORIGIN + 72.0 * hour,
        },
        initial_playhead: ORIGIN + 30.0 * hour,
        gaps: vec![gap],
        signals: vec![
            DemoSignal {
                name: "EngineSpeed",
                unit: "rpm",
                color_index: 0,
                samples: engines,
            },
            DemoSignal {
                name: "VehicleSpeed",
                unit: "km/h",
                color_index: 1,
                samples: speeds,
            },
            DemoSignal {
                name: "CoolantTemp",
                unit: "°C",
                color_index: 2,
                samples: temps,
            },
        ],
    }
}

fn engine_level(step: i32) -> f64 {
    let base = match (step / 6) % 8 {
        0 => 820.0,
        1 => 960.0,
        2 => 1480.0,
        3 => 2140.0,
        4 => 1860.0,
        5 => 1320.0,
        6 => 1010.0,
        _ => 860.0,
    };
    base + (step % 5) as f64 * 28.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::waveform::{step_segments, value_at};

    #[test]
    fn demo_breaks_on_the_gap_and_has_a_playhead_value() {
        let demo = history_capture();
        let signal = &demo.signals[0];
        assert!(value_at(&signal.samples, &demo.gaps, demo.initial_playhead).is_some());
        let gap = demo.gaps[0];
        assert_eq!(
            value_at(&signal.samples, &demo.gaps, (gap.start + gap.end) * 0.5),
            None
        );
        assert_eq!(step_segments(&signal.samples, &demo.gaps).len(), 2);
        assert!(demo.initial_view.span() < demo.domain.span());
    }
}
