//! BLF reading and a container time index.
//!
//! Frame decode goes through `autors-blf`. The container index is CANFlow's:
//! each top-level LOG_CONTAINER is remembered by file offset and capture-time
//! span so a later viewport read can skip containers that cannot overlap.
//! Objects split across containers make the index incomplete; the sequential
//! read stays authoritative, the same rule as the Python 3.1.4 index.
//! Building the index and reading a time range seek to each container; they do
//! not keep the whole file in memory. A reused index is valid only while the
//! file's length, inode, and timestamps still match.
//!
//! Import keeps the sequential read: [`read_signed_frames`] returns every
//! CAN/CAN FD frame together with the file signature taken around that one
//! open. A later length or mtime change means the cached frames are stale.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

/// Identity of the BLF the index was built from.
///
/// Length alone is not enough: a same-sized rewrite would keep stale time
/// spans. This matches the Python 3.1.4 check of size, mtime, ctime, and inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSignature {
    pub len: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
    pub inode: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerIndex {
    pub signature: FileSignature,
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

/// Frames from one sequential open, plus the signature of that file.
#[derive(Clone, Debug, PartialEq)]
pub struct SignedFrames {
    pub signature: FileSignature,
    pub frames: Vec<RecordedFrame>,
}

pub fn read_frames(path: &Path) -> Result<Vec<RecordedFrame>> {
    Ok(read_signed_frames(path)?.frames)
}

/// Sequential authoritative read used at import.
///
/// The file is opened once. The signature is captured before and after that
/// open so a rewrite during the read is rejected.
pub fn read_signed_frames(path: &Path) -> Result<SignedFrames> {
    let stop = AtomicBool::new(false);
    let bytes = AtomicU64::new(0);
    read_signed_frames_controlled(path, &stop, &bytes)
}

/// Same sequential read as [`read_signed_frames`], with cancel and byte progress.
///
/// `bytes` counts bytes pulled from this file. `stop` is checked on each read
/// and while frames are collected. A set flag returns [`import_cancelled`].
pub fn read_signed_frames_controlled(
    path: &Path,
    stop: &AtomicBool,
    bytes: &AtomicU64,
) -> Result<SignedFrames> {
    check_import_stop(stop)?;
    let before = file_signature(path)?;
    let file = File::open(path)?;
    let reader = BufReader::new(ProgressReader {
        inner: file,
        stop,
        bytes,
    });
    let parsed = BlfFile::parse_reader(reader).map_err(|err| {
        if stop.load(Ordering::Relaxed) {
            import_cancelled()
        } else {
            display_error(err)
        }
    })?;
    check_import_stop(stop)?;
    let frames = frames_from_file_controlled(&parsed, stop)?;
    let after = file_signature(path)?;
    if before != after {
        return Err(Error::message(format!(
            "{}: 读取过程中文件已变化",
            path.display()
        )));
    }
    Ok(SignedFrames {
        signature: after,
        frames,
    })
}

/// Error returned when an import stops because [`AtomicBool`] was set.
pub fn import_cancelled() -> Error {
    Error::message("导入已取消")
}

pub fn is_import_cancelled(err: &Error) -> bool {
    err.to_string() == "导入已取消"
}

fn check_import_stop(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(import_cancelled())
    } else {
        Ok(())
    }
}

struct ProgressReader<'a, R> {
    inner: R,
    stop: &'a AtomicBool,
    bytes: &'a AtomicU64,
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "导入已取消"));
        }
        let read = self.inner.read(buf)?;
        if read > 0 {
            self.bytes.fetch_add(read as u64, Ordering::Relaxed);
        }
        Ok(read)
    }
}

/// Identity of `path` now: length, timestamps, and inode where the OS has one.
pub fn file_signature(path: &Path) -> Result<FileSignature> {
    file_signature_inner(path)
}

/// Cached frames stay valid while the file signature still matches.
///
/// Length or mtime change is enough to drop the cache. On Unix the same
/// check also sees ctime and inode, so a same-sized rewrite that restores
/// mtime still requires re-import. A missing file, or any other metadata
/// error, is treated as a change.
pub fn signature_still_current(path: &Path, cached: FileSignature) -> bool {
    match file_signature(path) {
        Ok(now) => now == cached,
        Err(_) => false,
    }
}

/// Keep only the last `limit` frames across `paths`, in file order.
///
/// The raw-frame panel shows that tail. Holding every frame first would grow
/// with the whole capture.
pub fn read_frame_tail(paths: &[std::path::PathBuf], limit: usize) -> Result<Vec<RecordedFrame>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut tail = std::collections::VecDeque::with_capacity(limit);
    for path in paths {
        let file = BlfFile::open(path).map_err(display_error)?;
        let origin = header_origin(&file.header);
        for object in &file.objects {
            let Some(frame) = frame_from_object(object, origin) else {
                continue;
            };
            if tail.len() == limit {
                tail.pop_front();
            }
            tail.push_back(frame);
        }
    }
    let mut frames: Vec<RecordedFrame> = tail.into();
    frames.sort_by(|left, right| left.timestamp.total_cmp(&right.timestamp));
    Ok(frames)
}

