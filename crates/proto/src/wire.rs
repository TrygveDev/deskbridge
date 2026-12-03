//! The wire format. Every datagram starts with a kind byte; integers are little-endian.
//!
//! Video frames travel as shards (see `video`); everything else is a `Control` message.
//! Datagrams stay under `MAX_DATAGRAM` so they fit Tailscale's 1280-byte MTU unfragmented.

pub const PROTOCOL_VERSION: u8 = 5;
pub const DEFAULT_PORT: u16 = 47_900;

/// Largest datagram sent. Tailscale's interface MTU is 1280: minus the IPv6 (40) and UDP (8)
/// headers that leaves 1232, and a little slack for safety.
pub const MAX_DATAGRAM: usize = 1200;

pub const KIND_VIDEO: u8 = 1;
pub const KIND_AUDIO: u8 = 2;
pub const KIND_CONTROL: u8 = 5;

/// How the display streamed to the PC sits beside the Mac's own screen (for the modes sized
/// for the PC; the Mac's own size is always just its screen).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Arrangement {
    /// The Mac's screen shows the same as the PC: one desktop on both.
    #[default]
    Mirror = 0,
    /// A second screen beside the Mac's.
    Extend = 1,
    /// A second screen, and the main one: menu bar, Dock and new windows on the PC.
    Main = 2,
}

impl Arrangement {
    pub const ALL: [Arrangement; 3] = [Arrangement::Mirror, Arrangement::Extend, Arrangement::Main];

    pub fn from_u8(v: u8) -> Option<Arrangement> {
        Arrangement::ALL.get(v as usize).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264 = 0,
    Hevc = 1,
}

impl Codec {
    pub fn from_u8(v: u8) -> Option<Codec> {
        match v {
            0 => Some(Codec::H264),
            1 => Some(Codec::Hevc),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
        }
    }
}

/// A picture size and rate the host can stream.
///
/// `extended`: a display of its own that macOS extends the desktop onto (made for the PC, any
/// size and rate), rather than a copy of the Mac's built-in screen. `hidpi`: macOS draws at
/// twice the size and the stream is scaled down to width x height ("looks like" width x height,
/// with sharper text).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mode {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub hidpi: bool,
    pub extended: bool,
}

impl Mode {
    /// A mode of the built-in screen.
    pub const fn new(width: u16, height: u16, fps: u16) -> Mode {
        Mode { width, height, fps, hidpi: false, extended: false }
    }

    /// A mode of the extended display.
    pub const fn extended(width: u16, height: u16, fps: u16) -> Mode {
        Mode { width, height, fps, hidpi: false, extended: true }
    }

    pub const fn with_hidpi(self) -> Mode {
        Mode { hidpi: true, ..self }
    }

    /// "2560×1440 · 120"
    pub fn label(&self) -> String {
        format!("{}×{} · {}", self.width, self.height, self.fps)
    }

    fn flags(&self) -> u8 {
        self.hidpi as u8 | (self.extended as u8) << 1
    }
}

// ---------------------------------------------------------------------------------------------
// Video shards

/// Bytes before a shard's payload.
pub const VIDEO_HEADER: usize = 28;
/// Payload bytes per shard. Reed–Solomon needs every shard the same, even, size.
pub const SHARD_BYTES: usize = MAX_DATAGRAM - VIDEO_HEADER;
const _: () = assert!(SHARD_BYTES.is_multiple_of(2));

pub const FLAG_KEYFRAME: u8 = 1;

/// One shard of an encoded frame: `index` < `data_shards` carries frame bytes, the rest parity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardHeader {
    pub flags: u8,
    pub codec: Codec,
    /// Changes whenever the host (re)starts the stream, so the client can tell a new stream's
    /// frame 0 from an old stream's late shards.
    pub generation: u8,
    pub frame_id: u32,
    pub index: u16,
    pub data_shards: u16,
    pub parity_shards: u16,
    /// The frame's length in bytes (its last data shard is shorter than SHARD_BYTES).
    pub frame_len: u32,
    /// When the host captured the frame, on the host's clock (see `clock`).
    pub capture_us: u64,
}

impl ShardHeader {
    pub fn keyframe(&self) -> bool {
        self.flags & FLAG_KEYFRAME != 0
    }

