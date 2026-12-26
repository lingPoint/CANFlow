//! `.canflow.json` projects and `.canflow-signals.json` groups, schema_version 1.
//!
//! Unknown fields are kept and written back. A different schema version is an
//! error, not a silent drop. An empty fingerprint is stored as null and counts
//! as a match later, when a DBC is available.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::signal::SignalKey;

pub const PROJECT_SCHEMA_VERSION: u64 = 1;
pub const GROUP_SCHEMA_VERSION: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct SignalReference {
    pub key: SignalKey,
    pub fingerprint: Option<String>,
    extra: Map<String, Value>,
}

impl SignalReference {
    pub fn new(key: SignalKey, fingerprint: Option<String>) -> Self {
        Self {
            key,
            fingerprint,
            extra: Map::new(),
        }
    }

    pub fn with_fingerprint(mut self, fingerprint: Option<String>) -> Self {
        self.fingerprint = fingerprint;
        self
    }
}

impl ProjectDocument {
    pub fn empty() -> Self {
        Self {
            mappings: Vec::new(),
            selected: Vec::new(),
            extra: Map::new(),
        }
    }

    pub fn set_mappings(&mut self, mappings: Vec<DbcReference>) {
        self.mappings = mappings;
    }

    pub fn set_selected(&mut self, selected: Vec<SignalReference>) {
        self.selected = selected;
    }
}

