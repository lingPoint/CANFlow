//! DBC decode wrapped around `dbc-parse`.
//!
//! The public types are CANFlow's. An empty saved fingerprint counts as a match
//! when the signal still exists, matching Python 3.1.4. Signals that no longer
//! resolve stay in the project; this module only classifies them.

use std::collections::BTreeMap;
use std::path::Path;

use dbc_parse::{ByteOrder, CanId, Dbc, Message, Signal};
use sha2::{Digest, Sha256};

use crate::blf::RecordedFrame;
use crate::error::{display_error, Result};
use crate::signal::SignalKey;

#[derive(Clone, Debug)]
pub struct DatabaseSet {
    channels: BTreeMap<u16, Dbc>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalStatus {
    Resolved { fingerprint: String },
    Unresolved,
}

#[derive(Clone, Debug)]
pub struct FingerprintFields {
    pub frame_id: u32,
    pub extended: bool,
    pub name: String,
    pub start: u32,
    pub length: u32,
    pub byte_order: String,
    pub is_signed: bool,
    pub scale: f64,
    pub offset: f64,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub unit: Option<String>,
    pub choices: Vec<(i64, String)>,
}

impl DatabaseSet {
    pub fn load(mapping: &[(u16, &Path)]) -> Result<Self> {
        let mut parsed: BTreeMap<std::path::PathBuf, Dbc> = BTreeMap::new();
        let mut channels = BTreeMap::new();
        for (channel, path) in mapping {
            let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            if !parsed.contains_key(&resolved) {
                let text = std::fs::read_to_string(&resolved)?;
                let dbc = Dbc::parse(&text).map_err(display_error)?;
                parsed.insert(resolved.clone(), dbc);
            }
            channels.insert(*channel, parsed.get(&resolved).unwrap().clone());
        }
        Ok(Self { channels })
    }

    pub fn parse_channel(channel: u16, text: &str) -> Result<Self> {
        let dbc = Dbc::parse(text).map_err(display_error)?;
        Ok(Self {
            channels: BTreeMap::from([(channel, dbc)]),
        })
    }

