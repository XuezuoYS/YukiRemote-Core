#![cfg(feature = "network")]

use std::{net::IpAddr, time::Duration};
use tokio::time::timeout;
use yuki_remote_core::network::*;

fn loopback(ip: IpAddr) -> NetworkConfig {
    NetworkConfig {
        bind: vec![(ip, 0).into()],
        timeout: Duration::from_secs(5),
        ..Default::default()
    }
}

async fn pair(config: NetworkConfig) -> (Connection, Connection) {
    let (caller, offer) = config.clone().offer().await.unwrap();
    let (callee, answer) = config.answer(offer).await.unwrap();
    tokio::try_join!(caller.connect(answer), callee.connect()).unwrap()
}

async fn roundTrip(ip: IpAddr) {
    let (a, b) = pair(loopback(ip)).await;
    let path = a.selectedPath().await.unwrap().unwrap();
    assert_eq!(path.local.ip(), ip);
    assert_eq!(path.remote.ip(), ip);
    assert!(path.protocol.eq_ignore_ascii_case("udp"));
    assert!(!path.relayed);
    assert_eq!(path.remote, b.selectedPath().await.unwrap().unwrap().local);
    assert!(matches!(a.send(&[]).await, Err(NetworkError::InvalidSize)));
    assert!(matches!(
        a.send(&vec![0; MAX_MESSAGE + 1]).await,
        Err(NetworkError::InvalidSize)
    ));
    for n in 0u32..32 {
        a.send(&n.to_be_bytes()).await.unwrap();
    }
    for n in 0u32..32 {
        assert_eq!(b.receive().await.unwrap(), n.to_be_bytes());
    }
    let data = vec![0xab; MAX_MESSAGE];
    b.send(&data).await.unwrap();
    assert_eq!(a.receive().await.unwrap(), data);
    let (received, closed) = tokio::join!(a.receive(), a.close());
    closed.unwrap();
    assert!(matches!(received, Err(NetworkError::Disconnected)));
    assert!(matches!(
        a.send(b"stale").await,
        Err(NetworkError::Disconnected)
    ));
    a.close().await.unwrap();
    assert!(matches!(b.receive().await, Err(NetworkError::Disconnected)));
    b.close().await.unwrap();
}

#[tokio::test]
async fn ipv4RoundTrip() {
    timeout(Duration::from_secs(12), roundTrip([127, 0, 0, 1].into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn ipv6RoundTrip() {
    timeout(
        Duration::from_secs(12),
        roundTrip(std::net::Ipv6Addr::LOCALHOST.into()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn noAnswerTimesOut() {
    let config = loopback([127, 0, 0, 1].into());
    let (_caller, offer) = config.clone().offer().await.unwrap();
    let short = NetworkConfig {
        timeout: Duration::from_millis(500),
        ..config
    };
    let (callee, _answer) = short.answer(offer).await.unwrap();
    assert!(matches!(
        callee.connect().await,
        Err(NetworkError::Timeout("connect"))
    ));
}

#[tokio::test]
async fn rejectsInvalidSignalingAndRelayWithoutTurn() {
    let mut config = loopback([127, 0, 0, 1].into());
    assert!(matches!(
        config.clone().answer(Offer("not SDP".into())).await,
        Err(NetworkError::InvalidDescription)
    ));
    config.relayOnly = true;
    assert!(matches!(
        config.offer().await,
        Err(NetworkError::InvalidConfig)
    ));
}

#[tokio::test]
async fn turnRequiresCredentialsAndTlsTrust() {
    for (url, credential) in [
        ("turn:127.0.0.1:3478", ""),
        ("turns:127.0.0.1:5349?transport=tcp", "password"),
    ] {
        let mut config = loopback([127, 0, 0, 1].into());
        config.servers.push(IceServer {
            urls: vec![url.into()],
            username: "test".into(),
            credential: credential.into(),
        });
        assert!(matches!(
            config.offer().await,
            Err(NetworkError::InvalidConfig)
        ));
    }
}

#[tokio::test]
async fn freshConnectionAfterPeerCloses() {
    timeout(Duration::from_secs(12), async {
        let config = loopback([127, 0, 0, 1].into());
        let (first, old) = pair(config.clone()).await;
        first.close().await.unwrap();
        assert!(matches!(
            old.receive().await,
            Err(NetworkError::Disconnected)
        ));
        let (second, active) = pair(config).await;
        assert!(matches!(
            old.send(b"stale").await,
            Err(NetworkError::Disconnected)
        ));
        second.send(b"new").await.unwrap();
        assert_eq!(active.receive().await.unwrap(), b"new");
        tokio::try_join!(second.close(), active.close()).unwrap();
    })
    .await
    .unwrap();
}
