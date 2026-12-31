//! 会话内剪贴板。方向以本机为准，双方都允许才传输。
use crate::operations::{pack, unpack};
use serde::{Deserialize, Serialize};

pub const SEND: u8 = 1;
pub const RECEIVE: u8 = 2;
pub const TEXT: u8 = 4;
pub const IMAGE: u8 = 8;
pub const FILES: u8 = 16;
pub const ALL: u8 = 31;
pub const LIMIT: usize = 32 * 1024 * 1024;
pub const MAGIC: &[u8] = b"YC1";

pub fn allows(local: u8, peer: u8, kind: u8) -> bool {
    matches!(kind, TEXT | IMAGE | FILES)
        && local & SEND != 0
        && peer & RECEIVE != 0
        && local & peer & kind != 0
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub enum Header {
    Settings(u8),
    Paste,
    FileResult(bool),
    Part {
        kind: u8,
        offset: usize,
        total: usize,
    },
}
pub fn encode(header: Header, data: &[u8]) -> Option<Vec<u8>> {
    let mut frame = MAGIC.to_vec();
    frame.extend(pack(&header, data)?);
    // 16 字节留给链路探测。
    if frame.len() == 16 || frame.len() > crate::operations::FRAME {
        return None;
    }
    Some(frame)
}
pub fn decode(frame: &[u8]) -> Option<(Header, &[u8])> {
    let (h, d) = unpack::<Header>(frame.strip_prefix(MAGIC)?)?;
    match h {
        Header::Settings(n) if n <= ALL && d.is_empty() => {}
        Header::Paste | Header::FileResult(_) if d.is_empty() => {}
        Header::Part {
            kind,
            offset,
            total,
        } if matches!(kind, TEXT | IMAGE | FILES)
            && total <= LIMIT
            && !d.is_empty()
            && offset.checked_add(d.len())? <= total => {}
        _ => return None,
    }
    Some((h, d))
}

#[derive(Default)]
pub struct Assembly {
    kind: u8,
    total: usize,
    bytes: Vec<u8>,
}
impl Assembly {
    pub fn push(&mut self, kind: u8, offset: usize, total: usize, data: &[u8]) -> Option<Vec<u8>> {
        if offset == 0 {
            *self = Self {
                kind,
                total,
                bytes: Vec::new(),
            }
        }
        if (kind, total, offset) != (self.kind, self.total, self.bytes.len())
            || total > LIMIT
            || data.len() > total - offset
        {
            *self = Self::default();
            return None;
        }
        self.bytes.extend_from_slice(data);
        (self.bytes.len() == total).then(|| std::mem::take(self).bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permissions() {
        for a in 0..=ALL {
            for b in 0..=ALL {
                for k in [TEXT, IMAGE, FILES] {
                    assert_eq!(
                        allows(a, b, k),
                        a & (SEND | k) == SEND | k && b & (RECEIVE | k) == RECEIVE | k
                    );
                }
            }
        }
    }
    #[test]
    fn bounded() {
        for n in 0..=ALL {
            let h = Header::Settings(n);
            let f = encode(h, &[]).unwrap();
            assert_eq!(decode(&f).unwrap().0, Header::Settings(n))
        }
        let mut a = Assembly::default();
        assert_eq!(a.push(TEXT, 0, 3, b"a"), None);
        assert_eq!(a.push(TEXT, 1, 3, b"bc"), Some(b"abc".to_vec()));
        assert_eq!(a.push(TEXT, 1, 3, b"bc"), None);
        for total in [0, LIMIT + 1] {
            assert!(
                decode(
                    &encode(
                        Header::Part {
                            kind: FILES,
                            offset: 0,
                            total
                        },
                        b"x"
                    )
                    .unwrap()
                )
                .is_none()
            )
        }
    }
}
