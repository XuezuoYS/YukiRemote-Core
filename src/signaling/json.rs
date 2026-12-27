//! 一条传输消息对应一个 JSON 文档。不要记录原始消息或解析器返回的内容。
use super::{Envelope, identity::Identity};
use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
pub const MAX_BYTES: usize = 800 * 1024;
pub const MAX_IDENTITY_BYTES: usize = 40 * 1024;

pub(crate) mod id {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use std::num::NonZeroU128;
    pub fn serialize<S: Serializer>(id: &NonZeroU128, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(&format!("{id:032x}"))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<NonZeroU128, D::Error> {
        let text = String::deserialize(input)?;
        let invalid = || D::Error::custom("invalid identifier");
        if text.len() != 32
            || !text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        u128::from_str_radix(&text, 16)
            .ok()
            .and_then(NonZeroU128::new)
            .ok_or_else(invalid)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Malformed,
    UnsupportedVersion,
    InvalidPayload,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "signaling JSON: {self:?}")
    }
}
impl std::error::Error for Error {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub enum Message {
    Identity(Identity),
    Session(Envelope),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame<T> {
    version: u8,
    body: T,
}

impl Message {
    fn check(&self, size: usize) -> Result<(), Error> {
        let valid = match self {
            Self::Identity(msg) => {
                if size > MAX_IDENTITY_BYTES {
                    return Err(Error::TooLarge);
                }
                msg.valid()
            }
            Self::Session(msg) => msg.valid(),
        };
        if !valid {
            return Err(Error::InvalidPayload);
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        self.check(0)?;
        let bytes = serde_json::to_vec(&Frame {
            version: VERSION,
            body: self,
        })
        .map_err(|_| Error::Malformed)?;
        self.check(bytes.len())?;
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        let frame: Frame<Self> = serde_json::from_slice(bytes).map_err(|_| Error::Malformed)?;
        if frame.version != VERSION {
            return Err(Error::UnsupportedVersion);
        }
        frame.body.check(bytes.len())?;
        Ok(frame.body)
    }
}
