//! The macbridge protocol, shared by the Mac host, the Windows client and the test sender.
//!
//! Everything runs over plain UDP inside Tailscale, which already encrypts and authenticates
//! it; this layer is about latency: frames split into datagrams with parity, no retransmits,
//! keyframes on request, and a clock estimate for measuring end-to-end delay.

pub mod annexb;
pub mod audio;
pub mod client;
pub mod clipboard;
pub mod clock;
pub mod host;
pub mod keys;
pub mod net;
pub mod video;
pub mod wire;

pub use wire::{Arrangement, Codec, Control, DEFAULT_PORT, InputEvent, Mode, Os};

#[cfg(test)]
mod session_tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crate::client::{Client, ClientConfig, ClientEvent};
    use crate::clock::MonoClock;
    use crate::host::{HostHandler, HostSession, StreamInfo, StreamRequest};
    use crate::wire::{Arrangement, Codec, InputEvent, Mode, Os};

    #[derive(Default)]
    struct Fake {
        starts: Mutex<Vec<StreamRequest>>,
        keyframes: AtomicU32,
        inputs: Mutex<Vec<InputEvent>>,
        audio: Mutex<Vec<(bool, bool)>>,
        clipboard: Mutex<Vec<String>>,
    }

    impl HostHandler for Fake {
        fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
            self.starts.lock().unwrap().push(req.clone());
            let mode = req.mode.unwrap_or(Mode::new(1920, 1080, 60));
            Ok(StreamInfo { codec: req.codec, mode, modes: vec![Mode::new(1920, 1080, 60), Mode::new(1280, 720, 60)] })
        }
        fn stop(&self) {}
        fn keyframe(&self) {
            self.keyframes.fetch_add(1, Ordering::Relaxed);
        }
        fn set_bitrate(&self, _: u32) {}
        fn input(&self, e: &InputEvent) {
            self.inputs.lock().unwrap().push(*e);
        }
        fn audio(&self, enabled: bool, mute_mac: bool) {
            self.audio.lock().unwrap().push((enabled, mute_mac));
        }
        fn clipboard(&self, text: String) {
            self.clipboard.lock().unwrap().push(text);
        }
    }

    #[test]
    fn clipboard_text_goes_both_ways_over_loopback() {
        let host = HostSession::bind("127.0.0.1:0".parse().unwrap(), clock).unwrap();
        let fake = Arc::new(Fake::default());
        host.spawn(fake.clone());
        let mut client = Client::connect(ClientConfig {
            host: host.local_addr().unwrap(),
            codec: Codec::Hevc,
            bitrate_kbps: 20_000,
            fec_percent: 10,
            mode: None,
            arrangement: Default::default(),
            audio: false,
            mute_mac: false,
            name: "test viewer".into(),
            os: Os::Windows,
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.started() && Instant::now() < deadline {
            client.poll(&mut |_| {});
        }
        assert!(client.started(), "never started");

        // PC → Mac, several chunks' worth.
        let long: String = (0..30_000u32).map(|i| char::from_u32(0x30 + i * 31 % 75).unwrap()).collect::<String>() + " æøå 😀";
        client.send_clipboard(&long);
        // Mac → PC.
        host.send_clipboard("from the Mac: \u{2318}C");
        let mut got = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while (got.is_none() || fake.clipboard.lock().unwrap().is_empty()) && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Clipboard(t) = e {
                    got = Some(t);
                }
            });
        }
        assert_eq!(got.as_deref(), Some("from the Mac: \u{2318}C"));
        assert_eq!(fake.clipboard.lock().unwrap().as_slice(), [long]);
    }

    fn clock() -> u64 {
        static C: std::sync::OnceLock<MonoClock> = std::sync::OnceLock::new();
        C.get_or_init(MonoClock::new).now_us()
    }

    #[test]
    fn a_session_starts_streams_and_changes_mode_over_loopback() {
        let host = HostSession::bind("127.0.0.1:0".parse().unwrap(), clock).unwrap();
        let fake = Arc::new(Fake::default());
        host.spawn(fake.clone());
        let mut client = Client::connect(ClientConfig {
            host: host.local_addr().unwrap(),
            codec: Codec::Hevc,
            bitrate_kbps: 20_000,
            fec_percent: 10,
            mode: None,
            arrangement: Default::default(),
            audio: true,
            mute_mac: false,
            name: "test viewer".into(),
            os: Os::Windows,
        })
        .unwrap();

        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.started() && Instant::now() < deadline {
            client.poll(&mut |e| events.push(e));
        }
        assert!(client.started(), "never started");
        assert!(events.iter().any(|e| matches!(e, ClientEvent::Started { .. })));

        // A delta frame first is held back (no keyframe yet); then a keyframe and a delta pass.
        let big: Vec<u8> = (0..50_000u32).map(|i| i as u8).collect();
        assert!(host.send_frame(&big, false, clock()));
        assert!(host.send_frame(&big, true, clock()));
        assert!(host.send_frame(&big[..999], false, clock()));
        let mut frames = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while frames.len() < 2 && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Frame(f) = e {
                    frames.push(f)
                }
            });
        }
        assert_eq!(frames.len(), 2);
        assert!(frames[0].keyframe);
        assert_eq!(frames[0].data, big);
        assert_eq!(frames[1].data, &big[..999]);
        assert!(fake.keyframes.load(Ordering::Relaxed) >= 1, "asked for a keyframe");

        // Changing mode restarts the stream in the new mode.
        client.set_mode(Mode::new(1280, 720, 60));
        let mut restarted = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while restarted.is_none() && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Started { mode, .. } = e {
                    restarted = Some(mode)
                }
            });
        }
        assert_eq!(restarted, Some(Mode::new(1280, 720, 60)));
        assert_eq!(fake.starts.lock().unwrap().last().unwrap().mode, Some(Mode::new(1280, 720, 60)));

        // Changing how the displays are arranged restarts it too, in the same mode.
        assert_eq!(fake.starts.lock().unwrap().last().unwrap().arrangement, Arrangement::Mirror);
        client.set_arrangement(Arrangement::Main);
        let mut restarted = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while restarted.is_none() && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Started { mode, .. } = e {
                    restarted = Some(mode)
                }
            });
        }
        assert_eq!(restarted, Some(Mode::new(1280, 720, 60)));
        let last = fake.starts.lock().unwrap().last().unwrap().clone();
        assert_eq!((last.arrangement, last.mode), (Arrangement::Main, Some(Mode::new(1280, 720, 60))));

        // The clock estimate exists and is sane on one machine.
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.stats().min_rtt_us.is_none() && Instant::now() < deadline {
            client.poll(&mut |_| {});
        }
        assert!(client.stats().min_rtt_us.unwrap() < 100_000);
    }

    #[test]
    fn input_cursor_and_sound_cross_over_loopback() {
        let host = HostSession::bind("127.0.0.1:0".parse().unwrap(), clock).unwrap();
        let fake = Arc::new(Fake::default());
        host.spawn(fake.clone());
        host.set_cursor(&[200u8; 24 * 24 * 4], 24, 24, 3, 4);
        let mut client = Client::connect(ClientConfig {
            host: host.local_addr().unwrap(),
            codec: Codec::Hevc,
            bitrate_kbps: 20_000,
            fec_percent: 10,
            mode: None,
            arrangement: Default::default(),
            audio: true,
            mute_mac: true,
            name: "test viewer".into(),
            os: Os::Windows,
        })
        .unwrap();
        let mut cursor = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while (cursor.is_none() || fake.audio.lock().unwrap().is_empty()) && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Cursor(c) = e {
                    cursor = Some(c)
                }
            });
        }
        let c = cursor.expect("the pointer image came with the stream");
        assert_eq!((c.width, c.height, c.hot_x, c.hot_y), (24, 24, 3, 4));
        assert_eq!(c.rgba, vec![200u8; 24 * 24 * 4]);
        assert_eq!(fake.audio.lock().unwrap()[0], (true, true));

        // Keys arrive once each, in order, from another thread, while the client polls.
        let link = client.input();
        let sender = std::thread::spawn(move || {
            for i in 0..150u16 {
                link.send(InputEvent::Key { code: i, down: true, repeat: false });
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while fake.inputs.lock().unwrap().len() < 150 && Instant::now() < deadline {
            client.poll(&mut |_| {});
        }
        sender.join().unwrap();
        let codes: Vec<u16> = fake
            .inputs
            .lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                InputEvent::Key { code, .. } => *code,
                _ => u16::MAX,
            })
            .collect();
        assert_eq!(codes, (0..150).collect::<Vec<_>>());

        // Sound flows once asked for.
        let tone: Vec<i16> = (0..crate::audio::CHUNK_FRAMES * 2 * 8).map(|i| i as i16).collect();
        assert!(host.send_audio(&tone, clock()));
        let mut heard = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while heard.len() < tone.len() && Instant::now() < deadline {
            client.poll(&mut |e| {
                if let ClientEvent::Audio(s) = e {
                    heard.extend(s)
                }
            });
        }
        assert_eq!(heard, tone);

        // Leaving lets go of everything and gives the Mac its sound back.
        client.disconnect();
        let deadline = Instant::now() + Duration::from_secs(5);
        while fake.audio.lock().unwrap().last() != Some(&(false, false)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fake.audio.lock().unwrap().last(), Some(&(false, false)));
        assert_eq!(fake.inputs.lock().unwrap().last(), Some(&InputEvent::ReleaseAll));
    }

    /// Lets viewers in, keeps them waiting, or turns them away, as told.
    struct Gate {
        answer: Mutex<crate::host::Approval>,
        asked: Mutex<Vec<crate::host::Peer>>,
    }

    impl HostHandler for Gate {
        fn approve(&self, viewer: &crate::host::Peer) -> crate::host::Approval {
            self.asked.lock().unwrap().push(viewer.clone());
            self.answer.lock().unwrap().clone()
        }
        fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
            let mode = Mode::new(1280, 720, 60);
            Ok(StreamInfo { codec: req.codec, mode, modes: vec![mode] })
        }
        fn stop(&self) {}
        fn keyframe(&self) {}
        fn set_bitrate(&self, _: u32) {}
    }

    fn poll_until(client: &mut Client, events: &mut Vec<ClientEvent>, done: impl Fn(&[ClientEvent]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(events) && Instant::now() < deadline {
            client.poll(&mut |e| events.push(e));
        }
    }

    #[test]
    fn a_viewer_waits_for_approval_then_is_let_in_and_can_be_sent_away() {
        use crate::host::Approval;
        let host = HostSession::bind("127.0.0.1:0".parse().unwrap(), clock).unwrap();
        host.set_name("Office Mac");
        let gate = Arc::new(Gate { answer: Mutex::new(Approval::Wait), asked: Mutex::new(Vec::new()) });
        host.spawn(gate.clone());
        let mut client = Client::connect(ClientConfig {
            host: host.local_addr().unwrap(),
            codec: Codec::H264,
            bitrate_kbps: 20_000,
            fec_percent: 10,
            mode: None,
            arrangement: Default::default(),
            audio: false,
            mute_mac: false,
            name: "Trygve's PC".into(),
            os: Os::Windows,
        })
        .unwrap();

        // Asked about, with the viewer's name and OS; told to wait, not started.
        let mut events = Vec::new();
        poll_until(&mut client, &mut events, |e| e.iter().any(|e| matches!(e, ClientEvent::Waiting)));
        assert!(events.iter().any(|e| matches!(e, ClientEvent::Waiting)), "never told to wait");
        assert!(!client.started());
        let asked = gate.asked.lock().unwrap().last().cloned().unwrap();
        assert_eq!((asked.name.as_str(), asked.os), ("Trygve's PC", Os::Windows));
        assert!(host.viewer().is_none());

        // Allowed: it starts by itself (it keeps saying hello), and learns the host's name.
        *gate.answer.lock().unwrap() = Approval::Allow;
        poll_until(&mut client, &mut events, |e| e.iter().any(|e| matches!(e, ClientEvent::Started { .. })));
        let started = events.iter().find_map(|e| match e {
            ClientEvent::Started { host, host_os, .. } => Some((host.clone(), *host_os)),
            _ => None,
        });
        assert_eq!(started, Some(("Office Mac".to_string(), Os::this())));
        assert_eq!(host.viewer().map(|v| v.name), Some("Trygve's PC".to_string()));

        // Sent away, and not let back in.
        *gate.answer.lock().unwrap() = Approval::Deny("Not now".into());
        events.clear();
        host.disconnect("Disconnected by the other side");
        poll_until(&mut client, &mut events, |e| {
            e.iter().any(|e| matches!(e, ClientEvent::Ended(w) if w == "Not now"))
        });
        let ended: Vec<String> =
            events.iter().filter_map(|e| if let ClientEvent::Ended(w) = e { Some(w.clone()) } else { None }).collect();
        assert_eq!(ended.first().map(String::as_str), Some("Disconnected by the other side"));
        assert!(ended.iter().any(|w| w == "Not now"), "{ended:?}");
        assert!(!client.started());
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            client.poll(&mut |_| {});
        }
        assert!(host.viewer().is_none());
    }
}