impl SignalGroup {
    pub fn new(name: impl Into<String>, signals: Vec<SignalReference>) -> Self {
        Self {
            name: name.into(),
            signals,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DbcReference {
    pub channel: u16,
    pub relative_path: Option<String>,
    pub absolute_path: String,
    pub sha256: String,
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDocument {
    pub mappings: Vec<DbcReference>,
    pub selected: Vec<SignalReference>,
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SignalGroup {
    pub name: String,
    pub signals: Vec<SignalReference>,
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedDbc {
    pub path: Option<PathBuf>,
    pub sha256_differs: bool,
}

pub fn save_project(path: &Path, document: &ProjectDocument) -> Result<()> {
    write_json(path, &project_value(document))
}

pub fn load_project(path: &Path) -> Result<ProjectDocument> {
    let text = std::fs::read_to_string(path)?;
    let value: Value = serde_json::from_str(&text)?;
    parse_project(value)
}

pub fn save_signal_group(path: &Path, group: &SignalGroup) -> Result<()> {
    let mut root = Map::new();
    root.insert("schema_version".into(), Value::from(GROUP_SCHEMA_VERSION));
    root.insert("group".into(), group_value(group));
    write_json(path, &Value::Object(root))
}

pub fn load_signal_group(path: &Path) -> Result<SignalGroup> {
    let value: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let mut object = expect_object(value)?;
    require_version(&object, GROUP_SCHEMA_VERSION, "信号组文件")?;
    object.remove("schema_version");
    let group = object
        .remove("group")
        .ok_or_else(|| Error::message("信号组文件缺少 group"))?;
    parse_group(group)
}

pub fn load_signal_group_library(path: &Path) -> Result<Vec<SignalGroup>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let mut object = expect_object(value)?;
    require_version(&object, GROUP_SCHEMA_VERSION, "信号组库")?;
    let groups = object.remove("groups").unwrap_or(Value::Array(Vec::new()));
    let Value::Array(items) = groups else {
        return Err(Error::message("信号组库的 groups 不是数组"));
    };
    items.into_iter().map(parse_group).collect()
}

pub fn save_signal_group_library(path: &Path, mut groups: Vec<SignalGroup>) -> Result<()> {
    groups.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    let mut root = Map::new();
    root.insert("schema_version".into(), Value::from(GROUP_SCHEMA_VERSION));
    root.insert(
        "groups".into(),
        Value::Array(groups.iter().map(group_value).collect()),
    );
    write_json(path, &Value::Object(root))
}

pub fn resolve_dbc(reference: &DbcReference, project_path: &Path) -> Result<ResolvedDbc> {
    let mut candidates = Vec::new();
    if let Some(relative) = &reference.relative_path {
        if let Some(parent) = project_path.parent() {
            candidates.push(parent.join(relative));
        }
    }
    candidates.push(PathBuf::from(&reference.absolute_path));
    for candidate in candidates {
        if candidate.is_file() {
            let digest = crate::dbc::file_sha256(&candidate)?;
            return Ok(ResolvedDbc {
                path: Some(candidate),
                sha256_differs: !digest.eq_ignore_ascii_case(&reference.sha256),
            });
        }
    }
    Ok(ResolvedDbc {
        path: None,
        sha256_differs: false,
    })
}

pub fn dbc_reference_for(
    channel: u16,
    dbc_path: &Path,
    project_path: &Path,
) -> Result<DbcReference> {
    let absolute = std::fs::canonicalize(dbc_path).unwrap_or_else(|_| dbc_path.to_path_buf());
    let relative = project_path.parent().and_then(|base| {
        // Canonicalize both sides. On Windows the DBC path is a `\\?\` long path
        // while the project directory may still be a short temp path, so the
        // shared prefix is empty and the relative path is dropped.
        let base = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
        relative_path(&absolute, &base)
    });
    Ok(DbcReference {
        channel,
        relative_path: relative.map(|path| path.to_string_lossy().replace('\\', "/")),
        absolute_path: absolute.to_string_lossy().into_owned(),
        sha256: crate::dbc::file_sha256(&absolute)?,
        extra: Map::new(),
    })
}

fn parse_project(value: Value) -> Result<ProjectDocument> {
    let mut object = expect_object(value)?;
    require_version(&object, PROJECT_SCHEMA_VERSION, "项目")?;
    object.remove("schema_version");
    let mappings = take_array(&mut object, "dbc_mappings")?;
    let selected = take_array(&mut object, "selected_signals")?;
    Ok(ProjectDocument {
        mappings: mappings
            .into_iter()
            .map(parse_mapping)
            .collect::<Result<_>>()?,
        selected: selected
            .into_iter()
            .map(parse_signal)
            .collect::<Result<_>>()?,
        extra: object,
    })
}

fn project_value(document: &ProjectDocument) -> Value {
    let mut object = document.extra.clone();
    object.insert("schema_version".into(), Value::from(PROJECT_SCHEMA_VERSION));
    object.insert(
        "dbc_mappings".into(),
        Value::Array(document.mappings.iter().map(mapping_value).collect()),
    );
    object.insert(
        "selected_signals".into(),
        Value::Array(document.selected.iter().map(signal_value).collect()),
    );
    Value::Object(object)
}

fn parse_mapping(value: Value) -> Result<DbcReference> {
    let mut object = expect_object(value)?;
    let channel = take_u64(&mut object, "channel")? as u16;
    let absolute_path = take_string(&mut object, "absolute_path")?;
    let sha256 = take_string(&mut object, "sha256")?;
    let relative_path = match object.remove("relative_path") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) => Some(text),
        Some(_) => return Err(Error::message("relative_path 不是字符串")),
    };
    Ok(DbcReference {
        channel,
        relative_path,
        absolute_path,
        sha256,
        extra: object,
    })
}

fn mapping_value(reference: &DbcReference) -> Value {
    let mut object = reference.extra.clone();
    object.insert("channel".into(), Value::from(reference.channel));
    object.insert(
        "relative_path".into(),
        match &reference.relative_path {
            Some(path) => Value::String(path.clone()),
            None => Value::Null,
        },
    );
    object.insert(
        "absolute_path".into(),
        Value::String(reference.absolute_path.clone()),
    );
    object.insert("sha256".into(), Value::String(reference.sha256.clone()));
    Value::Object(object)
}

fn parse_signal(value: Value) -> Result<SignalReference> {
    let mut object = expect_object(value)?;
    let channel = take_u64(&mut object, "channel")? as u16;
    let frame_id = take_u64(&mut object, "frame_id")? as u32;
    let extended = match object.remove("extended") {
        Some(Value::Bool(value)) => value,
        _ => return Err(Error::message("信号缺少 extended")),
    };
    let name = take_string(&mut object, "name")?;
    let fingerprint = match object.remove("fingerprint") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) => Some(text),
        Some(_) => return Err(Error::message("fingerprint 不是字符串")),
    };
    Ok(SignalReference {
        key: SignalKey {
            channel,
            frame_id,
            extended,
            name,
        },
        fingerprint,
        extra: object,
    })
}

fn signal_value(reference: &SignalReference) -> Value {
    let mut object = reference.extra.clone();
    object.insert("channel".into(), Value::from(reference.key.channel));
    object.insert("frame_id".into(), Value::from(reference.key.frame_id));
    object.insert("extended".into(), Value::Bool(reference.key.extended));
    object.insert("name".into(), Value::String(reference.key.name.clone()));
    object.insert(
        "fingerprint".into(),
        match &reference.fingerprint {
            Some(text) => Value::String(text.clone()),
            None => Value::Null,
        },
    );
    Value::Object(object)
}

fn parse_group(value: Value) -> Result<SignalGroup> {
    let mut object = expect_object(value)?;
    let name = take_string(&mut object, "name")?;
    let signals = take_array(&mut object, "signals")?;
    Ok(SignalGroup {
        name,
        signals: signals
            .into_iter()
            .map(parse_signal)
            .collect::<Result<_>>()?,
        extra: object,
    })
}

fn group_value(group: &SignalGroup) -> Value {
    let mut object = group.extra.clone();
    object.insert("name".into(), Value::String(group.name.clone()));
    object.insert(
        "signals".into(),
        Value::Array(group.signals.iter().map(signal_value).collect()),
    );
    Value::Object(object)
}

fn require_version(object: &Map<String, Value>, expected: u64, kind: &str) -> Result<()> {
    let version = object.get("schema_version");
    match version {
        Some(Value::Number(number)) if number.as_u64() == Some(expected) => Ok(()),
        other => Err(Error::message(format!(
            "不支持的{kind}格式版本：{}",
            other
                .map(|value| value.to_string())
                .unwrap_or_else(|| "null".into())
        ))),
    }
}

fn expect_object(value: Value) -> Result<Map<String, Value>> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(Error::message("JSON 值不是对象")),
    }
}

