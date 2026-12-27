//! JSON v1 身份消息的证明格式。只描述载荷，私钥和验证逻辑留在端点与服务端。
use serde::{Deserialize, Serialize};

pub const LOGIN_METHOD: &str = "password-ed25519-v1";
pub const DEVICE_METHOD: &str = "ed25519-v1";
pub const CHALLENGE_PREFIX: &str = "YukiRemote/identity/v1/";
pub const MAX_PASSWORD_BYTES: usize = 512;

/// 公钥和签名使用无填充 Base64URL。只在账号登录时提交密码。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LoginProof {
    pub password: String,
    pub publicKey: String,
    pub signature: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loginProofWireFormat() {
        let sample = r#"{"password":"fixture","publicKey":"key","signature":"sig"}"#;
        let value: LoginProof = serde_json::from_str(sample).unwrap();
        assert_eq!(serde_json::to_string(&value).unwrap(), sample);
        assert!(
            serde_json::from_str::<LoginProof>(&sample.replace("publicKey", "device")).is_err()
        );
    }
}

/// 仅供被控端生成一次性密码。服务端只接收被控端生成的带盐校验值。
#[cfg(feature = "temporary-password")]
pub fn temporaryPassword() -> String {
    use rand::distr::{Alphanumeric, SampleString};
    Alphanumeric.sample_string(&mut rand::rng(), 16)
}

#[cfg(all(test, feature = "temporary-password"))]
#[test]
fn passwordAlphabet() {
    for _ in 0..100 {
        let value = temporaryPassword();
        assert_eq!(value.len(), 16);
        assert!(value.bytes().all(|b| b.is_ascii_alphanumeric()));
    }
}
