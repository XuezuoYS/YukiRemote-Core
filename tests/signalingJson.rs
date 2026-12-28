#![cfg(feature = "json")]
use std::num::{NonZeroU64, NonZeroU128};
use yuki_remote_core::{
    session::{DeviceId, SessionId},
    signaling::{
        Envelope, MAX_SDP, Offer, Signal,
        json::{Error, MAX_BYTES, Message},
    },
};

const LOGIN: &str = r#"{"version":1,"body":{"identity":{"request":{"id":"00000000000000000000000000000001","action":{"login":{"account":"alice","device":"ffffffffffffffffffffffffffffffff"}}}}}}"#;

#[test]
fn wireCompatibility() {
    let msg = Message::decode(LOGIN.as_bytes()).unwrap();
    assert_eq!(msg.encode().unwrap(), LOGIN.as_bytes());
    for bad in [
        LOGIN.replace("alice", " "),
        LOGIN.replace("0001", "0000"),
        LOGIN.replace('f', "F"),
        LOGIN.replace("login", "Login"),
        LOGIN.replace("\"version\":1", "\"version\":1,\"version\":1"),
        LOGIN.replace("\"account\"", "\"admin\":true,\"account\""),
        format!("{LOGIN}null"),
    ] {
        assert!(Message::decode(bad.as_bytes()).is_err());
    }
    assert_eq!(
        Message::decode(LOGIN.replace("version\":1", "version\":2").as_bytes()).err(),
        Some(Error::UnsupportedVersion)
    );
    assert_eq!(
        Message::decode(&vec![b' '; MAX_BYTES + 1]).err(),
        Some(Error::TooLarge)
    );
}

#[test]
fn encodedSizeAndSequence() {
    let offer = |n, sequence| {
        Message::Session(Envelope {
            session: SessionId(NonZeroU128::MAX),
            from: DeviceId(NonZeroU128::MIN),
            to: DeviceId(NonZeroU128::MAX),
            sequence,
            signal: Signal::Offer(Offer(format!("v=0\n{}", "\u{1}".repeat(n - 4)))),
        })
    };
    let raw = offer(MAX_SDP, NonZeroU64::MIN).encode().unwrap();
    assert_eq!(Message::decode(&raw).unwrap().encode().unwrap(), raw);
    assert_eq!(
        offer(MAX_SDP + 1, NonZeroU64::MIN).encode().err(),
        Some(Error::InvalidPayload)
    );
    assert_eq!(
        offer(10, NonZeroU64::MAX).encode().err(),
        Some(Error::InvalidPayload)
    );
}

#[test]
fn rejectsInvalidIdentityFields() {
    use yuki_remote_core::{
        session::RequestId,
        signaling::identity::{Identity, Request, Response},
    };
    let id = RequestId(NonZeroU128::MIN);
    for proof in [String::new(), "\n".into(), "a".repeat(16385)] {
        let msg = Message::Identity(Identity::Request {
            id,
            action: Request::Prove { proof },
        });
        assert_eq!(msg.encode().err(), Some(Error::InvalidPayload));
    }
    let challenge = Response::Challenge {
        method: "fixture".into(),
        challenge: "sample".into(),
        expiresInSeconds: 0,
    };
    let msg = Message::Identity(Identity::Response {
        id,
        result: challenge,
    });
    assert_eq!(msg.encode().err(), Some(Error::InvalidPayload));
}