    pub fn write(&self, out: &mut [u8]) {
        out[0] = KIND_VIDEO;
        out[1] = self.flags;
        out[2] = self.codec as u8;
        out[3] = self.generation;
        out[4..8].copy_from_slice(&self.frame_id.to_le_bytes());
        out[8..10].copy_from_slice(&self.index.to_le_bytes());
        out[10..12].copy_from_slice(&self.data_shards.to_le_bytes());
        out[12..14].copy_from_slice(&self.parity_shards.to_le_bytes());
        out[14..16].copy_from_slice(&0u16.to_le_bytes());
        out[16..20].copy_from_slice(&self.frame_len.to_le_bytes());
        out[20..28].copy_from_slice(&self.capture_us.to_le_bytes());
    }

    pub fn read(buf: &[u8]) -> Option<ShardHeader> {
        if buf.len() < VIDEO_HEADER || buf[0] != KIND_VIDEO {
            return None;
        }
        let u16_at = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
        let h = ShardHeader {
            flags: buf[1],
            codec: Codec::from_u8(buf[2])?,
            generation: buf[3],
            frame_id: u32_at(4),
            index: u16_at(8),
            data_shards: u16_at(10),
            parity_shards: u16_at(12),
            frame_len: u32_at(16),
            capture_us: u64::from_le_bytes(buf[20..28].try_into().unwrap()),
        };
        let total = h.data_shards as usize + h.parity_shards as usize;
        let fits = (h.frame_len as usize) <= h.data_shards as usize * SHARD_BYTES;
        (h.data_shards > 0 && (h.index as usize) < total && fits).then_some(h)
    }
}

// ---------------------------------------------------------------------------------------------
// Control messages

/// Most modes a `Modes` message carries (7 bytes each, well inside one datagram).
pub const MAX_MODES: usize = 64;
/// Most input events one `Input` message carries (each is at most 8 bytes).
pub const MAX_INPUT_EVENTS: usize = 64;
/// Cursor image bytes per `Cursor` message.
pub const CURSOR_CHUNK: usize = 1024;
/// Clipboard bytes (deflated text) per `Clipboard` message.
pub const CLIPBOARD_CHUNK: usize = 1024;

/// Mouse buttons, as the wire numbers them.
pub const BUTTON_LEFT: u8 = 0;
pub const BUTTON_RIGHT: u8 = 1;
pub const BUTTON_MIDDLE: u8 = 2;
pub const BUTTON_BACK: u8 = 3;
pub const BUTTON_FORWARD: u8 = 4;

/// The operating system at either end, so each can adapt (keyboard layout, labels).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Os {
    #[default]
    Other = 0,
    Windows = 1,
    MacOs = 2,
    Linux = 3,
}

impl Os {
    pub fn from_u8(v: u8) -> Os {
        match v {
            1 => Os::Windows,
            2 => Os::MacOs,
            3 => Os::Linux,
            _ => Os::Other,
        }
    }

    /// The OS this was built for.
    pub fn this() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else {
            Os::Other
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Os::Windows => "Windows",
            Os::MacOs => "macOS",
            Os::Linux => "Linux",
            Os::Other => "computer",
        }
    }
}

/// A device's name on the wire: at most this many bytes.
pub const MAX_NAME: usize = 64;

/// Keyboard and mouse, viewer → host. Positions are on the streamed picture, 0..=65535 left
/// to right and top to bottom, so they mean the same whatever the window's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    /// A key, as a USB HID usage (see `keys`): where the key is, not what it types; the
    /// host's keyboard layout makes the characters. `repeat`: held down (the viewer's key
    /// repeat).
    Key { code: u16, down: bool, repeat: bool },
    Button { button: u8, down: bool, x: u16, y: u16 },
    /// Wheel movement in Windows units: 120 is one notch. Positive `dy` is away from you
    /// (scroll up), positive `dx` is right.
    Scroll { dx: i16, dy: i16 },
    /// Let go of every key and button (the PC window lost focus).
    ReleaseAll,
}

