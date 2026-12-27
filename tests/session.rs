use std::{
    num::NonZeroU128,
    time::{Duration, Instant},
};
use yuki_remote_core::{
    session::{
        Capability::*, DeviceId, EndReason, Phase, Session, SessionAccess, SessionError::*,
        SessionId,
    },
    signaling::{Answer, MAX_CANDIDATES, Offer, Signal},
};

const A: DeviceId = DeviceId(NonZeroU128::MIN);
const B: DeviceId = DeviceId(NonZeroU128::MAX);

fn session(now: Instant) -> Session {
    let caps = [Video, Input];
    Session::new(
        SessionId(NonZeroU128::MIN),
        A,
        B,
        SessionAccess::negotiate(&caps, &caps, &caps).unwrap(),
        now + Duration::from_secs(30),
    )
    .unwrap()
}

#[test]
fn completeAndRevoke() {
    let t = Instant::now();
    let mut origin = session(t);
    let mut mirror = session(t);
    let flow = [
        (A, Signal::Invite(vec![Video, Input, Files])),
        (B, Signal::Accept(vec![Video])),
        (B, Signal::Offer(Offer("v=0\r\n".into()))),
        (
            B,
            Signal::Candidate("candidate:1 1 udp 1 2001:db8::1 9000 typ host".into()),
        ),
        (B, Signal::CandidatesDone),
        (A, Signal::Answer(Answer("v=0\r\n".into()))),
        (A, Signal::Connected),
        (B, Signal::Connected),
    ];
    for (from, signal) in flow {
        assert!(mirror.active(t).is_none());
        let msg = origin.outgoing(from, signal, t).unwrap();
        assert_eq!(mirror.apply(from, &msg, t).unwrap(), origin.phase(t));
    }
    assert_eq!(mirror.phase(t), Phase::Active);
    let access = mirror.active(t).unwrap();
    assert!(access.allows(Video));
    assert!(!access.allows(Input));
    assert_eq!(
        mirror.outgoing(A, Signal::Revoke, t).err(),
        Some(Unexpected)
    );
    let revoke = origin.outgoing(B, Signal::Revoke, t).unwrap();
    assert_eq!(
        mirror.apply(B, &revoke, t),
        Ok(Phase::Ended(EndReason::Revoked))
    );
    assert!(mirror.accepted(t).is_none());
    assert_eq!(mirror.apply(B, &revoke, t), Err(Ended(EndReason::Revoked)));
}

#[test]
fn rejectWrongDeviceReplayAndEscalation() {
    let t = Instant::now();
    let mut s = session(t);
    let mut msg = session(t)
        .outgoing(A, Signal::Invite(vec![Video, Files]), t)
        .unwrap();
    assert_eq!(s.apply(B, &msg, t), Err(WrongPeer));
    msg.to = A;
    assert_eq!(s.apply(A, &msg, t), Err(WrongPeer));
    msg.to = B;
    msg.session = SessionId(NonZeroU128::MAX);
    assert_eq!(s.apply(A, &msg, t), Err(WrongSession));
    msg.session = SessionId(NonZeroU128::MIN);
    msg.sequence = 2.try_into().unwrap();
    assert_eq!(s.apply(A, &msg, t), Err(Sequence));
    msg.sequence = 1.try_into().unwrap();
    assert_eq!(s.apply(A, &msg, t), Ok(Phase::Invited));
    assert_eq!(s.apply(A, &msg, t), Err(Sequence));
    for cap in [Files, Input] {
        assert_eq!(
            s.outgoing(B, Signal::Accept(vec![cap]), t).err(),
            Some(AccessDenied)
        );
    }
    assert_eq!(
        s.outgoing(A, Signal::Accept(vec![Video]), t).err(),
        Some(Unexpected)
    );
    s.outgoing(B, Signal::Reject, t).unwrap();
    assert_eq!(s.phase(t), Phase::Ended(EndReason::Rejected));
}

#[test]
fn boundedCandidatesAndExpiration() {
    let t = Instant::now();
    let mut s = session(t);
    s.outgoing(A, Signal::Invite(vec![Input]), t).unwrap();
    s.outgoing(B, Signal::Accept(vec![Input]), t).unwrap();
    let candidate = || Signal::Candidate("candidate:1".into());
    assert_eq!(s.outgoing(A, candidate(), t).err(), Some(Unexpected));
    s.outgoing(A, Signal::Offer(Offer("v=0".into())), t)
        .unwrap();
    assert_eq!(
        s.outgoing(A, Signal::Answer(Answer("v=0".into())), t).err(),
        Some(Unexpected)
    );
    assert_eq!(s.outgoing(B, candidate(), t).err(), Some(Unexpected));
    for _ in 0..MAX_CANDIDATES {
        s.outgoing(A, candidate(), t).unwrap();
    }
    assert_eq!(s.outgoing(A, candidate(), t).err(), Some(TooManyCandidates));
    s.outgoing(A, Signal::CandidatesDone, t).unwrap();
    assert_eq!(s.outgoing(A, candidate(), t).err(), Some(Unexpected));
    assert!(s.accepted(t).is_some());
    let end = t + Duration::from_secs(30);
    assert_eq!(
        s.outgoing(B, Signal::Close, end).err(),
        Some(Ended(EndReason::Expired))
    );
    assert!(s.accepted(t).is_none());
}

#[test]
fn pairingRequiresSeparateConsent() {
    use yuki_remote_core::signaling::identity::Grant;
    let grant = |cap, unattended| Grant {
        capabilities: vec![cap],
        unattended,
    };
    assert!(!grant(Video, false).permits(&grant(Video, true)));
    assert!(!grant(Video, true).permits(&grant(Terminal, false)));
    assert!(grant(Video, true).permits(&grant(Video, false)));
}
