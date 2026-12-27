use super::*;
use std::time::Instant;

pub(super) mod image;
use image::{IMAGE, IMAGE_SUPPORT};

pub(crate) const MAX_TALK_INPUT: usize = image::MAX_BYTES + 1;
const MAX_HISTORY_BYTES: usize = 2 * 1024 * 1024;
const MAX_HISTORY_IMAGES: usize = 12;

const TALK: u8 = 5;
const TEXT: u8 = 1;
const LISTEN: u8 = 2;
const SPEAK: u8 = 3;
const LEAVE: u8 = 4;
const AUDIO: u8 = 5;
const ERROR: u8 = 6;
const FILTER: u8 = 7;
const CLEAR: u8 = 8;
const POLICY: u8 = 9;

#[derive(Default)]
pub(super) struct Chat {
    views: BTreeMap<Uuid, mpsc::Sender<Vec<u8>>>,
    listener: Option<Uuid>,
    filters: BTreeMap<u8, u8>,
    voice: BTreeMap<u8, u8>,
    rates: BTreeMap<u8, Rate>,
    history: VecDeque<Vec<u8>>,
    history_bytes: usize,
    image_peers: HashSet<u8>,
    input_images: BTreeMap<u8, image::Incoming>,
    last_image: Option<Instant>,
}

struct Rate {
    start: Instant,
    texts: u8,
    audio: u8,
    changes: u8,
}

impl Default for Rate {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            texts: 0,
            audio: 0,
            changes: 0,
        }
    }
}

impl Rate {
    fn admit(&mut self, kind: u8) -> bool {
        if self.start.elapsed() >= SECOND {
            *self = Self::default();
        }
        let (counter, limit) = match kind {
            TEXT => (&mut self.texts, 8),
            AUDIO => (&mut self.audio, 65),
            LISTEN | SPEAK => (&mut self.changes, 12),
            _ => return true,
        };
        if *counter >= limit {
            return false;
        }
        *counter += 1;
        true
    }
}

impl Chat {
    fn remember(&mut self, frame: Vec<u8>) {
        if frame[0] == IMAGE
            && self.history.iter().filter(|item| item[0] == IMAGE).count() >= MAX_HISTORY_IMAGES
        {
            if let Some(index) = self.history.iter().position(|item| item[0] == IMAGE) {
                if let Some(oldest) = self.history.remove(index) {
                    self.history_bytes -= oldest.len();
                }
            }
        }
        while self.history.len() >= 80 || self.history_bytes + frame.len() > MAX_HISTORY_BYTES {
            let Some(oldest) = self.history.pop_front() else { break; };
            self.history_bytes -= oldest.len();
        }
        self.history_bytes += frame.len();
        self.history.push_back(frame);
    }

    fn local(&mut self, frame: Vec<u8>) {
        // A stalled view reconnects and receives the latest state and history.
        self.views.retain(|_, v| v.try_send(frame.clone()).is_ok());
    }
    fn push(&mut self, view: Uuid, frame: Vec<u8>) {
        if let Some(tx) = self.views.get(&view) {
            if frame[0] == AUDIO && tx.max_capacity() - tx.capacity() >= 24 {
                return;
            }
            if tx.try_send(frame).is_err() {
                self.views.remove(&view);
            }
        }
    }
}

fn describe(kind: u8, seat: u8, name: &str, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![kind, seat, name.len() as u8];
    frame.extend_from_slice(name.as_bytes());
    frame.extend_from_slice(body);
    frame
}

fn valid_talk(kind: u8, body: &[u8]) -> bool {
    match kind {
        TEXT => {
            (1..=900).contains(&body.len())
                && std::str::from_utf8(body)
                    .is_ok_and(|message| !message.trim().is_empty() && valid_string(message, 300))
        }
        IMAGE => image::is_chat_jpeg(body),
        LISTEN | SPEAK | LEAVE => body.is_empty(),
        AUDIO => body.len() == 640, // 20 ms of mono PCM16 at 16 kHz.
        _ => false,
    }
}

struct View<'a>(&'a Shared, Uuid);
impl Drop for View<'_> {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        s.chat.views.remove(&self.1);
        if s.chat.listener == Some(self.1) && s.active() {
            s.release_voice();
        }
    }
}

