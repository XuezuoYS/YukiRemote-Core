use rtc::rtp::Packet;
use tokio::time::{Duration, Instant};
const WAIT: Duration = Duration::from_millis(6);
const WINDOW: usize = 64;

/// Store only packets ahead of the gap. A normal arrival is drained immediately.
#[derive(Default)]
pub(super) struct Reorder {
    repair: bool,
    starting: bool,
    next: Option<u16>,
    pending: Vec<(Instant, Packet)>,
}
impl Reorder {
    pub fn new(repair: bool) -> Self {
        Self {
            repair,
            starting: repair,
            ..Default::default()
        }
    }
    pub fn insert(&mut self, now: Instant, packet: Packet) {
        let seq = packet.header.sequence_number;
        let mut next = *self.next.get_or_insert(seq);
        if self.starting && next.wrapping_sub(seq) < WINDOW as u16 {
            next = seq;
            self.next = Some(seq);
        }
        if seq.wrapping_sub(next) >= 32768
            || self
                .pending
                .iter()
                .any(|(_, p)| p.header.sequence_number == seq)
        {
            return;
        }
        self.pending.push((now, packet));
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.first().map(|(at, _)| {
            *at + if self.repair && !self.starting {
                Duration::from_millis(45)
            } else {
                WAIT
            }
        })
    }
    pub fn pop(&mut self, now: Instant) -> Option<(Packet, bool)> {
        let next = self.next?;
        let (i, distance) = self
            .pending
            .iter()
            .enumerate()
            .map(|(i, (_, p))| (i, p.header.sequence_number.wrapping_sub(next)))
            .min_by_key(|x| x.1)?;
        if self.starting {
            if self.pending.len() < WINDOW && now < self.deadline()? {
                return None;
            }
            self.starting = false;
        }
        let limit = if self.repair { 256 } else { WINDOW };
        if distance != 0
            && self.pending.len() < limit
            && distance < limit as u16
            && now < self.deadline()?
        {
            return None;
        }
        let (_, packet) = self.pending.remove(i);
        self.next = Some(packet.header.sequence_number.wrapping_add(1));
        Some((packet, distance != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(sequence_number: u16) -> Packet {
        Packet {
            header: rtc::rtp::Header {
                sequence_number,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    #[test]
    fn retransmissionWaitsForHeaderAndRepair() {
        let mut q = Reorder::new(true);
        let t = Instant::now();
        q.insert(t, packet(1));
        assert!(q.pop(t).is_none());
        q.insert(t, packet(0));
        assert_eq!(q.pop(t + WAIT).unwrap().0.header.sequence_number, 0);
        assert_eq!(q.pop(t + WAIT).unwrap().0.header.sequence_number, 1);
        q.insert(t + WAIT, packet(3));
        assert!(q.pop(t + Duration::from_millis(30)).is_none());
        q.insert(t + Duration::from_millis(31), packet(2));
        assert!(!q.pop(t + Duration::from_millis(31)).unwrap().1);
        assert!(!q.pop(t + Duration::from_millis(31)).unwrap().1);
        q.insert(t + Duration::from_millis(32), packet(5));
        assert!(q.pop(t + Duration::from_millis(78)).unwrap().1);
    }
    #[test]
    fn wrapDuplicatesAndDeadline() {
        let mut q = Reorder::default();
        let now = Instant::now();
        q.insert(now, packet(65534));
        assert!(!q.pop(now).unwrap().1);
        q.insert(now, packet(0));
        q.insert(now, packet(0));
        assert!(q.pop(now).is_none());
        q.insert(now, packet(65535));
        assert_eq!(q.pop(now).unwrap().0.header.sequence_number, 65535);
        assert_eq!(q.pop(now).unwrap().0.header.sequence_number, 0);
        q.insert(now, packet(2));
        assert!(q.pop(now).is_none());
        assert!(q.pop(now + WAIT).unwrap().1);
        q.insert(now + WAIT, packet(1));
        assert!(q.deadline().is_none());
    }
    #[test]
    fn boundedWindow() {
        let mut q = Reorder::default();
        let now = Instant::now();
        q.insert(now, packet(0));
        q.pop(now).unwrap();
        for i in 2..=65 {
            q.insert(now, packet(i));
        }
        assert!(q.pop(now).unwrap().1);
    }
}