#[test]
fn relayRoundTrip() {
    use std::time::{Duration, Instant};
    use yuki_remote_core::session::{Capability::*, EndReason, Phase, Session, SessionAccess};
    use yuki_remote_core::signaling::Answer;
    let now = Instant::now();
    let a = DeviceId(NonZeroU128::MIN);
    let b = DeviceId(NonZeroU128::MAX);
    let create = || {
        let caps = [Video, Audio, Input];
        Session::new(
            SessionId(NonZeroU128::MIN),
            a,
            b,
            SessionAccess::negotiate(&caps, &caps, &caps).unwrap(),
            now + Duration::from_secs(20),
        )
        .unwrap()
    };
    let (mut client, mut relay, mut host) = (create(), create(), create());
    for (source, signal) in [
        (a, Signal::Invite(vec![Video, Input])),
        (b, Signal::Accept(vec![Video])),
        (a, Signal::Offer(Offer("v=0\r\n".into()))),
        (
            a,
            Signal::Candidate("candidate:1 1 udp 1 2001:db8::1 3000 typ host".into()),
        ),
        (a, Signal::CandidatesDone),
        (b, Signal::Answer(Answer("v=0\r\n".into()))),
        (b, Signal::Connected),
        (a, Signal::Connected),
        (a, Signal::Close),
    ] {
        let (sender, target) = if source == a {
            (&mut client, &mut host)
        } else {
            (&mut host, &mut client)
        };
        let outgoing = sender.outgoing(source, signal, now).unwrap();
        let bytes = Message::Session(outgoing).encode().unwrap();
        let Message::Session(incoming) = Message::decode(&bytes).unwrap() else {
            panic!()
        };
        let phase = relay.apply(source, &incoming, now).unwrap();
        assert_eq!(Message::Session(incoming).encode().unwrap(), bytes);
        let Message::Session(received) = Message::decode(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(target.apply(source, &received, now).unwrap(), phase);
        if phase == Phase::Active {
            assert!(!relay.active(now).unwrap().allows(Input));
        }
    }
    assert_eq!(relay.phase(now), Phase::Ended(EndReason::Closed));
}

#[cfg(feature = "network")]
#[test]
fn webRtcSdpTypesAreShared() {
    let offer: yuki_remote_core::network::Offer = Offer("v=0".into());
    let answer: yuki_remote_core::network::Answer =
        yuki_remote_core::signaling::Answer("v=0".into());
    assert!(Signal::Offer(offer).valid() && Signal::Answer(answer).valid());
}

#[test]
fn deviceMessages() {
    use yuki_remote_core::{
        session::{Capability, RequestId},
        signaling::identity::*,
    };
    let controller = DeviceId(NonZeroU128::MIN);
    let host = DeviceId(NonZeroU128::MAX);
    let id = RequestId(NonZeroU128::MIN);
    let grant = Grant {
        capabilities: vec![Capability::Video],
        unattended: false,
    };
    let check = |identity| {
        let encoded = Message::Identity(identity).encode().unwrap();
        assert_eq!(
            Message::decode(&encoded).unwrap().encode().unwrap(),
            encoded
        );
    };
    for (code, password) in [
        ("123", "abcdefgh12345678"),
        ("123456789", "abcdefgh1234567!"),
        ("123456789", "short"),
    ] {
        assert!(
            !Request::AccessTemporary {
                code: code.into(),
                password: Some(password.into()),
                requested: grant.clone()
            }
            .valid()
        );
    }
    let session = SessionId(NonZeroU128::MAX);
    assert!(
        !Response::SessionReady {
            session,
            expiresInSeconds: 0
        }
        .valid()
    );
    for action in [
        Request::IceConfig { session },
        Request::PrepareSession {
            host,
            requested: grant.clone(),
        },
        Request::Guest,
        Request::OpenTemporary {
            approved: grant.clone(),
            verifier: None,
        },
        Request::AccessTemporary {
            code: "000123456".into(),
            password: Some("0aBcDeFgHiJkL123".into()),
            requested: grant.clone(),
        },
        Request::CloseTemporary,
        Request::Heartbeat,
        Request::ListDevices {
            after: Some(controller),
        },
        Request::UpdateDevice {
            name: "书房".into(),
            platform: "Windows".into(),
        },
        Request::SetGrant {
            controller,
            approved: grant.clone(),
        },
        Request::RemoveGrant { controller },
    ] {
        check(Identity::Request { id, action });
    }
    for result in [
        Response::IceConfig {
            session,
            username: "sample".into(),
            credential: "sample".into(),
            expiresInSeconds: 120,
            stun: vec![],
            turn: vec!["turns:localhost:3478?transport=tcp".into()],
        },
        Response::SessionReady {
            session,
            expiresInSeconds: 30,
        },
        Response::SessionEnded {
            session,
            reason: yuki_remote_core::session::EndReason::Disconnected,
        },
        Response::GuestReady { device: controller },
        Response::TemporaryOpened {
            code: "000000001".into(),
            expiresInSeconds: 600,
        },
        Response::TemporaryClosed,
        Response::TemporaryPrompt {
            controller,
            host,
            guest: true,
            requested: grant.clone(),
            expiresInSeconds: 60,
        },
        Response::TemporaryPaired {
            controller,
            host,
            approved: grant.clone(),
            expiresInSeconds: 60,
        },
        Response::HeartbeatAck,
        Response::DeviceUpdated,
        Response::GrantRemoved { controller, host },
        Response::PairRejected { controller, host },
        Response::Devices {
            items: vec![DeviceInfo {
                device: host,
                name: None,
                platform: None,
                online: true,
                lastSeen: Some(10),
                outgoing: Some(grant),
                incoming: None,
            }],
            more: false,
        },
    ] {
        check(Identity::Response { id, result });
    }
    for name in [" ".into(), "x\n".into(), "名".repeat(33)] {
        assert!(
            !Request::UpdateDevice {
                name,
                platform: "Linux".into()
            }
            .valid()
        );
    }
    assert!(
        !Response::Devices {
            items: vec![],
            more: true
        }
        .valid()
    );
}

#[test]
fn settingsRejectAuthorityAndInvalidMaps() {
    use yuki_remote_core::{
        bindings::{Point, Source, Target},
        session::RequestId,
        signaling::{
            identity::{Identity, Request},
            settings::*,
        },
    };
    let encode = |contents| {
        Message::Identity(Identity::Request {
            id: RequestId(NonZeroU128::MIN),
            action: Request::Settings(Operation::Save {
                scope: Scope::Account,
                base: 0,
                contents,
            }),
        })
        .encode()
    };
    let prefs = |volume| Contents::Preferences {
        theme: Theme::Dark,
        fullscreen: true,
        volume,
        showStats: false,
    };
    let json = String::from_utf8(encode(prefs(50)).unwrap()).unwrap();
    assert_eq!(
        Message::decode(json.as_bytes()).unwrap().encode().unwrap(),
        json.as_bytes()
    );
    for field in [
        "device",
        "account",
        "revokedAt",
        "permissions",
        "password",
        "privateKey",
        "unattended",
        "credential",
    ] {
        let payload = json.replace("\"volume\":50", &format!("\"volume\":50,\"{field}\":true"));
        assert!(Message::decode(payload.as_bytes()).is_err());
    }
    assert!(encode(prefs(101)).is_err());
    let bind = |n, x| Binding {
        source: Source::Key(n),
        targets: vec![Target::Touch {
            slot: 0,
            point: Point { x, y: 1 },
        }],
    };
    assert!(encode(Contents::KeyMap(vec![bind(4, 1)])).is_ok());
    for map in [
        vec![bind(0, 1)],
        vec![bind(4, 1), bind(4, 1)],
        vec![bind(4, 1), bind(5, 2)],
        vec![bind(4, 1); 129],
        vec![Binding {
            source: Source::Key(4),
            targets: (4..13).map(Target::Key).collect(),
        }],
    ] {
        assert!(encode(Contents::KeyMap(map)).is_err());
    }
    let large = (4..132)
        .map(|n| Binding {
            source: Source::Key(n),
            targets: (0..8)
                .map(|slot| Target::Touch {
                    slot,
                    point: Point { x: 1, y: 2 },
                })
                .collect(),
        })
        .collect();
    assert!(encode(Contents::KeyMap(large)).is_err());
}
