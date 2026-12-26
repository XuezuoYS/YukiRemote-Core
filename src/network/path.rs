use if_addrs::{IfAddr, get_if_addrs};
use std::net::IpAddr;

/// 仅作连接诊断。局域网判断基于当前网卡前缀，不能代替设备身份校验。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Loopback,
    Lan,
    /// 不经过 TURN，未确认同网段。包括路由直连、NAT 以及网卡信息不可用的情况。
    Direct,
    Relay,
}

impl PathKind {
    pub(super) async fn detect(local: IpAddr, remote: IpAddr, hosts: bool, relayed: bool) -> Self {
        if relayed {
            return Self::Relay;
        }
        if !hosts {
            return Self::Direct;
        }
        if local.is_loopback() && remote.is_loopback() {
            return Self::Loopback;
        }
        // 网卡枚举涉及系统调用。网络切换后重新读取，失败时保守归类。
        tokio::task::spawn_blocking(move || {
            let Ok(interfaces) = get_if_addrs() else {
                return Self::Direct;
            };
            if interfaces.iter().any(|nic| nic.ip() == remote) {
                return Self::Direct;
            }
            let mut prefixes = interfaces
                .iter()
                .filter(|nic| nic.ip() == local && nic.is_oper_up() && !nic.is_p2p())
                .map(|nic| match &nic.addr {
                    IfAddr::V4(v4) => v4.prefixlen,
                    IfAddr::V6(v6) => v6.prefixlen,
                });
            if prefixes.any(|prefix| sameSubnet(local, remote, prefix)) {
                Self::Lan
            } else {
                Self::Direct
            }
        })
        .await
        .unwrap_or(Self::Direct)
    }
}

fn sameSubnet(local: IpAddr, remote: IpAddr, prefix: u8) -> bool {
    if prefix == 0
        || local == remote
        || local.is_unspecified()
        || remote.is_unspecified()
        || local.is_loopback()
        || remote.is_loopback()
        || remote.is_multicast()
    {
        return false;
    }
    let shared = match (local, remote) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
        (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
        _ => return false,
    };
    shared >= u32::from(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn checksActiveInterfaceWithoutContactingPeer() {
        let interfaces = get_if_addrs().unwrap();
        for nic in &interfaces {
            if !nic.is_oper_up() || nic.is_p2p() || nic.ip().is_loopback() {
                continue;
            }
            let remote = match &nic.addr {
                IfAddr::V4(ip) if (1..=30).contains(&ip.prefixlen) => {
                    IpAddr::V4((ip.ip.to_bits() ^ 3).into())
                }
                IfAddr::V6(ip) if (1..=126).contains(&ip.prefixlen) => {
                    IpAddr::V6((ip.ip.to_bits() ^ 3).into())
                }
                _ => continue,
            };
            if interfaces.iter().any(|other| other.ip() == remote) {
                continue;
            }
            assert_eq!(
                PathKind::detect(nic.ip(), remote, true, false).await,
                PathKind::Lan
            );
            assert_eq!(
                PathKind::detect(nic.ip(), remote, false, false).await,
                PathKind::Direct
            );
            assert_eq!(
                PathKind::detect(nic.ip(), remote, true, true).await,
                PathKind::Relay
            );
            println!("Verified LAN classification with active interface and synthetic peer");
            return;
        }
        println!("No eligible interface on this machine");
    }
    #[test]
    fn usesActualPrefixInsteadOfPrivateRanges() {
        for (a, b, prefix, expected) in [
            ("192.168.1.10", "192.168.1.140", 24, true),
            ("192.168.1.10", "192.168.1.140", 25, false),
            ("10.1.0.1", "10.2.0.1", 16, false),
            ("2001:db8:1::1", "2001:db8:1::2", 64, true),
            ("2001:db8:1::1", "2001:db8:2::1", 64, false),
            ("10.0.0.1", "fd00::1", 8, false),
            ("10.0.0.1", "10.0.0.2", 0, false),
            ("127.0.0.1", "127.0.0.2", 8, false),
        ] {
            assert_eq!(
                sameSubnet(a.parse().unwrap(), b.parse().unwrap(), prefix),
                expected
            );
        }
    }
}
