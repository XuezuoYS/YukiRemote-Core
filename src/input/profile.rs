use super::{Event, Lane};
use crate::session::{Capability, SessionAccess};

/// 通过已认证的信令交换。版本区间连续，能力独立取交集。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub minVersion: u8,
    pub maxVersion: u8,
    pub keyboard: bool,
    pub mouse: bool,
    pub android: bool,
    pub touches: u8,
    pub pads: u8,
    pub snapshots: bool,
    pub motion: bool,
    pub fastCopy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile(pub(super) Capabilities);

impl Capabilities {
    pub const ALL: Self = Self {
        minVersion: 1,
        maxVersion: 3,
        keyboard: true,
        mouse: true,
        android: true,
        touches: super::TOUCH_LIMIT as u8,
        pads: super::PAD_LIMIT as u8,
        snapshots: true,
        motion: true,
        fastCopy: true,
    };

    fn valid(self) -> bool {
        self.minVersion != 0
            && self.minVersion <= self.maxVersion
            && self.touches <= super::TOUCH_LIMIT as u8
            && self.pads <= super::PAD_LIMIT as u8
    }

    pub fn encode(self) -> [u8; 7] {
        let flags = (self.keyboard as u8)
            | (self.mouse as u8) << 1
            | (self.android as u8) << 2
            | (self.snapshots as u8) << 3
            | (self.motion as u8) << 4
            | (self.fastCopy as u8) << 5;
        [
            b'Y',
            b'C',
            self.minVersion,
            self.maxVersion,
            flags,
            self.touches,
            self.pads,
        ]
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let [b'Y', b'C', minVersion, maxVersion, f, touches, pads] = *bytes else {
            return None;
        };
        let caps = Self {
            minVersion,
            maxVersion,
            keyboard: f & 1 != 0,
            mouse: f & 2 != 0,
            android: f & 4 != 0,
            snapshots: f & 8 != 0,
            motion: f & 16 != 0,
            fastCopy: f & 32 != 0,
            touches,
            pads,
        };
        (f & 192 == 0 && caps.valid()).then_some(caps)
    }

    pub fn negotiate(self, other: Self, access: &SessionAccess) -> Option<Profile> {
        if !access.allows(Capability::Input) || !self.valid() || !other.valid() {
            return None;
        }
        let version = self
            .maxVersion
            .min(other.maxVersion)
            .min(Self::ALL.maxVersion);
        if version < self.minVersion.max(other.minVersion) {
            return None;
        }
        let motion = self.motion && other.motion;
        let caps = Self {
            minVersion: version,
            maxVersion: version,
            keyboard: self.keyboard && other.keyboard,
            mouse: self.mouse && other.mouse,
            android: self.android && other.android,
            touches: self.touches.min(other.touches),
            pads: if version >= 2 {
                self.pads.min(other.pads)
            } else {
                0
            },
            snapshots: version >= 2 && self.snapshots && other.snapshots,
            motion,
            fastCopy: version >= 3 && motion && self.fastCopy && other.fastCopy,
        };
        (caps.keyboard || caps.mouse || caps.android || caps.touches > 0 || caps.pads > 0)
            .then_some(Profile(caps))
    }
}

impl Profile {
    pub(super) const LEGACY: Self = Self(Capabilities {
        maxVersion: 2,
        fastCopy: false,
        ..Capabilities::ALL
    });
    pub fn capabilities(self) -> Capabilities {
        self.0
    }
    pub fn supports(self, lane: Lane, event: Event) -> bool {
        let c = self.0;
        if !event.valid(lane) || (lane == Lane::Motion && !c.motion) {
            return false;
        }
        match event {
            Event::Key { .. } => c.keyboard,
            Event::Button { .. }
            | Event::Pointer(_)
            | Event::Relative { .. }
            | Event::Scroll { .. } => c.mouse,
            Event::Android { .. } => c.android,
            Event::Touch { slot, .. } => slot < c.touches,
            Event::Gamepad { slot, .. } => slot < c.pads,
            Event::Heartbeat | Event::Cancel => true,
        }
    }
}
