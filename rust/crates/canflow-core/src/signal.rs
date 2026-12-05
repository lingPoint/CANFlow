/// Identity of one DBC signal on one CAN channel.
///
/// Channel numbers are zero-based, matching python-can and CANFlow 3.1.4.
/// BLF files store the same channel one-based.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SignalKey {
    pub channel: u16,
    pub frame_id: u32,
    pub extended: bool,
    pub name: String,
}

impl SignalKey {
    pub fn label(&self) -> String {
        let kind = if self.extended { "EXT" } else { "STD" };
        format!(
            "CH{} · {} 0x{:X} · {}",
            self.channel, kind, self.frame_id, self.name
        )
    }

    /// Storage identity used by the SQLite sample table and by Python 3.1.4.
    pub fn storage_key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.channel,
            self.frame_id,
            u8::from(self.extended),
            self.name
        )
    }
}