impl Room {
    pub async fn talk(&self, mut input: mpsc::Receiver<Vec<u8>>, output: mpsc::Sender<Vec<u8>>) {
        let mut closing = self.stop.subscribe();
        let view = Uuid::new_v4();
        let (tx, mut rx) = mpsc::channel(160);
        {
            let mut s = self.state.lock();
            if !s.active() || s.chat.views.len() >= 6 || *closing.borrow() {
                return;
            }
            let _ = tx.try_send(vec![0, s.seat, s.chat.history.len() as u8]);
            for line in &s.chat.history {
                let _ = tx.try_send(line.clone());
            }
            for (&seat, &mode) in &s.chat.voice {
                let _ = tx.try_send(describe(mode, seat, s.name(seat), &[]));
            }
            for (&seat, &flags) in &s.chat.filters {
                let _ = tx.try_send(vec![FILTER, seat, flags]);
            }
            s.chat.views.insert(view, tx);
        }
        let _view = View(&self.state, view);
        let from_user = async {
            while let Some(packet) = input.recv().await {
                if packet.len() > MAX_TALK_INPUT {
                    break;
                }
                self.state.lock().from_local(view, &packet);
            }
        };
        let to_user = async {
            while let Some(packet) = rx.recv().await {
                if output.send(packet).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            _=closing.changed()=>{},
            _=output.closed()=>{},
            _=from_user=>{},
            _=to_user=>{},
        }
    }
}

impl State {
    fn name(&self, seat: u8) -> &str {
        if seat == self.seat {
            &self.nickname
        } else {
            self.members
                .get(&seat)
                .map(|m| m.name.as_str())
                .unwrap_or_default()
        }
    }

    fn permits(&self, seat: u8, kind: u8) -> bool {
        if seat == HOST {
            return true;
        }
        let peer = self.members.get(&seat);
        match kind {
            TEXT | IMAGE => self.text && peer.is_none_or(|m| m.text),
            LISTEN | SPEAK | AUDIO => self.voice && peer.is_none_or(|m| m.voice),
            _ => true,
        }
    }

    pub(super) fn apply_talk_policy(&mut self, seat: u8) {
        if !self.members.get(&seat).is_some_and(|m| m.ready) {
            return;
        }
        if !self.permits(seat, LISTEN) {
            self.distribute(LEAVE, seat, &[]);
        }
        let policy = vec![
            TALK,
            POLICY,
            0,
            self.permits(seat, TEXT) as u8,
            self.permits(seat, LISTEN) as u8,
        ];
        self.members[&seat].link.as_ref().unwrap().reliable(policy);
    }

    pub(super) fn supports_chat_images(&self) -> bool {
        self.seat == HOST || self.chat.image_peers.contains(&HOST)
    }

    pub(super) fn advertise_chat_images(&self, seat: u8) {
        if let Some(link) = self.members.get(&seat).and_then(|m| m.link.as_ref()) {
            link.reliable(vec![TALK, IMAGE_SUPPORT, 0]);
        }
    }

    pub(super) fn add_voice_peer(&mut self, seat: u8) {
        self.apply_talk_policy(seat);
        self.advertise_chat_images(seat);
        let link = self.members[&seat].link.as_ref().unwrap();
        for (&other, &mode) in &self.chat.voice {
            link.reliable(vec![TALK, mode, other]);
        }
    }

    pub(super) fn forget_peer(&mut self, seat: u8, name: &str) {
        if self.chat.voice.remove(&seat).is_some() {
            self.chat.local(describe(LEAVE, seat, name, &[]));
        }
        self.chat.rates.remove(&seat);
        self.chat.image_peers.remove(&seat);
        self.chat.input_images.remove(&seat);
        if self.chat.filters.remove(&seat).is_some() {
            self.chat.local(vec![FILTER, seat, 0]);
        }
    }

