//! BLF reading and a container time index.
//!
//! Frame decode goes through `autors-blf`. The container index is CANFlow's:
//! each top-level LOG_CONTAINER is remembered by file offset and capture-time
//! span so a later viewport read can skip containers that cannot overlap.
//! Objects split across containers make the index incomplete; the sequential
//! read stays authoritative, the same rule as the Python 3.1.4 index.

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

use autors_blf::file::BlfFile;
use autors_blf::objects::{
    AppId, BlfObject, CanFdManaged, CanFdMessage, CanFlags, CanMessage, CanMessage2, Header, LObj,
    ObjBase, ObjectFlags, ObjectType, Time,
};
use autors_blf::stream::BlfWriter;
use flate2::read::ZlibDecoder;

use crate::error::{display_error, Error, Result};
use crate::timeutil::systemtime_to_unix;

const CAN_MSG_EXT: u32 = 0x8000_0000;
const CAN_ID_MASK: u32 = 0x1FFF_FFFF;
const LOG_CONTAINER_HEADER: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct RecordedFrame {
    pub timestamp: f64,
    /// Zero-based channel, matching python-can / CANFlow 3.1.4.
    pub channel: u16,
    pub id: u32,
    pub extended: bool,
    pub fd: bool,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct FrameDraft {
    /// Nanoseconds after the file's header start time. Written with the 1 ns flag.
    pub offset_ns: u64,
    /// Zero-based channel.
    pub channel: u16,
    pub id: u32,
    pub extended: bool,
    pub fd: bool,
    pub remote: bool,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerEntry {
    pub start: u64,
    pub end: u64,
    pub low: f64,
    pub high: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerIndex {
    pub file_len: u64,
    /// False when a container could not be decoded on its own.
    pub reliable: bool,
    pub entries: Vec<ContainerEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IndexedRead {
    Frames(Vec<RecordedFrame>),
    /// Sequential [`read_frames`] should be used instead.
    Incomplete,
}

pub fn read_frames(path: &Path) -> Result<Vec<RecordedFrame>> {
    let file = BlfFile::open(path).map_err(display_error)?;
    Ok(frames_from_file(&file))
}

pub fn index_containers(path: &Path) -> Result<ContainerIndex> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 8 || &bytes[0..4] != b"LOGG" {
        return Err(Error::message(format!("{}: 不是 BLF 文件", path.display())));
    }
    let header = read_header(&bytes)?;
    let origin = header_origin(&header);
    let header_size = header.header_size as usize;
    let mut offset = header_size;
    let mut entries = Vec::new();
    let mut reliable = true;
    while offset < bytes.len() {
        if bytes[offset..].iter().all(|byte| *byte == 0) {
            break;
        }
        if offset + 16 > bytes.len() {
            reliable = false;
            break;
        }
        let base = match ObjBase::parse(&bytes[offset..], offset as u64) {
            Ok(base) => base,
            Err(_) => {
                reliable = false;
                break;
            }
        };
        if base.signature != *b"LOBJ" {
            reliable = false;
            break;
        }
        let size = base.object_size as usize;
        if size < 16 || offset + size > bytes.len() {
            reliable = false;
            break;
        }
        let object = &bytes[offset..offset + size];
        let header = LObj::parse(object, offset as u64).map_err(display_error)?;
        let end = offset + size + header.padding() as usize;
        if end > bytes.len() {
            reliable = false;
            break;
        }
        if base.object_type() == Some(ObjectType::LogContainer) {
            match container_frames(object, origin) {
                Ok(frames) => {
                    if let Some((low, high)) = span_of(&frames) {
                        entries.push(ContainerEntry {
                            start: offset as u64,
                            end: end as u64,
                            low,
                            high,
                        });
                    }
                }
                Err(_) => {
                    reliable = false;
                }
            }
        }
        offset = end;
    }
    Ok(ContainerIndex {
        file_len: bytes.len() as u64,
        reliable,
        entries,
    })
}

impl ContainerIndex {
    pub fn overlapping(&self, start: f64, end: f64) -> impl Iterator<Item = &ContainerEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.low <= end && entry.high >= start)
    }

    /// Decode only containers whose time span meets `[start, end]`.
    pub fn read_range(&self, path: &Path, start: f64, end: f64) -> Result<IndexedRead> {
        let meta = std::fs::metadata(path)?;
        if meta.len() != self.file_len || !self.reliable {
            return Ok(IndexedRead::Incomplete);
        }
        let bytes = std::fs::read(path)?;
        let header = read_header(&bytes)?;
        let origin = header_origin(&header);
        let mut frames = Vec::new();
        for entry in self.overlapping(start, end) {
            let start_at = entry.start as usize;
            let object_end = entry.end as usize;
            if object_end > bytes.len() || start_at >= bytes.len() {
                return Ok(IndexedRead::Incomplete);
            }
            let object_size = u32::from_le_bytes(
                bytes[start_at + 8..start_at + 12]
                    .try_into()
                    .map_err(|_| Error::message("BLF 对象长度无效"))?,
            ) as usize;
            let object_end = start_at + object_size;
            if object_end > bytes.len() {
                return Ok(IndexedRead::Incomplete);
            }
            let chunk = container_frames(&bytes[start_at..object_end], origin)
                .map_err(|_| Error::message("容器索引无法独立解码"))?;
            frames.extend(
                chunk
                    .into_iter()
                    .filter(|frame| frame.timestamp >= start && frame.timestamp <= end),
            );
        }
        frames.sort_by(|left, right| {
            left.timestamp
                .total_cmp(&right.timestamp)
                .then(left.id.cmp(&right.id))
                .then(left.channel.cmp(&right.channel))
        });
        Ok(IndexedRead::Frames(frames))
    }
}

/// Write a finished offline BLF. This does not record a live bus.
pub fn write_log_file(
    path: &Path,
    start: crate::timeutil::CivilTime,
    frames: &[FrameDraft],
    compressed: bool,
    container_limit: Option<usize>,
) -> Result<()> {
    let mut header = Header::new(compressed, AppId::CANOE, 1, 0, 7);
    header.start = Time {
        year: start.year as u16,
        month: start.month as u16,
        day_of_week: 0,
        day: start.day as u16,
        hour: start.hour as u16,
        minute: start.minute as u16,
        second: start.second as u16,
        milliseconds: start.millis as u16,
    };
    header.end = header.start;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut writer =
        BlfWriter::new(BufWriter::new(File::create(path)?), header).map_err(display_error)?;
    if let Some(limit) = container_limit {
        writer.set_container_size(limit).map_err(display_error)?;
    }
    for frame in frames {
        writer
            .write_object(&draft_object(frame))
            .map_err(display_error)?;
    }
    writer.finish().map_err(display_error)?.flush()?;
    Ok(())
}

fn draft_object(frame: &FrameDraft) -> BlfObject {
    let id = if frame.extended {
        frame.id | CAN_MSG_EXT
    } else {
        frame.id & CAN_ID_MASK
    };
    let channel = frame.channel.saturating_add(1);
    if frame.fd {
        let mut message = CanFdMessage::new(
            ObjectFlags::TIME_ONE_NANS,
            frame.offset_ns,
            channel,
            id,
            &frame.data,
            false,
            true,
            false,
        );
        if frame.remote {
            message.flags = CanFlags::RTR;
        }
        BlfObject::CanFdMessage(message)
    } else {
        let mut message = CanMessage::new(
            ObjectFlags::TIME_ONE_NANS,
            frame.offset_ns,
            channel,
            id,
            &frame.data,
            false,
        );
        if frame.remote {
            message.flags = CanFlags::RTR;
        }
        BlfObject::CanMessage(message)
    }
}

fn frames_from_file(file: &BlfFile) -> Vec<RecordedFrame> {
    let origin = header_origin(&file.header);
    let mut frames = Vec::new();
    for object in &file.objects {
        if let Some(frame) = frame_from_object(object, origin) {
            frames.push(frame);
        }
    }
    frames
}

fn frame_from_object(object: &BlfObject, origin: f64) -> Option<RecordedFrame> {
    match object {
        BlfObject::CanMessage(message) => classic_frame(
            &message.header,
            message.channel,
            message.flags,
            message.dlc,
            message.id,
            &message.data,
            false,
            origin,
        ),
        BlfObject::CanMessage2(message) => classic_frame(
            &message.header,
            message.channel,
            message.flags,
            message.dlc,
            message.id,
            &message.data,
            false,
            origin,
        ),
        BlfObject::CanFdMessage(message) => {
            if message.flags.0 & CanFlags::RTR.0 != 0 {
                return None;
            }
            let length = usize::from(message.valid_data_bytes).min(message.data.len());
            Some(RecordedFrame {
                timestamp: absolute_time(&message.header, origin),
                channel: zero_based(message.channel),
                id: message.id & CAN_ID_MASK,
                extended: message.id & CAN_MSG_EXT != 0,
                fd: true,
                data: message.data[..length].to_vec(),
            })
        }
        BlfObject::CanFdMessage64(message) => managed_frame(message, origin),
        _ => None,
    }
}

fn classic_frame(
    header: &LObj,
    channel: u16,
    flags: CanFlags,
    dlc: u8,
    id: u32,
    data: &[u8],
    fd: bool,
    origin: f64,
) -> Option<RecordedFrame> {
    if flags.0 & CanFlags::RTR.0 != 0 {
        return None;
    }
    let length = usize::from(dlc).min(data.len()).min(8);
    Some(RecordedFrame {
        timestamp: absolute_time(header, origin),
        channel: zero_based(channel),
        id: id & CAN_ID_MASK,
        extended: id & CAN_MSG_EXT != 0,
        fd,
        data: data[..length].to_vec(),
    })
}

fn managed_frame(message: &CanFdManaged, origin: f64) -> Option<RecordedFrame> {
    if message.fd_flags.0 & 0x10 != 0 {
        return None;
    }
    Some(RecordedFrame {
        timestamp: absolute_time(&message.header, origin),
        channel: zero_based(u16::from(message.channel)),
        id: message.id & CAN_ID_MASK,
        extended: message.id & CAN_MSG_EXT != 0,
        fd: true,
        data: message.data.clone(),
    })
}

fn container_frames(object: &[u8], origin: f64) -> Result<Vec<RecordedFrame>> {
    let inflated = inflate_container(object)?;
    let mut offset = 0;
    let mut frames = Vec::new();
    while offset < inflated.len() {
        if inflated[offset..].iter().all(|byte| *byte == 0) {
            break;
        }
        if offset + 16 > inflated.len() {
            return Err(Error::message("BLF 容器末尾的对象不完整"));
        }
        let base = ObjBase::parse(&inflated[offset..], offset as u64).map_err(display_error)?;
        if base.signature != *b"LOBJ" {
            return Err(Error::message("BLF 容器内对象签名无效"));
        }
        let size = base.object_size as usize;
        if size < 16 || offset + size > inflated.len() {
            return Err(Error::message("BLF 容器内对象被截断"));
        }
        let bytes = &inflated[offset..offset + size];
        let header = LObj::parse(bytes, offset as u64).map_err(display_error)?;
        match base.object_type() {
            Some(ObjectType::CanMessage) => {
                let message = CanMessage::parse(bytes, 0).map_err(display_error)?;
                if let Some(frame) = classic_frame(
                    &message.header,
                    message.channel,
                    message.flags,
                    message.dlc,
                    message.id,
                    &message.data,
                    false,
                    origin,
                ) {
                    frames.push(frame);
                }
            }
            Some(ObjectType::CanMessage2) => {
                let message = CanMessage2::parse(bytes, 0).map_err(display_error)?;
                if let Some(frame) = classic_frame(
                    &message.header,
                    message.channel,
                    message.flags,
                    message.dlc,
                    message.id,
                    &message.data,
                    false,
                    origin,
                ) {
                    frames.push(frame);
                }
            }
            Some(ObjectType::CanFdMessage) => {
                let message = CanFdMessage::parse(bytes, 0).map_err(display_error)?;
                if let Some(frame) = frame_from_object(&BlfObject::CanFdMessage(message), origin) {
                    frames.push(frame);
                }
            }
            Some(ObjectType::CanFdMessage64) => {
                let message = CanFdManaged::parse(bytes, 0).map_err(display_error)?;
                if let Some(frame) = managed_frame(&message, origin) {
                    frames.push(frame);
                }
            }
            _ => {}
        }
        offset += size + header.padding() as usize;
    }
    Ok(frames)
}

fn inflate_container(object: &[u8]) -> Result<Vec<u8>> {
    if object.len() < LOG_CONTAINER_HEADER {
        return Err(Error::message("LOG_CONTAINER 短于固定头"));
    }
    let method = u16::from_le_bytes([object[16], object[17]]);
    let declared = u32::from_le_bytes(object[24..28].try_into().unwrap()) as usize;
    let payload = &object[LOG_CONTAINER_HEADER..];
    match method {
        0 => Ok(payload.to_vec()),
        2 => {
            let mut decoder = ZlibDecoder::new(payload);
            let mut output = Vec::new();
            decoder.read_to_end(&mut output)?;
            if declared != 0 && output.len() != declared {
                return Err(Error::message(format!(
                    "LOG_CONTAINER 声明 {declared} 字节，解压得到 {} 字节",
                    output.len()
                )));
            }
            Ok(output)
        }
        other => Err(Error::message(format!(
            "不支持的 LOG_CONTAINER 压缩方式 {other}"
        ))),
    }
}

fn read_header(bytes: &[u8]) -> Result<Header> {
    if bytes.len() < 8 {
        return Err(Error::message("BLF 文件过短"));
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if size > bytes.len() {
        return Err(Error::message("BLF 文件头超出文件长度"));
    }
    Header::parse(&bytes[..size], 0).map_err(display_error)
}

fn header_origin(header: &Header) -> f64 {
    let time = &header.start;
    systemtime_to_unix(
        i32::from(time.year),
        u32::from(time.month),
        u32::from(time.day),
        u32::from(time.hour),
        u32::from(time.minute),
        u32::from(time.second),
        u32::from(time.milliseconds),
    )
}

fn absolute_time(header: &LObj, origin: f64) -> f64 {
    // python-can: flags == 1 selects 10 µs ticks; every other flag value is 1 ns.
    let factor = if header.object_flags.0 == 1 {
        1e-5
    } else {
        1e-9
    };
    origin + header.timestamp as f64 * factor
}

fn zero_based(channel: u16) -> u16 {
    channel.saturating_sub(1)
}

fn span_of(frames: &[RecordedFrame]) -> Option<(f64, f64)> {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for frame in frames {
        low = low.min(frame.timestamp);
        high = high.max(frame.timestamp);
    }
    if low.is_finite() && high.is_finite() {
        Some((low, high))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::CivilTime;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("canflow-blf-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("sample.blf")
    }

    fn start() -> CivilTime {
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
    fn reads_classic_extended_fd_and_skips_remote() {
        let path = temp_path("frames");
        let origin = systemtime_to_unix(2026, 11, 9, 0, 0, 0, 0);
        write_log_file(
            &path,
            start(),
            &[
                FrameDraft {
                    offset_ns: 1_000_000_000,
                    channel: 0,
                    id: 0x123,
                    extended: false,
                    fd: false,
                    remote: false,
                    data: vec![0x11, 0x22],
                },
                FrameDraft {
                    offset_ns: 2_000_000_000,
                    channel: 1,
                    id: 0x18FF50E5,
                    extended: true,
                    fd: false,
                    remote: true,
                    data: vec![0x01],
                },
                FrameDraft {
                    offset_ns: 3_000_000_000,
                    channel: 0,
                    id: 0x321,
                    extended: false,
                    fd: true,
                    remote: false,
                    data: vec![0xAA, 0xBB, 0xCC, 0xDD],
                },
            ],
            true,
            None,
        )
        .unwrap();
        let frames = read_frames(&path).unwrap();
        assert_eq!(frames.len(), 2);
        assert!((frames[0].timestamp - (origin + 1.0)).abs() < 1e-6);
        assert_eq!(frames[0].channel, 0);
        assert_eq!(frames[0].id, 0x123);
        assert!(!frames[0].extended);
        assert_eq!(frames[0].data, vec![0x11, 0x22]);
        assert!(frames[1].fd);
        assert_eq!(frames[1].data, vec![0xAA, 0xBB, 0xCC, 0xDD]);
        assert!((frames[1].timestamp - (origin + 3.0)).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn container_index_matches_a_filtered_full_read() {
        let path = temp_path("index");
        let drafts: Vec<FrameDraft> = (0..6)
            .map(|index| FrameDraft {
                offset_ns: (index + 1) * 1_000_000_000,
                channel: 0,
                id: 0x10 + index as u32,
                extended: false,
                fd: false,
                remote: false,
                data: vec![index as u8],
            })
            .collect();
        write_log_file(&path, start(), &drafts, true, Some(80)).unwrap();
        let index = index_containers(&path).unwrap();
        assert!(index.reliable, "index was not reliable");
        assert!(
            index.entries.len() >= 2,
            "expected multiple containers, got {}",
            index.entries.len()
        );
        let full = read_frames(&path).unwrap();
        let mid = full[2].timestamp;
        let indexed = index.read_range(&path, mid, mid).unwrap();
        let IndexedRead::Frames(got) = indexed else {
            panic!("range read was incomplete");
        };
        let expect: Vec<_> = full
            .iter()
            .filter(|frame| frame.timestamp >= mid && frame.timestamp <= mid)
            .cloned()
            .collect();
        assert_eq!(got, expect);
        assert_eq!(got.len(), 1);
        assert!(got.len() < full.len());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