fn take_array(object: &mut Map<String, Value>, key: &str) -> Result<Vec<Value>> {
    match object.remove(key) {
        Some(Value::Array(items)) => Ok(items),
        None => Ok(Vec::new()),
        Some(_) => Err(Error::message(format!("{key} 不是数组"))),
    }
}

fn take_string(object: &mut Map<String, Value>, key: &str) -> Result<String> {
    match object.remove(key) {
        Some(Value::String(text)) => Ok(text),
        _ => Err(Error::message(format!("缺少字符串字段 {key}"))),
    }
}

fn take_u64(object: &mut Map<String, Value>, key: &str) -> Result<u64> {
    match object.remove(key) {
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| Error::message(format!("{key} 不是整数"))),
        _ => Err(Error::message(format!("缺少整数字段 {key}"))),
    }
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("canflow")
    );
    let tmp = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);
    {
        let mut file = File::create(&tmp)?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn relative_path(path: &Path, base: &Path) -> Option<PathBuf> {
    let path = plain_path(path);
    let base = plain_path(base);
    let path = path.components().collect::<Vec<_>>();
    let base = base.components().collect::<Vec<_>>();
    let shared = path
        .iter()
        .zip(base.iter())
        .take_while(|(left, right)| same_component(left, right))
        .count();
    if shared == 0 && cfg!(windows) {
        return None;
    }
    let mut relative = PathBuf::new();
    for _ in shared..base.len() {
        relative.push("..");
    }
    for component in &path[shared..] {
        relative.push(component);
    }
    Some(relative)
}

fn plain_path(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn same_component(left: &std::path::Component<'_>, right: &std::path::Component<'_>) -> bool {
    left == right
        || (cfg!(windows)
            && left
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_roundtrip_keeps_unresolved_signals_and_unknown_fields() {
        let dir = std::env::temp_dir().join(format!("canflow-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dbc")).unwrap();
        let dbc_path = dir.join("dbc").join("demo.dbc");
        std::fs::write(&dbc_path, b"BO_ 1 Demo: 1 ECU\n").unwrap();
        let project_path = dir.join("car.canflow.json");
        let reference = dbc_reference_for(1, &dbc_path, &project_path).unwrap();
        assert_eq!(reference.relative_path.as_deref(), Some("dbc/demo.dbc"));
        let mut signal = SignalReference::new(
            SignalKey {
                channel: 1,
                frame_id: 0x100,
                extended: true,
                name: "保留信号".into(),
            },
            None,
        );
        signal
            .extra
            .insert("color".into(), Value::String("#3ec6e0".into()));
        let mut document = ProjectDocument {
            mappings: vec![reference],
            selected: vec![signal],
            extra: Map::new(),
        };
        document
            .extra
            .insert("note".into(), Value::String("keep me".into()));
        save_project(&project_path, &document).unwrap();
        let loaded = load_project(&project_path).unwrap();
        assert_eq!(loaded.selected.len(), 1);
        assert_eq!(loaded.selected[0].key.name, "保留信号");
        assert_eq!(loaded.selected[0].fingerprint, None);
        assert_eq!(
            loaded.selected[0]
                .extra
                .get("color")
                .and_then(Value::as_str),
            Some("#3ec6e0")
        );
        assert_eq!(
            loaded.extra.get("note").and_then(Value::as_str),
            Some("keep me")
        );
        let resolved = resolve_dbc(&loaded.mappings[0], &project_path).unwrap();
        assert!(resolved.path.unwrap().ends_with("demo.dbc"));
        assert!(!resolved.sha256_differs);
        std::fs::write(&dbc_path, b"changed\n").unwrap();
        let changed = resolve_dbc(&loaded.mappings[0], &project_path).unwrap();
        assert!(changed.sha256_differs);

        let bad = dir.join("bad.canflow.json");
        std::fs::write(&bad, r#"{"schema_version":2,"selected_signals":[]}"#).unwrap();
        let error = load_project(&bad).unwrap_err().to_string();
        assert!(error.contains("不支持"), "{error}");

        let group_path = dir.join("group.canflow-signals.json");
        save_signal_group(
            &group_path,
            &SignalGroup {
                name: "常用".into(),
                signals: loaded.selected.clone(),
                extra: Map::new(),
            },
        )
        .unwrap();
        let group = load_signal_group(&group_path).unwrap();
        assert_eq!(group.signals.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