    /// Distinct message ids on one channel, as `(frame_id, extended)`.
    pub fn defined_frames(&self, channel: u16) -> Vec<(u32, bool)> {
        let Some(dbc) = self.channels.get(&channel) else {
            return Vec::new();
        };
        let mut ids: Vec<(u32, bool)> = dbc
            .messages
            .iter()
            .map(|message| split_id(message.id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub fn available(&self) -> Vec<SignalKey> {
        let mut keys = Vec::new();
        for (channel, dbc) in &self.channels {
            for message in &dbc.messages {
                let (frame_id, extended) = split_id(message.id);
                for signal in &message.signals {
                    keys.push(SignalKey {
                        channel: *channel,
                        frame_id,
                        extended,
                        name: signal.name.clone(),
                    });
                }
            }
        }
        keys.sort_by(|left, right| left.storage_key().cmp(&right.storage_key()));
        keys
    }

    pub fn fingerprint(&self, key: &SignalKey) -> Option<String> {
        self.fields(key)
            .map(|fields| fingerprint_hex(&canonical_payload(&fields)))
    }

    pub fn definition_payload(&self, key: &SignalKey) -> Option<String> {
        self.fields(key).map(|fields| canonical_payload(&fields))
    }

    pub fn unit(&self, key: &SignalKey) -> String {
        self.find(key)
            .map(|(_, signal)| signal.unit.clone())
            .unwrap_or_default()
    }

    pub fn classify(&self, key: &SignalKey, saved_fingerprint: Option<&str>) -> SignalStatus {
        match self.fingerprint(key) {
            Some(current) if saved_fingerprint_accepts(saved_fingerprint, &current) => {
                SignalStatus::Resolved {
                    fingerprint: current,
                }
            }
            _ => SignalStatus::Unresolved,
        }
    }

    pub fn decode(&self, frame: &RecordedFrame, selected: &[SignalKey]) -> Vec<(SignalKey, f64)> {
        let Some(dbc) = self.channels.get(&frame.channel) else {
            return Vec::new();
        };
        let Some(message) = dbc.messages.iter().find(|message| {
            let (id, extended) = split_id(message.id);
            id == frame.id && extended == frame.extended
        }) else {
            return Vec::new();
        };
        let wanted: Vec<&SignalKey> = selected
            .iter()
            .filter(|key| {
                key.channel == frame.channel
                    && key.frame_id == frame.id
                    && key.extended == frame.extended
            })
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut decoded = Vec::new();
        for (signal, value) in message.unpack(&frame.data) {
            if !value.is_finite() {
                continue;
            }
            if signal_span_bytes(&signal) > frame.data.len() {
                continue;
            }
            if let Some(key) = wanted.iter().find(|key| key.name == signal.name) {
                decoded.push(((*key).clone(), value));
            }
        }
        decoded
    }

    pub fn missing_reason(&self, key: &SignalKey, files: &[crate::replay::CaptureFile]) -> String {
        let lengths: Vec<u16> = files
            .iter()
            .flat_map(|file| file.max_payloads.iter())
            .filter(|item| {
                item.channel == key.channel
                    && item.frame_id == key.frame_id
                    && item.extended == key.extended
            })
            .map(|item| item.max_len)
            .collect();
        if lengths.is_empty() {
            return "BLF 中没有对应报文".into();
        }
        let longest = lengths.into_iter().max().unwrap_or(0);
        if let Some((_, signal)) = self.find(key) {
            let required = signal_span_bytes(signal);
            if required > usize::from(longest) {
                return format!("DBC 需要至少 {required} 字节，BLF 该报文最长 {longest} 字节");
            }
        }
        "未解码出样本，请检查 DBC 与报文内容".into()
    }

    fn find(&self, key: &SignalKey) -> Option<(&Message, &Signal)> {
        let dbc = self.channels.get(&key.channel)?;
        for message in &dbc.messages {
            let (id, extended) = split_id(message.id);
            if id != key.frame_id || extended != key.extended {
                continue;
            }
            if let Some(signal) = message
                .signals
                .iter()
                .find(|signal| signal.name == key.name)
            {
                return Some((message, signal));
            }
        }
        None
    }

    fn fields(&self, key: &SignalKey) -> Option<FingerprintFields> {
        let (message, signal) = self.find(key)?;
        let dbc = self.channels.get(&key.channel)?;
        let raw_id = dbc_raw(message.id);
        let mut choices = Vec::new();
        for table in &dbc.value_tables {
            if table.signal != signal.name || table.message_id != Some(raw_id) {
                continue;
            }
            for (value, label) in &table.entries {
                if let Some(slot) = choices.iter_mut().find(|(raw, _)| raw == value) {
                    slot.1 = label.clone();
                } else {
                    choices.push((*value, label.clone()));
                }
            }
        }
        choices.sort();
        Some(FingerprintFields {
            frame_id: key.frame_id,
            extended: key.extended,
            name: signal.name.clone(),
            start: u32::from(signal.start_bit),
            length: u32::from(signal.bit_length),
            byte_order: match signal.byte_order {
                ByteOrder::Intel => "little_endian".into(),
                ByteOrder::Motorola => "big_endian".into(),
            },
            is_signed: signal.is_signed,
            scale: signal.scale,
            offset: signal.offset,
            minimum: Some(signal.min),
            maximum: Some(signal.max),
            unit: Some(signal.unit.clone()),
            choices,
        })
    }
}

/// Python's `{matched / total:.1%}` plus the `（matched/total）` suffix.
pub fn message_match_label(matched: usize, total: usize) -> String {
    let ratio = if total == 0 {
        0.0
    } else {
        matched as f64 / total as f64 * 100.0
    };
    format!("{ratio:.1}%（{matched}/{total}）")
}

/// Empty or missing fingerprints match any current definition.
pub fn saved_fingerprint_accepts(saved: Option<&str>, current: &str) -> bool {
    match saved.map(str::trim).filter(|text| !text.is_empty()) {
        None => true,
        Some(saved) => saved == current,
    }
}

pub fn file_sha256(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(hex_sha256(&bytes))
}

pub fn canonical_payload(fields: &FingerprintFields) -> String {
    format!(
        "{{\"byte_order\":{},\"choices\":{},\"extended\":{},\"frame_id\":{},\"is_signed\":{},\"length\":{},\"maximum\":{},\"minimum\":{},\"name\":{},\"offset\":{},\"scale\":{},\"start\":{},\"unit\":{}}}",
        json_string(&fields.byte_order),
        json_choices(&fields.choices),
        json_bool(fields.extended),
        fields.frame_id,
        json_bool(fields.is_signed),
        fields.length,
        json_option_f64(fields.maximum),
        json_option_f64(fields.minimum),
        json_string(&fields.name),
        json_f64(fields.offset),
        json_f64(fields.scale),
        fields.start,
        match &fields.unit {
            Some(unit) => json_string(unit),
            None => "null".to_string(),
        },
    )
}

pub fn fingerprint_hex(payload: &str) -> String {
    hex_sha256(payload.as_bytes())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn json_bool(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

fn json_f64(value: f64) -> String {
    serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
}

fn json_option_f64(value: Option<f64>) -> String {
    match value {
        Some(number) => json_f64(number),
        None => "null".into(),
    }
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_choices(choices: &[(i64, String)]) -> String {
    let mut items = choices.to_vec();
    items.sort();
    let body = items
        .into_iter()
        .map(|(value, label)| format!("[{},{}]", value, json_string(&label)))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{body}]")
}

fn split_id(id: CanId) -> (u32, bool) {
    match id {
        CanId::Standard(value) => (u32::from(value), false),
        CanId::Extended(value) => (value, true),
    }
}

fn dbc_raw(id: CanId) -> u32 {
    match id {
        CanId::Standard(value) => u32::from(value),
        CanId::Extended(value) => value | 0x8000_0000,
    }
}

fn signal_span_bytes(signal: &Signal) -> usize {
    if signal.bit_length == 0 {
        return 0;
    }
    let max_bit = match signal.byte_order {
        ByteOrder::Intel => usize::from(signal.start_bit) + usize::from(signal.bit_length) - 1,
        ByteOrder::Motorola => {
            let mut pos = usize::from(signal.start_bit);
            let mut max = pos;
            for _ in 1..usize::from(signal.bit_length) {
                pos = if pos % 8 == 0 { pos + 15 } else { pos - 1 };
                max = max.max(pos);
            }
            max
        }
    };
    max_bit / 8 + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blf::RecordedFrame;

    const ENGINE: &str = r#"
BO_ 256 Engine: 8 ECU
 SG_ EngineSpeed : 0|16@1+ (0.125,0) [0|8031.875] "rpm" Vector__XXX
 SG_ Coolant : 16|8@1+ (1,-40) [-40|215] "degC" Vector__XXX

VAL_ 256 EngineSpeed 0 "off" 1 "idle" 8000 "high";
"#;

    const ENGINE_PAYLOAD: &str = r#"{"byte_order":"little_endian","choices":[[0,"off"],[1,"idle"],[8000,"high"]],"extended":false,"frame_id":256,"is_signed":false,"length":16,"maximum":8031.875,"minimum":0.0,"name":"EngineSpeed","offset":0.0,"scale":0.125,"start":0,"unit":"rpm"}"#;

    #[test]
    fn message_match_uses_distinct_ids() {
        let db = DatabaseSet::parse_channel(0, ENGINE).unwrap();
        assert_eq!(db.defined_frames(0), vec![(256, false)]);
        assert_eq!(db.defined_frames(1), Vec::<(u32, bool)>::new());
        assert_eq!(message_match_label(1, 2), "50.0%（1/2）");
        assert_eq!(message_match_label(0, 1), "0.0%（0/1）");
    }

    #[test]
    fn canonical_json_matches_python_dumps() {
        let fields = FingerprintFields {
            frame_id: 256,
            extended: false,
            name: "EngineSpeed".into(),
            start: 0,
            length: 16,
            byte_order: "little_endian".into(),
            is_signed: false,
            scale: 0.125,
            offset: 0.0,
            minimum: Some(0.0),
            maximum: Some(8031.875),
            unit: Some("rpm".into()),
            choices: vec![(8000, "high".into()), (0, "off".into()), (1, "idle".into())],
        };
        assert_eq!(canonical_payload(&fields), ENGINE_PAYLOAD);
        assert_eq!(
            fingerprint_hex(ENGINE_PAYLOAD),
            "444670e635704b725267fa0e8b54e20de70d509aa91e996a6d8ff30e90a37ede"
        );
        let unicode = FingerprintFields {
            frame_id: 256,
            extended: true,
            name: "冷却液".into(),
            start: 16,
            length: 8,
            byte_order: "little_endian".into(),
            is_signed: true,
            scale: 1.0,
            offset: -40.0,
            minimum: None,
            maximum: Some(215.0),
            unit: Some("℃".into()),
            choices: Vec::new(),
        };
        let payload = canonical_payload(&unicode);
        assert!(payload.contains("冷却液"), "{payload}");
        assert!(payload.contains("\"minimum\":null"), "{payload}");
        assert_eq!(
            fingerprint_hex(&payload),
            "9ca4873c2cd168807f9740f4a73f5923a6992a892d7f266e2866d786a7313588"
        );
    }

    #[test]
    fn decodes_intel_skips_truncated_and_matches_empty_fingerprint() {
        let db = DatabaseSet::parse_channel(0, ENGINE).unwrap();
        let speed = SignalKey {
            channel: 0,
            frame_id: 256,
            extended: false,
            name: "EngineSpeed".into(),
        };
        assert_eq!(
            db.definition_payload(&speed).as_deref(),
            Some(ENGINE_PAYLOAD)
        );
        assert!(saved_fingerprint_accepts(None, "anything"));
        assert!(saved_fingerprint_accepts(Some(""), "anything"));
        assert!(saved_fingerprint_accepts(Some("  "), "anything"));
        assert!(!saved_fingerprint_accepts(Some("abc"), "def"));
        assert!(matches!(
            db.classify(&speed, None),
            SignalStatus::Resolved { .. }
        ));
        let missing = SignalKey {
            channel: 0,
            frame_id: 256,
            extended: false,
            name: "Gone".into(),
        };
        assert_eq!(db.classify(&missing, None), SignalStatus::Unresolved);

        let frame = RecordedFrame {
            timestamp: 1.0,
            channel: 0,
            id: 256,
            extended: false,
            fd: false,
            data: vec![0x40, 0x1F, 0x5A],
        };
        let coolant = SignalKey {
            channel: 0,
            frame_id: 256,
            extended: false,
            name: "Coolant".into(),
        };
        let values = db.decode(&frame, &[speed.clone(), coolant.clone()]);
        assert_eq!(values.len(), 2);
        assert!((values[0].1 - 1000.0).abs() < 1e-9);
        assert!((values[1].1 - 50.0).abs() < 1e-9);

        let short = RecordedFrame {
            data: vec![0x40, 0x1F],
            ..frame
        };
        let only_speed = db.decode(&short, &[speed, coolant]);
        assert_eq!(only_speed.len(), 1);
        assert_eq!(only_speed[0].0.name, "EngineSpeed");
    }

    #[test]
    fn motorola_and_multiplex_match_known_vectors() {
        let text = r#"
BO_ 496 Example: 8 PCM1
 SG_ Temperature : 0|12@0- (0.01,250) [229.52|270.47] "degK" PCM1

BO_ 100 MuxMsg: 8 ECU
 SG_ Mux M : 0|8@1+ (1,0) [0|0] "" Vector__XXX
 SG_ A m0 : 8|8@1+ (1,0) [0|255] "" Vector__XXX
 SG_ B m1 : 8|8@1+ (1,0) [0|255] "" Vector__XXX
"#;
        let db = DatabaseSet::parse_channel(2, text).unwrap();
        let temperature = db.decode(
            &RecordedFrame {
                timestamp: 0.0,
                channel: 2,
                id: 496,
                extended: false,
                fd: false,
                data: vec![0x01, 0xA1, 0x02, 0x1A, 0xF8, 0x80, 0x00, 0x00],
            },
            &[SignalKey {
                channel: 2,
                frame_id: 496,
                extended: false,
                name: "Temperature".into(),
            }],
        );
        assert_eq!(temperature.len(), 1);
        assert!(
            (temperature[0].1 - 242.4).abs() < 1e-9,
            "{}",
            temperature[0].1
        );

        let keys = [
            SignalKey {
                channel: 2,
                frame_id: 100,
                extended: false,
                name: "Mux".into(),
            },
            SignalKey {
                channel: 2,
                frame_id: 100,
                extended: false,
                name: "A".into(),
            },
            SignalKey {
                channel: 2,
                frame_id: 100,
                extended: false,
                name: "B".into(),
            },
        ];
        let first = db.decode(
            &RecordedFrame {
                timestamp: 0.0,
                channel: 2,
                id: 100,
                extended: false,
                fd: false,
                data: vec![0, 42],
            },
            &keys,
        );
        let names: Vec<_> = first.iter().map(|(key, _)| key.name.as_str()).collect();
        assert_eq!(names, ["Mux", "A"]);
        assert!((first[1].1 - 42.0).abs() < 1e-9);
        let second = db.decode(
            &RecordedFrame {
                timestamp: 0.0,
                channel: 2,
                id: 100,
                extended: false,
                fd: false,
                data: vec![1, 7],
            },
            &keys,
        );
        let names: Vec<_> = second.iter().map(|(key, _)| key.name.as_str()).collect();
        assert_eq!(names, ["Mux", "B"]);
    }
}
