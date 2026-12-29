//! 文件与终端使用各自的可靠通道。两字节大端头长、JSON 头、可选的原始数据。
use serde::{Deserialize, Serialize, de::DeserializeOwned};
pub const CHUNK: usize = 12 * 1024;
pub const FRAME: usize = 16 * 1024;
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    List { path: String, offset: usize },
    Stat { path: String },
    Mkdir { path: String },
    Rename { path: String, to: String },
    Remove { path: String },
    Read { path: String, offset: u64 },
    Hash { path: String, length: u64 },
    Prepare { path: String, overwrite: bool },
    Write { offset: u64 },
    Commit { length: u64, hash: String },
    Cancel,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Reply {
    Entries { items: Vec<Entry>, more: bool },
    Info(Entry),
    Resume { offset: u64, hash: String },
    Digest(String),
    Done,
    Data,
    Error(String),
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Terminal {
    Open { cols: u16, rows: u16 },
    Resize { cols: u16, rows: u16 },
    Input,
    Output,
    Close,
    Exit,
}
pub fn pack<T: Serialize>(header: &T, data: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = vec![0, 0];
    serde_json::to_writer(&mut bytes, header).ok()?;
    if data.len() > CHUNK || bytes.len() + data.len() > FRAME {
        return None;
    }
    let len = (bytes.len() - 2) as u16;
    bytes[..2].copy_from_slice(&len.to_be_bytes());
    bytes.extend_from_slice(data);
    Some(bytes)
}
pub fn unpack<T: DeserializeOwned>(bytes: &[u8]) -> Option<(T, &[u8])> {
    if bytes.len() > FRAME {
        return None;
    }
    let len = u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?) as usize;
    let (head, data) = bytes[2..].split_at_checked(len)?;
    if data.len() > CHUNK {
        return None;
    }
    Some((serde_json::from_slice(head).ok()?, data))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded() {
        let data = vec![255; CHUNK];
        let bytes = pack(&Request::Write { offset: 32 }, &data).unwrap();
        assert!(matches!(unpack::<Request>(&bytes),Some((Request::Write{offset:32},d)) if d==data));
        assert!(unpack::<Terminal>(&bytes).is_none());
        assert!(unpack::<Request>(&[255, 255, 0]).is_none());
        assert!(pack(&Terminal::Input, &[0; CHUNK + 1]).is_none());
    }
}
