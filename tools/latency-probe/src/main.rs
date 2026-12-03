//! latency-probe: glass-to-glass latency of any remote-desktop app, measured from pixels.
//!
//!   latency-probe show  [--port 47960] [--bind ip] [--fullscreen] [--seconds N]   on the remote
//!   latency-probe watch <remote-ip> [--port 47960] [--seconds 30] [--csv out.csv] [--monitor 0]
//!                                                                     on the viewer
//!   latency-probe self-test
//!
//! See docs/LATENCY.md.

// Pinging and reading the screen are only used by `watch`, which is Windows-only for now.
#[cfg_attr(not(windows), allow(dead_code))]
mod clock;
mod code;
mod selftest;
mod show;
#[cfg_attr(not(windows), allow(dead_code))]
mod watch;

#[cfg(windows)]
mod capture_windows;

use std::net::{SocketAddr, ToSocketAddrs};

use anyhow::{Context, bail};

const DEFAULT_PORT: u16 = 47960;

const USAGE: &str = "\
latency-probe: glass-to-glass latency of any remote-desktop app, measured from pixels

  latency-probe show [--port 47960] [--bind 0.0.0.0] [--fullscreen] [--seconds N]
      On the remote computer (the one being viewed). Draws its clock as a time code every
      refresh and answers clock pings on UDP --port. F toggles fullscreen, Esc/Q quits;
      --seconds closes it by itself.

  latency-probe watch <remote-ip> [--port 47960] [--seconds 30] [--csv out.csv] [--monitor 0]
      On the viewing computer, while the app under test shows the remote screen. Reads the
      time code off this screen and prints latency per second and a summary. Windows only.

  latency-probe self-test
      Draws codes, blurs, scales and JPEG-mangles them, and checks they still read back.

See docs/LATENCY.md for how to compare apps.";

struct Args(Vec<String>);

impl Args {
    /// Removes `--name value` and returns the value.
    fn value(&mut self, name: &str) -> anyhow::Result<Option<String>> {
        match self.0.iter().position(|a| a == name) {
            Some(i) if i + 1 < self.0.len() => {
                let v = self.0.remove(i + 1);
                self.0.remove(i);
                Ok(Some(v))
            }
            Some(_) => bail!("{name} needs a value"),
            None => Ok(None),
        }
    }

    fn parsed<T: std::str::FromStr>(&mut self, name: &str) -> anyhow::Result<Option<T>>
    where
        T::Err: std::fmt::Display,
    {
        self.value(name)?
            .map(|v| {
                v.parse::<T>()
                    .map_err(|e| anyhow::anyhow!("{name} {v}: {e}"))
            })
            .transpose()
    }

    /// Removes `--name` and says whether it was there.
    fn flag(&mut self, name: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|a| a != name);
        self.0.len() != before
    }

    fn done(self) -> anyhow::Result<()> {
        if let Some(extra) = self.0.first() {
            bail!("unexpected argument: {extra}\n\n{USAGE}");
        }
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    let mut raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || raw.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    let command = raw.remove(0);
    let mut args = Args(raw);
    match command.as_str() {
        "show" => {
            let port = args.parsed("--port")?.unwrap_or(DEFAULT_PORT);
            let bind = args
                .parsed("--bind")?
                .unwrap_or(std::net::IpAddr::from([0, 0, 0, 0]));
            let seconds = args.parsed("--seconds")?;
            let fullscreen = args.flag("--fullscreen");
            args.done()?;
            show::main(show::Options {
                bind,
                port,
                fullscreen,
                seconds,
            })
        }
        "watch" => {
            let port = args.parsed("--port")?.unwrap_or(DEFAULT_PORT);
            let seconds = args.parsed("--seconds")?.unwrap_or(30.0);
            let csv = args.value("--csv")?.map(Into::into);
            let monitor = args.parsed("--monitor")?.unwrap_or(0);
            if args.0.is_empty() {
                bail!("watch needs the remote computer's address\n\n{USAGE}");
            }
            let host = args.0.remove(0);
            args.done()?;
            let addr: SocketAddr = (host.as_str(), port)
                .to_socket_addrs()
                .with_context(|| format!("can't resolve {host}"))?
                .next()
                .with_context(|| format!("no address for {host}"))?;
            watch::main(watch::Options {
                addr,
                seconds,
                csv,
                monitor,
            })
        }
        "self-test" => {
            args.done()?;
            selftest::main()
        }
        other => bail!("unknown command: {other}\n\n{USAGE}"),
    }
}