    fn from_local(&mut self, view: Uuid, packet: &[u8]) {
        if !self.chat.views.contains_key(&view) || !self.active() {
            return;
        }
        match packet {
            &[FILTER, seat, flags]
                if flags <= 3 && self.members.get(&seat).is_some_and(|m| m.ready) =>
            {
                if flags == 0 {
                    self.chat.filters.remove(&seat);
                } else {
                    self.chat.filters.insert(seat, flags);
                }
                self.chat.local(packet.to_vec());
            }
            [CLEAR] => {
                self.chat.history.clear();
                self.chat.history_bytes = 0;
                self.chat.local(vec![CLEAR]);
            }
            [kind, body @ ..] if valid_talk(*kind, body) => {
                if !self.permits(self.seat, *kind) {
                    if *kind != AUDIO {
                        self.chat
                            .push(view, vec![ERROR, if matches!(*kind, TEXT | IMAGE) { 4 } else { 5 }]);
                    }
                    return;
                }
                match *kind {
                    IMAGE => {
                        if !self.supports_chat_images() {
                            self.chat.push(view, vec![ERROR, 8]);
                        } else if !self.submit_image(body) {
                            self.chat.push(view, vec![ERROR, 7]);
                        }
                        return;
                    }
                    LISTEN | SPEAK => {
                        if self.chat.listener.is_some_and(|other| other != view) {
                            self.chat.push(view, vec![ERROR, 2]);
                            return;
                        }
                        self.chat.listener = Some(view);
                    }
                    LEAVE => {
                        if self.chat.listener == Some(view) {
                            self.release_voice();
                        }
                        return;
                    }
                    AUDIO
                        if self.chat.listener != Some(view)
                            || self.chat.voice.get(&self.seat) != Some(&SPEAK) =>
                    {
                        return
                    }
                    _ => {}
                }
                self.submit(*kind, body);
            }
            _ => self.chat.push(view, vec![ERROR, 1]),
        }
    }

    fn release_voice(&mut self) {
        self.chat.listener = None;
        self.submit(LEAVE, &[]);
    }

    fn submit(&mut self, kind: u8, body: &[u8]) {
        if self.seat == HOST {
            self.distribute(kind, HOST, body);
        } else if let Some(link) = self.members.get(&HOST).and_then(|m| m.link.as_ref()) {
            let mut packet = vec![TALK, kind, 0];
            packet.extend_from_slice(body);
            if kind == AUDIO {
                link.lossy(packet, 24);
            } else {
                link.reliable(packet);
            }
        }
    }

    fn submit_image(&mut self, jpeg: &[u8]) -> bool {
        if self.seat == HOST {
            self.relay_image(HOST, jpeg)
        } else {
            self.members.get(&HOST).and_then(|member| member.link.as_ref())
                .is_some_and(|link| image::enqueue(std::iter::once(link), 0, jpeg))
        }
    }

    fn relay_image(&mut self, seat: u8, jpeg: &[u8]) -> bool {
        if self.chat.last_image.is_some_and(|last| last.elapsed() < SECOND) {
            return false;
        }
        let links = self.members.iter().filter_map(|(other, member)| {
            if member.ready && self.chat.image_peers.contains(other) {
                member.link.as_ref()
            } else {
                None
            }
        });
        if !image::enqueue(links, seat, jpeg) {
            return false;
        }
        self.chat.last_image = Some(Instant::now());
        self.deliver(IMAGE, seat, jpeg);
        true
    }

    fn receive_image(&mut self, from: u8, seat: u8, frame: &[u8]) {
        if !self.chat.image_peers.contains(&from) {
            return;
        }
        let hosting = self.seat == HOST;
        let sender = if hosting {
            if seat != 0 || !self.permits(from, IMAGE) {
                self.chat.input_images.remove(&from);
                return;
            }
            from
        } else {
            if seat != self.seat && !self.members.contains_key(&seat) {
                return;
            }
            seat
        };
        let [index, last, chunk @ ..] = frame else { return; };
        if *index == 0 {
            self.chat.input_images.insert(sender, image::Incoming::default());
        }
        let Some(image) = self.chat.input_images.get_mut(&sender) else { return; };
        if !image.push(*index, *last, chunk) {
            self.chat.input_images.remove(&sender);
            return;
        }
        if *last == 0 {
            return;
        }
        let Some(jpeg) = self.chat.input_images.remove(&sender).and_then(image::Incoming::finish) else {
            return;
        };
        if hosting {
            if !self.relay_image(sender, &jpeg) {
                if let Some(link) = self.members.get(&sender).and_then(|m| m.link.as_ref()) {
                    link.lossy(vec![TALK, ERROR, 0, 7], QUEUE);
                }
            }
        } else {
            self.deliver(IMAGE, sender, &jpeg);
        }
    }