const E_KEY: u8 = 1;
const E_BUTTON: u8 = 2;
const E_SCROLL: u8 = 3;
const E_RELEASE: u8 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// Client → host, repeated until `StreamStart` answers: start streaming to me.
    /// `mode` is the one wanted, if any (else the host's default).
    /// `name` and `os` are the viewer's, for the host's "allow?" question.
    Hello {
        version: u8,
        codec: Codec,
        bitrate_kbps: u32,
        fec_percent: u8,
        mode: Option<Mode>,
        arrangement: Arrangement,
        name: String,
        os: Os,
    },
    /// Host → client: the stream that's coming; its shards carry `generation`.
    /// `name` and `os` are the host's.
    StreamStart { generation: u8, codec: Codec, mode: Mode, bitrate_kbps: u32, name: String, os: Os },
    /// Host → client, in answer to a hello: someone at the host is being asked whether to let
    /// this viewer in. Keep saying hello.
    Waiting,
    /// Host → client: the modes that can be picked, for the mode menu.
    Modes { current: Mode, modes: Vec<Mode> },
    /// Client → host: switch to this mode (answered by a new `StreamStart`).
    SetMode(Mode),
    /// Client → host: a new target bitrate, applied without restarting the stream.
    SetBitrate(u32),
    /// Client → host, twice a second: I'm still here.
    Heartbeat,
    /// Client → host: a frame was lost, send a keyframe.
    KeyframeRequest,
    Ping { client_us: u64 },
    Pong { client_us: u64, host_us: u64 },
    /// Either way: the session is over. Host → client carries why.
    Bye(String),
    /// Client → host: keys, buttons and wheel, in order, delivered once each. `first_seq` is
    /// the first event's number; the client sends every event not yet acknowledged, again
    /// until it is. `epoch` changes when the client starts counting from 1 again.
    Input { epoch: u32, first_seq: u32, events: Vec<InputEvent> },
    /// Host → client: every input event up to `seq` has been applied.
    InputAck { epoch: u32, seq: u32 },
    /// Client → host: the pointer moved (newest wins; a lost one doesn't matter).
    MouseMove { x: u16, y: u16 },
    /// Host → client: part of the Mac's pointer image. The image is `width` x `height` RGBA
    /// (straight alpha) in stream pixels, deflated, then cut into `count` chunks.
    Cursor { serial: u32, index: u8, count: u8, width: u16, height: u16, hot_x: u16, hot_y: u16, data: Vec<u8> },
    /// Client → host: some of the pointer image went missing; send it again.
    CursorRequest,
    /// Client → host, with every heartbeat: whether to send sound, and whether the Mac's own
    /// speakers should be quiet meanwhile.
    Audio { enabled: bool, mute_mac: bool },
    /// Client → host: arrange the displays so (answered by a new `StreamStart`).
    SetArrangement(Arrangement),
    /// Either way: part of the text just copied on the sender's side. The text is UTF-8,
    /// deflated, then cut into `count` chunks; sent again until acknowledged.
    Clipboard { serial: u32, index: u16, count: u16, data: Vec<u8> },
    /// Either way: clipboard text `serial` arrived whole.
    ClipboardAck { serial: u32 },
}

const C_HELLO: u8 = 1;
const C_STREAM_START: u8 = 2;
const C_MODES: u8 = 3;
const C_SET_MODE: u8 = 4;
const C_SET_BITRATE: u8 = 5;
const C_HEARTBEAT: u8 = 6;
const C_KEYFRAME: u8 = 7;
const C_PING: u8 = 8;
const C_PONG: u8 = 9;
const C_BYE: u8 = 10;
const C_INPUT: u8 = 11;
const C_INPUT_ACK: u8 = 12;
const C_MOUSE_MOVE: u8 = 13;
const C_CURSOR: u8 = 14;
const C_CURSOR_REQUEST: u8 = 15;
const C_AUDIO: u8 = 16;
const C_SET_ARRANGEMENT: u8 = 17;
const C_CLIPBOARD: u8 = 18;
const C_CLIPBOARD_ACK: u8 = 19;
const C_WAITING: u8 = 20;

fn put_mode(out: &mut Vec<u8>, m: &Mode) {
    out.extend_from_slice(&m.width.to_le_bytes());
    out.extend_from_slice(&m.height.to_le_bytes());
    out.extend_from_slice(&m.fps.to_le_bytes());
    out.push(m.flags());
}

