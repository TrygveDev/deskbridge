//! Clipboard sync, the same both ways: text copied on one side is deflated, cut into
//! `Clipboard` messages and sent again until the other side acknowledges it whole. Only the
//! newest text matters: copying again while one is on its way replaces it.

use std::time::{Duration, Instant};

use crate::wire::{CLIPBOARD_CHUNK, Control};

/// The most text sent or taken (bytes of UTF-8).
pub const CLIPBOARD_MAX: usize = 4 << 20;
/// How long to wait for an acknowledgement before sending everything again, and how often.
const RESEND_AFTER: Duration = Duration::from_millis(300);
const TRIES: u32 = 10;

struct Outgoing {
    serial: u32,
    messages: Vec<Control>,
    sent: Instant,
    tries: u32,
}

struct Incoming {
    serial: u32,
    chunks: Vec<Option<Vec<u8>>>,
}

pub struct ClipboardSync {
    next_serial: u32,
    out: Option<Outgoing>,
    incoming: Option<Incoming>,
    /// The last text taken whole: its chunks may come again (our ack was lost).
    done: Option<u32>,
}

impl Default for ClipboardSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardSync {
    pub fn new() -> ClipboardSync {
        // A serial unlikely to match an old session's, after a restart.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
            .unwrap_or(1);
        ClipboardSync { next_serial: seed, out: None, incoming: None, done: None }
    }

    /// Text copied here: the messages to send now (none if it's empty or too big).
    pub fn send(&mut self, text: &str, now: Instant) -> Vec<Control> {
        if text.is_empty() || text.len() > CLIPBOARD_MAX {
            return Vec::new();
        }
        let packed = miniz_oxide::deflate::compress_to_vec(text.as_bytes(), 6);
        let chunks: Vec<&[u8]> = packed.chunks(CLIPBOARD_CHUNK).collect();
        let Ok(count) = u16::try_from(chunks.len()) else { return Vec::new() };
        self.next_serial = self.next_serial.wrapping_add(1);
        let serial = self.next_serial;
        let messages: Vec<Control> = chunks
            .iter()
            .enumerate()
            .map(|(i, c)| Control::Clipboard { serial, index: i as u16, count, data: c.to_vec() })
            .collect();
        self.out = Some(Outgoing { serial, messages: messages.clone(), sent: now, tries: 1 });
        messages
    }

    /// What to send again: everything, if no acknowledgement came in time.
    pub fn resend(&mut self, now: Instant) -> Vec<Control> {
        let Some(out) = self.out.as_mut() else { return Vec::new() };
        if now.duration_since(out.sent) < RESEND_AFTER {
            return Vec::new();
        }
        if out.tries >= TRIES {
            self.out = None;
            return Vec::new();
        }
        out.tries += 1;
        out.sent = now;
        out.messages.clone()
    }

    pub fn acked(&mut self, serial: u32) {
        if self.out.as_ref().is_some_and(|o| o.serial == serial) {
            self.out = None;
        }
    }

    /// A chunk came: the acknowledgement to send (once the text is whole, and again for
    /// repeats), and the text, the first time it's whole.
    pub fn receive(&mut self, serial: u32, index: u16, count: u16, data: Vec<u8>) -> (Option<Control>, Option<String>) {
        let ack = Some(Control::ClipboardAck { serial });
        if self.done == Some(serial) {
            return (ack, None);
        }
        if count == 0 || index >= count {
            return (None, None);
        }
        if self.incoming.as_ref().is_none_or(|i| i.serial != serial || i.chunks.len() != count as usize) {
            self.incoming = Some(Incoming { serial, chunks: vec![None; count as usize] });
        }
        let inc = self.incoming.as_mut().expect("made above");
        inc.chunks[index as usize] = Some(data);
        if inc.chunks.iter().any(Option::is_none) {
            return (None, None);
        }
        let packed: Vec<u8> = inc.chunks.iter().flatten().flatten().copied().collect();
        self.incoming = None;
        self.done = Some(serial);
        let text = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, CLIPBOARD_MAX)
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
        (ack, text)
    }

    /// A new session: nothing half-sent or half-taken carries over.
    pub fn reset(&mut self) {
        self.out = None;
        self.incoming = None;
        self.done = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(m: &Control) -> (u32, u16, u16, Vec<u8>) {
        match m {
            Control::Clipboard { serial, index, count, data } => (*serial, *index, *count, data.clone()),
            _ => panic!("not a clipboard message"),
        }
    }

    #[test]
    fn text_arrives_whole_out_of_order_and_with_losses() {
        let mut a = ClipboardSync::new();
        let mut b = ClipboardSync::new();
        // Big enough for several chunks even deflated.
        let mut x = 1u32;
        let noise: String = (0..20_000)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                char::from(b'a' + ((x >> 16) % 26) as u8)
            })
            .collect();
        let text = noise + " æøå 😀";
        let t0 = Instant::now();
        let msgs = a.send(&text, t0);
        assert!(msgs.len() > 1);
        // The first chunk is lost; the rest come backwards.
        let mut got = None;
        for m in msgs.iter().skip(1).rev() {
            let (s, i, c, d) = parts(m);
            let (ack, t) = b.receive(s, i, c, d);
            assert!(ack.is_none() && t.is_none());
        }
        // No ack in time: everything again.
        assert!(a.resend(t0 + Duration::from_millis(100)).is_empty());
        let again = a.resend(t0 + RESEND_AFTER);
        assert_eq!(again.len(), msgs.len());
        for m in &again {
            let (s, i, c, d) = parts(m);
            let (ack, t) = b.receive(s, i, c, d);
            if let Some(t) = t {
                got = Some(t);
                let Some(Control::ClipboardAck { serial }) = ack else { panic!("no ack") };
                a.acked(serial);
            }
        }
        assert_eq!(got.as_deref(), Some(text.as_str()));
        assert!(a.resend(t0 + RESEND_AFTER * 5).is_empty(), "acked: nothing more to send");
        // A repeat of a chunk already taken is acked again but not taken twice.
        let (s, i, c, d) = parts(&msgs[0]);
        let (ack, t) = b.receive(s, i, c, d);
        assert!(ack.is_some() && t.is_none());
    }

    #[test]
    fn empty_and_huge_text_is_not_sent() {
        let mut a = ClipboardSync::new();
        assert!(a.send("", Instant::now()).is_empty());
        assert!(a.send(&"x".repeat(CLIPBOARD_MAX + 1), Instant::now()).is_empty());
    }
}
