use super::{Link, Duration, Instant, QUEUE, TALK};

pub(super) const IMAGE: u8 = 10;
pub(super) const IMAGE_SUPPORT: u8 = 11;
pub(super) const MAX_BYTES: usize = 256 * 1024;
pub(super) const MAX_EDGE: u16 = 1600;
const CHUNK: usize = 16 * 1024;
const HEADER: usize = 5;

pub(in crate::room) fn valid_wire_frame(packet: &[u8]) -> bool {
    matches!(packet, [TALK, IMAGE, _, _, 0 | 1, ..])
        && (HEADER + 1..=HEADER + CHUNK).contains(&packet.len())
}

pub(super) fn enqueue<'a>(links: impl Iterator<Item = &'a Link>, seat: u8, jpeg: &[u8]) -> bool {
    // Reserve every recipient's frames before sending, so a backed-up link
    // cannot interrupt an image or be disconnected by a full control queue.
    let count = jpeg.len().div_ceil(CHUNK);
    let Some(recipients) = links
        .map(|link| {
            if link.tx.capacity() < QUEUE - 64 {
                return None;
            }
            link.tx.try_reserve_many(count).ok()
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    for permits in recipients {
        for (index, (permit, chunk)) in permits.zip(jpeg.chunks(CHUNK)).enumerate() {
            let mut frame = vec![TALK, IMAGE, seat, index as u8, u8::from(index + 1 == count)];
            frame.extend_from_slice(chunk);
            permit.send(frame);
        }
    }
    true
}

pub(super) struct Incoming {
    bytes: Vec<u8>,
    started: Instant,
    next: u8,
}

impl Default for Incoming {
    fn default() -> Self {
        Self { bytes: Vec::new(), started: Instant::now(), next: 0 }
    }
}

impl Incoming {
    pub(super) fn push(&mut self, index: u8, last: u8, chunk: &[u8]) -> bool {
        if self.started.elapsed() > Duration::from_secs(10)
            || index != self.next
            || chunk.is_empty()
            || chunk.len() > CHUNK
            || last > 1
            || (last == 0 && chunk.len() != CHUNK)
            || self.bytes.len() + chunk.len() > MAX_BYTES
        {
            return false;
        }
        self.bytes.extend_from_slice(chunk);
        self.next += 1;
        true
    }

    pub(super) fn finish(self) -> Option<Vec<u8>> {
        is_chat_jpeg(&self.bytes).then_some(self.bytes)
    }
}

pub(super) fn is_chat_jpeg(jpeg: &[u8]) -> bool {
    if jpeg.len() > MAX_BYTES || !jpeg.starts_with(&[0xff, 0xd8]) || !jpeg.ends_with(&[0xff, 0xd9]) {
        return false;
    }
    let mut remaining = &jpeg[2..];
    let mut dimensions = false;
    while let [0xff, kind, a, b, ..] = *remaining {
        let length = usize::from(u16::from_be_bytes([a, b]));
        if length < 2 || length > remaining.len() - 2 {
            return false;
        }
        let segment = &remaining[4..2 + length];
        match kind {
            // The clipboard encoder emits baseline JPEG.
            0xc0 if !dimensions => {
                let &[8, h1, h2, w1, w2, ..] = segment else { return false; };
                dimensions = (1..=MAX_EDGE).contains(&u16::from_be_bytes([w1, w2]))
                    && (1..=MAX_EDGE).contains(&u16::from_be_bytes([h1, h2]));
                if !dimensions {
                    return false;
                }
            }
            0xc0..=0xcf if !matches!(kind, 0xc4 | 0xcc) => return false,
            0xda => return dimensions,
            _ => {}
        }
        remaining = &remaining[2 + length..];
    }
    false
}