fn put_event(out: &mut Vec<u8>, e: &InputEvent) {
    match *e {
        InputEvent::Key { code, down, repeat } => {
            out.push(E_KEY);
            out.extend_from_slice(&code.to_le_bytes());
            out.push(down as u8 | (repeat as u8) << 1);
        }
        InputEvent::Button { button, down, x, y } => {
            out.push(E_BUTTON);
            out.push(button);
            out.push(down as u8);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        InputEvent::Scroll { dx, dy } => {
            out.push(E_SCROLL);
            out.extend_from_slice(&dx.to_le_bytes());
            out.extend_from_slice(&dy.to_le_bytes());
        }
        InputEvent::ReleaseAll => out.push(E_RELEASE),
    }
}

fn put_name(out: &mut Vec<u8>, name: &str) {
    let mut n = name.len().min(MAX_NAME);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    out.push(n as u8);
    out.extend_from_slice(&name.as_bytes()[..n]);
}

struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.buf.get(self.at..self.at + n)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn name(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        Some(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn i16(&mut self) -> Option<i16> {
        Some(self.u16()? as i16)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn mode(&mut self) -> Option<Mode> {
        let (width, height, fps, flags) = (self.u16()?, self.u16()?, self.u16()?, self.u8()?);
        Some(Mode { width, height, fps, hidpi: flags & 1 != 0, extended: flags & 2 != 0 })
    }
    fn event(&mut self) -> Option<InputEvent> {
        Some(match self.u8()? {
            E_KEY => {
                let code = self.u16()?;
                let f = self.u8()?;
                InputEvent::Key { code, down: f & 1 != 0, repeat: f & 2 != 0 }
            }
            E_BUTTON => {
                InputEvent::Button { button: self.u8()?, down: self.u8()? != 0, x: self.u16()?, y: self.u16()? }
            }
            E_SCROLL => InputEvent::Scroll { dx: self.i16()?, dy: self.i16()? },
            E_RELEASE => InputEvent::ReleaseAll,
            _ => return None,
        })
    }
}

impl Control {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![KIND_CONTROL];
        match self {
            Control::Hello { version, codec, bitrate_kbps, fec_percent, mode, arrangement, name, os } => {
                out.push(C_HELLO);
                out.push(*version);
                out.push(*codec as u8);
                out.extend_from_slice(&bitrate_kbps.to_le_bytes());
                out.push(*fec_percent);
                match mode {
                    Some(m) => {
                        out.push(1);
                        put_mode(&mut out, m);
                    }
                    None => out.push(0),
                }
                out.push(*arrangement as u8);
                out.push(*os as u8);
                put_name(&mut out, name);
            }
            Control::StreamStart { generation, codec, mode, bitrate_kbps, name, os } => {
                out.push(C_STREAM_START);
                out.push(*generation);
                out.push(*codec as u8);
                put_mode(&mut out, mode);
                out.extend_from_slice(&bitrate_kbps.to_le_bytes());
                out.push(*os as u8);
                put_name(&mut out, name);
            }
            Control::Waiting => out.push(C_WAITING),
            Control::Modes { current, modes } => {
                out.push(C_MODES);
                put_mode(&mut out, current);
                let n = modes.len().min(MAX_MODES);
                out.push(n as u8);
                for m in &modes[..n] {
                    put_mode(&mut out, m);
                }
            }
            Control::SetMode(m) => {
                out.push(C_SET_MODE);
                put_mode(&mut out, m);
            }
            Control::SetBitrate(k) => {
                out.push(C_SET_BITRATE);
                out.extend_from_slice(&k.to_le_bytes());
            }
            Control::Heartbeat => out.push(C_HEARTBEAT),
            Control::KeyframeRequest => out.push(C_KEYFRAME),
            Control::Ping { client_us } => {
                out.push(C_PING);
                out.extend_from_slice(&client_us.to_le_bytes());
            }
            Control::Pong { client_us, host_us } => {
                out.push(C_PONG);
                out.extend_from_slice(&client_us.to_le_bytes());
                out.extend_from_slice(&host_us.to_le_bytes());
            }
            Control::Bye(why) => {
                out.push(C_BYE);
                let b = why.as_bytes();
                let n = b.len().min(MAX_DATAGRAM - 4);
                out.extend_from_slice(&(n as u16).to_le_bytes());
                out.extend_from_slice(&b[..n]);
            }
            Control::Input { epoch, first_seq, events } => {
                out.push(C_INPUT);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&first_seq.to_le_bytes());
                let n = events.len().min(MAX_INPUT_EVENTS);
                out.push(n as u8);
                for e in &events[..n] {
                    put_event(&mut out, e);
                }
            }
            Control::InputAck { epoch, seq } => {
                out.push(C_INPUT_ACK);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
            }
            Control::MouseMove { x, y } => {
                out.push(C_MOUSE_MOVE);
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            Control::Cursor { serial, index, count, width, height, hot_x, hot_y, data } => {
                out.push(C_CURSOR);
                out.extend_from_slice(&serial.to_le_bytes());
                out.push(*index);
                out.push(*count);
                for v in [width, height, hot_x, hot_y] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                let n = data.len().min(CURSOR_CHUNK);
                out.extend_from_slice(&(n as u16).to_le_bytes());
                out.extend_from_slice(&data[..n]);
            }
            Control::CursorRequest => out.push(C_CURSOR_REQUEST),
            Control::Audio { enabled, mute_mac } => {
                out.push(C_AUDIO);
                out.push(*enabled as u8 | (*mute_mac as u8) << 1);
            }
            Control::Clipboard { serial, index, count, data } => {
                out.push(C_CLIPBOARD);
                out.extend_from_slice(&serial.to_le_bytes());
                out.extend_from_slice(&index.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                let n = data.len().min(CLIPBOARD_CHUNK);
                out.extend_from_slice(&(n as u16).to_le_bytes());
                out.extend_from_slice(&data[..n]);
            }
            Control::ClipboardAck { serial } => {
                out.push(C_CLIPBOARD_ACK);
                out.extend_from_slice(&serial.to_le_bytes());
            }
            Control::SetArrangement(a) => {
                out.push(C_SET_ARRANGEMENT);
                out.push(*a as u8);
            }
        }
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Control> {
        if buf.first() != Some(&KIND_CONTROL) {
            return None;
        }
        let mut r = Reader { buf, at: 1 };
        let msg = match r.u8()? {
            C_HELLO => {
                let version = r.u8()?;
                let codec = Codec::from_u8(r.u8()?)?;
                let bitrate_kbps = r.u32()?;
                let fec_percent = r.u8()?;
                let mode = if r.u8()? != 0 { Some(r.mode()?) } else { None };
                let arrangement = Arrangement::from_u8(r.u8()?)?;
                let os = Os::from_u8(r.u8()?);
                let name = r.name()?;
                Control::Hello { version, codec, bitrate_kbps, fec_percent, mode, arrangement, name, os }
            }
            C_STREAM_START => Control::StreamStart {
                generation: r.u8()?,
                codec: Codec::from_u8(r.u8()?)?,
                mode: r.mode()?,
                bitrate_kbps: r.u32()?,
                os: Os::from_u8(r.u8()?),
                name: r.name()?,
            },
            C_WAITING => Control::Waiting,
            C_MODES => {
                let current = r.mode()?;
                let n = r.u8()? as usize;
                let modes = (0..n).map(|_| r.mode()).collect::<Option<Vec<_>>>()?;
                Control::Modes { current, modes }
            }
            C_SET_MODE => Control::SetMode(r.mode()?),
            C_SET_BITRATE => Control::SetBitrate(r.u32()?),
            C_HEARTBEAT => Control::Heartbeat,
            C_KEYFRAME => Control::KeyframeRequest,
            C_PING => Control::Ping { client_us: r.u64()? },
            C_PONG => Control::Pong { client_us: r.u64()?, host_us: r.u64()? },
            C_BYE => {
                let n = r.u16()? as usize;
                Control::Bye(String::from_utf8_lossy(r.take(n)?).into_owned())
            }
            C_INPUT => {
                let epoch = r.u32()?;
                let first_seq = r.u32()?;
                let n = r.u8()? as usize;
                let events = (0..n).map(|_| r.event()).collect::<Option<Vec<_>>>()?;
                Control::Input { epoch, first_seq, events }
            }
            C_INPUT_ACK => Control::InputAck { epoch: r.u32()?, seq: r.u32()? },
            C_MOUSE_MOVE => Control::MouseMove { x: r.u16()?, y: r.u16()? },
            C_CURSOR => {
                let serial = r.u32()?;
                let index = r.u8()?;
                let count = r.u8()?;
                let (width, height, hot_x, hot_y) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
                let n = r.u16()? as usize;
                let data = r.take(n)?.to_vec();
                Control::Cursor { serial, index, count, width, height, hot_x, hot_y, data }
            }
            C_CURSOR_REQUEST => Control::CursorRequest,
            C_AUDIO => {
                let f = r.u8()?;
                Control::Audio { enabled: f & 1 != 0, mute_mac: f & 2 != 0 }
            }
            C_SET_ARRANGEMENT => Control::SetArrangement(Arrangement::from_u8(r.u8()?)?),
            C_CLIPBOARD => {
                let (serial, index, count) = (r.u32()?, r.u16()?, r.u16()?);
                let n = r.u16()? as usize;
                Control::Clipboard { serial, index, count, data: r.take(n)?.to_vec() }
            }
            C_CLIPBOARD_ACK => Control::ClipboardAck { serial: r.u32()? },
            _ => return None,
        };
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_round_trips() {
        let mode = Mode::extended(2560, 1440, 240).with_hidpi();
        let msgs = [
            Control::Hello {
                version: 1,
                codec: Codec::Hevc,
                bitrate_kbps: 60_000,
                fec_percent: 10,
                mode: Some(mode),
                arrangement: Arrangement::Main,
                name: "Trygve's PC".into(),
                os: Os::Windows,
            },
            Control::Hello {
                version: 1,
                codec: Codec::H264,
                bitrate_kbps: 1,
                fec_percent: 0,
                mode: None,
                arrangement: Arrangement::Mirror,
                name: String::new(),
                os: Os::Other,
            },
            Control::StreamStart { generation: 7, codec: Codec::Hevc, mode, bitrate_kbps: 80_000, name: "MacBook Air".into(), os: Os::MacOs },
            Control::Waiting,
            Control::Modes { current: mode, modes: vec![mode, Mode::new(1920, 1080, 60)] },
            Control::SetMode(mode),
            Control::SetBitrate(30_000),
            Control::Heartbeat,
            Control::KeyframeRequest,
            Control::Ping { client_us: 123 },
            Control::Pong { client_us: 123, host_us: u64::MAX },
            Control::Bye("Screen Recording permission missing".into()),
            Control::Input {
                epoch: 9,
                first_seq: 41,
                events: vec![
                    InputEvent::Key { code: 0x37, down: true, repeat: false },
                    InputEvent::Key { code: 0x00, down: true, repeat: true },
                    InputEvent::Button { button: BUTTON_RIGHT, down: true, x: 65535, y: 0 },
                    InputEvent::Scroll { dx: -120, dy: 360 },
                    InputEvent::ReleaseAll,
                ],
            },
            Control::Input { epoch: 1, first_seq: 1, events: vec![InputEvent::Key { code: 1, down: false, repeat: false }; MAX_INPUT_EVENTS] },
            Control::InputAck { epoch: 9, seq: 45 },
            Control::MouseMove { x: 1, y: 65000 },
            Control::Cursor { serial: 3, index: 1, count: 2, width: 32, height: 32, hot_x: 4, hot_y: 5, data: vec![7; CURSOR_CHUNK] },
            Control::CursorRequest,
            Control::Audio { enabled: true, mute_mac: false },
            Control::Audio { enabled: false, mute_mac: true },
            Control::SetArrangement(Arrangement::Extend),
            Control::Clipboard { serial: 7, index: 2, count: 3, data: vec![9; CLIPBOARD_CHUNK] },
            Control::ClipboardAck { serial: u32::MAX },
        ];
        for m in msgs {
            let bytes = m.encode();
            assert!(bytes.len() <= MAX_DATAGRAM);
            assert_eq!(Control::decode(&bytes), Some(m));
        }
    }

    #[test]
    fn shard_header_round_trips_and_rejects_nonsense() {
        let h = ShardHeader {
            flags: FLAG_KEYFRAME,
            codec: Codec::Hevc,
            generation: 3,
            frame_id: 99,
            index: 4,
            data_shards: 5,
            parity_shards: 1,
            frame_len: 5000,
            capture_us: 42,
        };
        let mut buf = [0u8; VIDEO_HEADER];
        h.write(&mut buf);
        assert_eq!(ShardHeader::read(&buf), Some(h));

        let mut bad = h;
        bad.index = 6; // past data + parity
        bad.write(&mut buf);
        assert_eq!(ShardHeader::read(&buf), None);

        let mut bad = h;
        bad.frame_len = 5 * SHARD_BYTES as u32 + 1; // longer than its shards
        bad.write(&mut buf);
        assert_eq!(ShardHeader::read(&buf), None);
    }
}
