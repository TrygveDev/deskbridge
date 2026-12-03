//! `latency-probe watch`: on the viewing computer, reads the remote's time code off this
//! screen and works out how old it is.
//!
//! latency = when this screen presented the frame − when the remote drew the code, the
//! remote's time brought onto this clock with the ping offset.

use std::net::SocketAddr;
use std::path::PathBuf;

/// The time code's value wraps every 2^24 ms.
const WRAP: f64 = (1u64 << crate::code::VALUE_BITS) as f64;
/// Latencies outside this are misreads (or a clock that isn't synced), not samples.
const PLAUSIBLE_MS: std::ops::RangeInclusive<f64> = -20.0..=10_000.0;

pub struct Options {
    pub addr: SocketAddr,
    pub seconds: f64,
    pub csv: Option<PathBuf>,
    pub monitor: usize,
}

/// Latency of a frame showing code `value`, presented here at `local_ms`, given the clock
/// offset (remote − local). The code holds the remote's whole ms, so it was drawn half a ms
/// after `value` on average.
pub fn latency(value: u32, local_ms: f64, offset_ms: f64) -> f64 {
    let remote_now = (local_ms + offset_ms).rem_euclid(WRAP);
    let mut d = remote_now - (value as f64 + 0.5);
    if d > WRAP / 2.0 {
        d -= WRAP;
    } else if d < -WRAP / 2.0 {
        d += WRAP;
    }
    d
}

pub fn plausible(latency_ms: f64) -> bool {
    PLAUSIBLE_MS.contains(&latency_ms)
}

/// Median, p95, min, max and mean of `v` (nearest-rank percentiles).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub median: f64,
    pub p95: f64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
}