    pub(super) fn receive_talk(&mut self, from: u8, packet: &[u8]) {
        let [TALK, kind, seat, body @ ..] = packet else {
            return;
        };
        if *kind == IMAGE_SUPPORT && *seat == 0 && body.is_empty() {
            self.chat.image_peers.insert(from);
            return;
        }
        if *kind == IMAGE {
            self.receive_image(from, *seat, body);
            return;
        }
        if self.seat == HOST {
            if *seat == 0 && valid_talk(*kind, body) && self.permits(from, *kind) {
                self.distribute(*kind, from, body);
            }
        } else if let &[TALK, POLICY, 0, text @ 0..=1, voice @ 0..=1] = packet {
            self.text = text == 1;
            self.voice = voice == 1;
            if let Some(listener) = self.chat.listener {
                if !self.voice {
                    self.chat.push(listener, vec![ERROR, 5]);
                    self.release_voice();
                }
            }
        } else if packet == [TALK, ERROR, 0] {
            self.chat.local(vec![ERROR, 3]);
        } else if packet == [TALK, ERROR, 0, 7] {
            self.chat.local(vec![ERROR, 7]);
        } else if (*seat == self.seat || self.members.contains_key(seat)) && valid_talk(*kind, body)
        {
            self.deliver(*kind, *seat, body);
        }
    }

    fn distribute(&mut self, kind: u8, seat: u8, body: &[u8]) {
        if !self.chat.rates.entry(seat).or_default().admit(kind) {
            if kind == AUDIO {
                return;
            }
            if seat == HOST {
                if kind != TEXT {
                    self.release_voice();
                }
                self.chat.local(vec![ERROR, 3]);
            } else {
                let link = self.members[&seat].link.as_ref().unwrap();
                if kind == TEXT {
                    link.reliable(vec![TALK, ERROR, 0]);
                } else {
                    link.cancel.send_replace(true);
                }
            }
            return;
        }
        match kind {
            AUDIO if self.chat.voice.get(&seat) != Some(&SPEAK) => return,
            LEAVE if !self.chat.voice.contains_key(&seat) => return,
            LISTEN | SPEAK if self.chat.voice.get(&seat) == Some(&kind) => return,
            _ => {}
        }
        self.deliver(kind, seat, body);
        let mut frame = vec![TALK, kind, seat];
        frame.extend_from_slice(body);
        for (&other, m) in &self.members {
            if !m.ready {
                continue;
            }
            let link = m.link.as_ref().unwrap();
            if kind != AUDIO {
                link.reliable(frame.clone());
            } else if seat != other && self.chat.voice.contains_key(&other) {
                link.lossy(frame.clone(), 24);
            }
        }
    }

    // Local filters never change what the host relays to other players.
    fn deliver(&mut self, kind: u8, seat: u8, body: &[u8]) {
        let flags = self.chat.filters.get(&seat).copied().unwrap_or_default();
        if matches!(kind, TEXT | IMAGE) && flags & 1 != 0 {
            return;
        }
        if kind == AUDIO {
            if flags & 2 == 0
                && seat != self.seat
                && self.chat.voice.get(&seat) == Some(&SPEAK)
                && self.chat.voice.contains_key(&self.seat)
            {
                if let Some(listener) = self.chat.listener {
                    let mut frame = vec![AUDIO, seat];
                    frame.extend_from_slice(body);
                    self.chat.push(listener, frame);
                }
            }
            return;
        }
        let frame = describe(kind, seat, self.name(seat), body);
        if matches!(kind, TEXT | IMAGE) {
            self.chat.remember(frame.clone());
        } else if kind == LEAVE {
            self.chat.voice.remove(&seat);
        } else {
            self.chat.voice.insert(seat, kind);
        }
        self.chat.local(frame);
    }
}
