//! Clocks: each side's own monotonic clock in ms, and NTP-style pings that estimate the
//! offset between them (remote − local) from the samples with the shortest round trip.
//!
//! Ping:  "DBLP" 1 seq:u32 local_send_us:u64
//! Pong:  "DBLP" 2 seq:u32 local_send_us:u64 remote_now_us:u64     (little-endian)

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"DBLP";

static EPOCH: OnceLock<Instant> = OnceLock::new();

pub fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

/// This process's monotonic clock, in ms.
pub fn now_ms() -> f64 {
    epoch().elapsed().as_secs_f64() * 1000.0
}

fn now_us() -> u64 {
    epoch().elapsed().as_micros() as u64
}

/// Answers pings on `ip`:`port` forever (on its own thread).
pub fn serve(ip: IpAddr, port: u16) -> anyhow::Result<()> {
    let sock = UdpSocket::bind((ip, port))
        .map_err(|e| anyhow::anyhow!("can't listen on UDP {ip}:{port}: {e}"))?;
    epoch();
    std::thread::Builder::new()
        .name("clock-server".into())
        .spawn(move || {
            let mut buf = [0u8; 64];
            loop {
                let Ok((n, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                if n < 17 || &buf[..4] != MAGIC || buf[4] != 1 {
                    continue;
                }
                let mut reply = [0u8; 25];
                reply[..4].copy_from_slice(MAGIC);
                reply[4] = 2;
                reply[5..17].copy_from_slice(&buf[5..17]);
                reply[17..25].copy_from_slice(&now_us().to_le_bytes());
                let _ = sock.send_to(&reply, from);
            }
        })?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Local time the pong came back, ms.
    pub at: f64,
    pub rtt: f64,
    /// remote − local, ms.
    pub offset: f64,
}

/// The current estimate: the shortest-round-trip sample of the last `WINDOW` seconds.
#[derive(Default)]
pub struct Sync {
    samples: VecDeque<Sample>,
    pub sent: u64,
    pub received: u64,
}

const WINDOW_MS: f64 = 10_000.0;

impl Sync {
    pub fn add(&mut self, s: Sample) {
        self.samples.push_back(s);
        while self
            .samples
            .front()
            .is_some_and(|f| s.at - f.at > WINDOW_MS)
        {
            self.samples.pop_front();
        }
        self.received += 1;
    }

    pub fn best(&self) -> Option<Sample> {
        self.samples
            .iter()
            .copied()
            .min_by(|a, b| a.rtt.total_cmp(&b.rtt))
    }
}

/// Pings `addr` on a thread: 50 a second for the first second, then 10 a second.
pub fn start_client(addr: SocketAddr) -> anyhow::Result<Arc<Mutex<Sync>>> {
    let bind: SocketAddr = if addr.is_ipv4() {
        "0.0.0.0:0".parse()?
    } else {
        "[::]:0".parse()?
    };
    let sock = UdpSocket::bind(bind)?;
    sock.connect(addr)?;
    sock.set_read_timeout(Some(Duration::from_millis(5)))?;
    epoch();
    let sync = Arc::new(Mutex::new(Sync::default()));
    let shared = sync.clone();
    std::thread::Builder::new()
        .name("clock-client".into())
        .spawn(move || {
            let start = Instant::now();
            let mut seq = 0u32;
            let mut next = Instant::now();
            let mut buf = [0u8; 64];
            loop {
                if Instant::now() >= next {
                    let mut ping = [0u8; 17];
                    ping[..4].copy_from_slice(MAGIC);
                    ping[4] = 1;
                    ping[5..9].copy_from_slice(&seq.to_le_bytes());
                    ping[9..17].copy_from_slice(&now_us().to_le_bytes());
                    seq = seq.wrapping_add(1);
                    if sock.send(&ping).is_ok() {
                        shared.lock().unwrap().sent += 1;
                    }
                    let every = if start.elapsed() < Duration::from_secs(1) {
                        20
                    } else {
                        100
                    };
                    next += Duration::from_millis(every);
                }
                let Ok(n) = sock.recv(&mut buf) else { continue };
                let back = now_us();
                if n < 25 || &buf[..4] != MAGIC || buf[4] != 2 {
                    continue;
                }
                let sent = u64::from_le_bytes(buf[9..17].try_into().unwrap());
                let remote = u64::from_le_bytes(buf[17..25].try_into().unwrap());
                let rtt = back.saturating_sub(sent) as f64 / 1000.0;
                let mid = (sent + back) as f64 / 2000.0;
                let s = Sample {
                    at: back as f64 / 1000.0,
                    rtt,
                    offset: remote as f64 / 1000.0 - mid,
                };
                shared.lock().unwrap().add(s);
            }
        })?;
    Ok(sync)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_shortest_round_trip_and_forgets_old() {
        let mut s = Sync::default();
        s.add(Sample {
            at: 0.0,
            rtt: 1.0,
            offset: 5.0,
        });
        s.add(Sample {
            at: 1.0,
            rtt: 4.0,
            offset: 9.0,
        });
        assert_eq!(s.best().unwrap().offset, 5.0);
        s.add(Sample {
            at: 20_000.0,
            rtt: 3.0,
            offset: 7.0,
        });
        assert_eq!(s.best().unwrap().offset, 7.0);
    }

    #[test]
    fn loopback_offset_is_near_zero() {
        // Same process, same clock: the offset must come out within the round trip.
        let port = 47_000 + (std::process::id() % 1000) as u16;
        // Loopback only: no firewall prompt.
        serve(IpAddr::from([127, 0, 0, 1]), port).unwrap();
        let sync = start_client(format!("127.0.0.1:{port}").parse().unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while sync.lock().unwrap().received < 10 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let best = sync.lock().unwrap().best().expect("pongs");
        assert!(best.offset.abs() <= best.rtt / 2.0 + 0.01, "{best:?}");
    }
}