pub fn summarize(v: &[f64]) -> Option<Summary> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let rank = |p: f64| s[((p * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1];
    Some(Summary {
        n: s.len(),
        median: rank(0.5),
        p95: rank(0.95),
        min: s[0],
        max: s[s.len() - 1],
        mean: s.iter().sum::<f64>() / s.len() as f64,
    })
}

#[cfg(not(windows))]
pub fn main(_: Options) -> anyhow::Result<()> {
    anyhow::bail!(
        "`watch` reads the screen with DXGI Desktop Duplication, so for now it runs on Windows only. \
         Watch from a Windows PC (`show` runs anywhere); see docs/LATENCY.md."
    )
}

#[cfg(windows)]
pub fn main(opts: Options) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    use crate::capture_windows::Capture;
    use crate::clock;
    use crate::code::{self, Region};

    let sync = clock::start_client(opts.addr)?;
    // Wait for the first answers, then give the fast pings their second.
    let asked = Instant::now();
    while sync.lock().unwrap().best().is_none() {
        if asked.elapsed() > Duration::from_secs(3) {
            anyhow::bail!(
                "no answer from `latency-probe show` at {} (is it running there? is UDP {} allowed through its firewall?)",
                opts.addr,
                opts.addr.port()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(1000).saturating_sub(asked.elapsed()));
    let first = sync.lock().unwrap().best().unwrap();
    println!(
        "clock: remote − local = {:+.1} ms, best round trip {:.2} ms (so ±{:.2} ms)",
        first.offset,
        first.rtt,
        first.rtt / 2.0
    );

    let mut cap = Capture::new(opts.monitor)?;
    println!(
        "capturing monitor {} ({}, {}×{}) for {} s; looking for the time code…",
        opts.monitor, cap.name, cap.width, cap.height, opts.seconds
    );
    let mut csv = match &opts.csv {
        Some(p) => {
            let mut f = std::io::BufWriter::new(
                std::fs::File::create(p)
                    .map_err(|e| anyhow::anyhow!("can't write {}: {e}", p.display()))?,
            );
            writeln!(
                f,
                "local_ms,remote_code_ms,latency_ms,clock_offset_ms,clock_rtt_ms"
            )?;
            Some(f)
        }
        None => None,
    };

    let start = Instant::now();
    let end = start + Duration::from_secs_f64(opts.seconds);
    let mut region: Option<Region> = None;
    let mut misses = 0u32;
    let mut last_value: Option<u32> = None;
    let (mut frames, mut read, mut implausible) = (0u64, 0u64, 0u64);
    let mut all = Vec::new();
    let mut second = Vec::new();
    let (mut second_frames, mut second_read) = (0u64, 0u64);
    let mut next_report = start + Duration::from_secs(1);

    while Instant::now() < end {
        // Read the frame: the tracked region if we have one, else search all of it.
        let got = cap.next(50, region, |img, grab| {
            let found = match region {
                Some(r) => code::read_region(
                    img,
                    Region {
                        x: 0,
                        y: 0,
                        w: r.w,
                        h: r.h,
                    },
                    5,
                )
                .map(|v| (v, None)),
                None => code::search(img, 4).map(|(v, r)| (v, Some(r))),
            };
            (found, grab.t_ms)
        })?;
        if let Some((found, t_ms)) = got {
            frames += 1;
            second_frames += 1;
            match found {
                Some((value, new_region)) => {
                    misses = 0;
                    read += 1;
                    second_read += 1;
                    if let Some(r) = new_region {
                        println!(
                            "found the time code at ({}, {}), {}×{} px",
                            r.x, r.y, r.w, r.h
                        );
                        region = Some(r);
                    }
                    // Each code counts once: when it first appears.
                    if last_value != Some(value) {
                        last_value = Some(value);
                        let best = sync.lock().unwrap().best().unwrap();
                        let l = latency(value, t_ms, best.offset);
                        if plausible(l) {
                            all.push(l);
                            second.push(l);
                            if let Some(f) = csv.as_mut() {
                                writeln!(
                                    f,
                                    "{:.3},{:.3},{:.3},{:.3},{:.3}",
                                    t_ms,
                                    t_ms + best.offset - l,
                                    l,
                                    best.offset,
                                    best.rtt
                                )?;
                            }
                        } else {
                            implausible += 1;
                        }
                    }
                }
                None => {
                    misses += 1;
                    if region.is_some() && misses >= 10 {
                        println!("lost the time code; searching the whole screen");
                        region = None;
                    }
                }
            }
        }
        if Instant::now() >= next_report {
            let s = start.elapsed().as_secs();
            let rate = if second_frames > 0 {
                100.0 * second_read as f64 / second_frames as f64
            } else {
                0.0
            };
            match summarize(&second) {
                Some(m) => println!(
                    "{s:>3} s  {:>4} new codes  median {:>6.1}  p95 {:>6.1}  min {:>6.1}  max {:>6.1} ms   read {rate:>3.0}% of {second_frames} frames",
                    m.n, m.median, m.p95, m.min, m.max
                ),
                None => println!("{s:>3} s  no time code read ({second_frames} frames captured)"),
            }
            second.clear();
            second_frames = 0;
            second_read = 0;
            next_report += Duration::from_secs(1);
        }
    }
    if let Some(mut f) = csv {
        f.flush()?;
    }

    let sync = sync.lock().unwrap();
    let best = sync.best().unwrap();
    println!();
    println!("summary, {:.0} s:", opts.seconds);
    match summarize(&all) {
        Some(m) => {
            println!("  samples        {} (new codes seen)", m.n);
            println!(
                "  latency        median {:.1} ms, p95 {:.1} ms, mean {:.1} ms",
                m.median, m.p95, m.mean
            );
            println!("                 min {:.1} ms, max {:.1} ms", m.min, m.max);
        }
        None => println!(
            "  no samples: the time code was never read. Is the remote's `show` window on this monitor?"
        ),
    }
    let rate = if frames > 0 {
        100.0 * read as f64 / frames as f64
    } else {
        0.0
    };
    println!(
        "  decoded        {rate:.1}% of {frames} captured frames ({implausible} implausible reads dropped)"
    );
    println!(
        "  frames missed  {} (presented while we were busy)",
        cap.missed
    );
    println!(
        "  clock          offset {:+.2} ms, best round trip {:.2} ms (±{:.2} ms), {}/{} pongs",
        best.offset,
        best.rtt,
        best.rtt / 2.0,
        sync.received,
        sync.sent
    );
    if let Some(p) = &opts.csv {
        println!("  csv            {}", p.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_unwraps() {
        // Remote is 1000 ms ahead; code drawn at remote 5000, shown here at local 4012.
        assert!((latency(5000, 4012.0, 1000.0) - 11.5).abs() < 1e-9);
        // Across the wrap.
        let v = (WRAP as u32) - 3;
        assert!((latency(v, WRAP + 5.0, 0.0) - 7.5).abs() < 1e-9);
        // Slightly negative (clock error) stays slightly negative.
        assert!((latency(100, 99.0, 0.0) + 1.5).abs() < 1e-9);
        assert!(!plausible(latency(100, 100_000.0, 0.0)));
    }

    #[test]
    fn summary_percentiles() {
        let v: Vec<f64> = (1..=100).map(|i| i as f64).collect();
        let s = summarize(&v).unwrap();
        assert_eq!(
            (s.n, s.median, s.p95, s.min, s.max),
            (100, 50.0, 95.0, 1.0, 100.0)
        );
        assert!(summarize(&[]).is_none());
    }
}