pub fn index_containers(path: &Path) -> Result<ContainerIndex> {
    let signature = file_signature(path)?;
    let mut file = File::open(path)?;
    let (origin, header_size) = read_file_origin(&mut file)?;
    let mut offset = header_size;
    let mut entries = Vec::new();
    let mut reliable = true;
    while offset + 16 <= signature.len {
        let mut base_buf = [0u8; 16];
        if read_exact_at(&mut file, offset, &mut base_buf).is_err() {
            reliable = false;
            break;
        }
        if base_buf.iter().all(|byte| *byte == 0) {
            break;
        }
        let base = match ObjBase::parse(&base_buf, offset) {
            Ok(base) if base.signature == *b"LOBJ" => base,
            _ => {
                reliable = false;
                break;
            }
        };
        let size = u64::from(base.object_size);
        let header_len = u64::from(base.header_size);
        if size < 16 || header_len < 16 || header_len > size || offset + size > signature.len {
            reliable = false;
            break;
        }
        let mut header_buf = vec![0u8; header_len as usize];
        if read_exact_at(&mut file, offset, &mut header_buf).is_err() {
            reliable = false;
            break;
        }
        let object_header = match LObj::parse(&header_buf, offset) {
            Ok(header) => header,
            Err(_) => {
                reliable = false;
                break;
            }
        };
        let end = offset + size + u64::from(object_header.padding());
        if end > signature.len {
            reliable = false;
            break;
        }
        if base.object_type() == Some(ObjectType::LogContainer) {
            let mut object = vec![0u8; size as usize];
            if read_exact_at(&mut file, offset, &mut object).is_err() {
                reliable = false;
                break;
            }
            match container_frames(&object, origin) {
                Ok(frames) => {
                    if let Some((low, high)) = span_of(&frames) {
                        entries.push(ContainerEntry {
                            start: offset,
                            end,
                            low,
                            high,
                        });
                    }
                }
                Err(_) => reliable = false,
            }
        }
        offset = end;
    }
    Ok(ContainerIndex {
        signature,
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
    ///
    /// Each selected object is read from its file offset. A changed file, even
    /// one with the same length, returns [`IndexedRead::Incomplete`].
    pub fn read_range(&self, path: &Path, start: f64, end: f64) -> Result<IndexedRead> {
        let signature = match file_signature(path) {
            Ok(signature) => signature,
            Err(_) => return Ok(IndexedRead::Incomplete),
        };
        if signature != self.signature || !self.reliable {
            return Ok(IndexedRead::Incomplete);
        }
        let mut file = File::open(path)?;
        let (origin, _) = match read_file_origin(&mut file) {
            Ok(origin) => origin,
            Err(_) => return Ok(IndexedRead::Incomplete),
        };
        let mut frames = Vec::new();
        for entry in self.overlapping(start, end) {
            if entry.start + 12 > signature.len || entry.end > signature.len {
                return Ok(IndexedRead::Incomplete);
            }
            let mut size_buf = [0u8; 4];
            if read_exact_at(&mut file, entry.start + 8, &mut size_buf).is_err() {
                return Ok(IndexedRead::Incomplete);
            }
            let object_size = u64::from(u32::from_le_bytes(size_buf));
            if object_size < 16 || entry.start + object_size > signature.len {
                return Ok(IndexedRead::Incomplete);
            }
            let mut object = vec![0u8; object_size as usize];
            if read_exact_at(&mut file, entry.start, &mut object).is_err() {
                return Ok(IndexedRead::Incomplete);
            }
            let chunk = match container_frames(&object, origin) {
                Ok(chunk) => chunk,
                Err(_) => return Ok(IndexedRead::Incomplete),
            };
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

fn frames_from_file_controlled(file: &BlfFile, stop: &AtomicBool) -> Result<Vec<RecordedFrame>> {
    let origin = header_origin(&file.header);
    let mut frames = Vec::new();
    for (index, object) in file.objects.iter().enumerate() {
        if index % 1024 == 0 {
            check_import_stop(stop)?;
        }
        if let Some(frame) = frame_from_object(object, origin) {
            frames.push(frame);
        }
    }
    Ok(frames)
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

fn file_signature_inner(path: &Path) -> Result<FileSignature> {
    let meta = std::fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        return Ok(FileSignature {
            len: meta.len(),
            mtime_ns: unix_ns(meta.mtime(), meta.mtime_nsec()),
            ctime_ns: unix_ns(meta.ctime(), meta.ctime_nsec()),
            inode: meta.ino(),
        });
    }
    #[cfg(not(unix))]
    {
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos() as i128)
            .unwrap_or(0);
        Ok(FileSignature {
            len: meta.len(),
            mtime_ns: modified,
            ctime_ns: modified,
            inode: 0,
        })
    }
}

fn unix_ns(seconds: i64, nanos: i64) -> i128 {
    seconds as i128 * 1_000_000_000 + i128::from(nanos)
}

fn read_exact_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buf)?;
    Ok(())
}

fn read_file_origin(file: &mut File) -> Result<(f64, u64)> {
    let mut prefix = [0u8; 8];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut prefix)?;
    if &prefix[..4] != b"LOGG" {
        return Err(Error::message("不是 BLF 文件"));
    }
    let header_size = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
    if !(72..=1_048_576).contains(&header_size) {
        return Err(Error::message("BLF 文件头长度无效"));
    }
    let mut header_bytes = vec![0u8; header_size];
    header_bytes[..8].copy_from_slice(&prefix);
    file.read_exact(&mut header_bytes[8..])?;
    let header = read_header(&header_bytes)?;
    Ok((header_origin(&header), header_size as u64))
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
    fn frame_tail_keeps_only_the_last_frames() {
        let path = temp_path("tail");
        let drafts: Vec<FrameDraft> = (0..5)
            .map(|index| FrameDraft {
                offset_ns: (index + 1) * 1_000_000_000,
                channel: 0,
                id: 0x20 + index as u32,
                extended: false,
                fd: false,
                remote: false,
                data: vec![index as u8],
            })
            .collect();
        write_log_file(&path, start(), &drafts, false, None).unwrap();
        let tail = read_frame_tail(&[path.clone()], 2).unwrap();
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].id, 0x23);
        assert_eq!(tail[1].id, 0x24);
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

    #[test]
    fn same_length_rewrite_invalidates_the_index() {
        let path = temp_path("rewrite");
        write_log_file(
            &path,
            start(),
            &[FrameDraft {
                offset_ns: 1_000_000_000,
                channel: 0,
                id: 0x10,
                extended: false,
                fd: false,
                remote: false,
                data: vec![1, 2, 3, 4],
            }],
            false,
            None,
        )
        .unwrap();
        let index = index_containers(&path).unwrap();
        assert!(index.reliable);
        let mut bytes = std::fs::read(&path).unwrap();
        let flip = bytes.len() / 2;
        bytes[flip] ^= 0x5a;
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), index.signature.len);
        assert_ne!(file_signature(&path).unwrap(), index.signature);
        assert!(matches!(
            index.read_range(&path, 0.0, f64::MAX).unwrap(),
            IndexedRead::Incomplete
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn signed_read_matches_frames_and_invalidates_on_rewrite() {
        let path = temp_path("signed");
        write_log_file(
            &path,
            start(),
            &[FrameDraft {
                offset_ns: 1_000_000_000,
                channel: 0,
                id: 0x10,
                extended: false,
                fd: false,
                remote: false,
                data: vec![1, 2, 3, 4],
            }],
            false,
            None,
        )
        .unwrap();
        let signed = read_signed_frames(&path).unwrap();
        assert_eq!(signed.frames, read_frames(&path).unwrap());
        assert_eq!(signed.signature, file_signature(&path).unwrap());
        assert!(signature_still_current(&path, signed.signature));
        let mut bytes = std::fs::read(&path).unwrap();
        let flip = bytes.len() / 2;
        bytes[flip] ^= 0x5a;
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, &bytes).unwrap();
        assert!(!signature_still_current(&path, signed.signature));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn controlled_read_reports_bytes_and_honors_cancel() {
        let path = temp_path("progress");
        write_log_file(
            &path,
            start(),
            &[FrameDraft {
                offset_ns: 1_000_000_000,
                channel: 0,
                id: 0x10,
                extended: false,
                fd: false,
                remote: false,
                data: vec![1, 2, 3, 4],
            }],
            false,
            None,
        )
        .unwrap();
        let stop = AtomicBool::new(false);
        let bytes = AtomicU64::new(0);
        let signed = read_signed_frames_controlled(&path, &stop, &bytes).unwrap();
        assert_eq!(signed.frames, read_frames(&path).unwrap());
        assert!(bytes.load(Ordering::Relaxed) > 0);

        stop.store(true, Ordering::Relaxed);
        let err = read_signed_frames_controlled(&path, &stop, &bytes).unwrap_err();
        assert!(is_import_cancelled(&err), "{err}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
