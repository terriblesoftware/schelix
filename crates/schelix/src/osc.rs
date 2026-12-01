//! OSC client talking to the `Schelix` class running inside sclang.
//!
//! Every request uses a fresh UDP socket bound to an ephemeral loopback port, so
//! the reply (sclang answers to the sender's address) can only belong to it.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use rosc::{OscMessage, OscPacket, OscType};

/// Where to find sclang and how long to wait for it.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Overrides the port from the state file.
    pub port: Option<u16>,
    /// Overrides the default state file location.
    pub state_file: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: None,
            state_file: None,
            timeout: Duration::from_secs(3),
        }
    }
}

/// What sclang answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Evaluated fine; payload is the printed result.
    Ok(String),
    /// The code did not compile. sclang posted the details to its post window.
    ParseError,
    /// The code threw; payload is the error message.
    RuntimeError(String),
    /// Answer to a ping: "<version> <port>".
    Pong(String),
}

#[derive(Debug, Clone)]
struct Target {
    addr: SocketAddr,
    token: String,
}

/// Default state file: `$XDG_STATE_HOME/schelix/state` or `~/.local/state/schelix/state`.
/// Must match `Schelix.stateDir` in Schelix.sc.
pub fn default_state_file() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".local/state"),
    };
    Some(base.join("schelix/state"))
}

fn parse_state(contents: &str) -> Result<(u16, String)> {
    let mut parts = contents.split_whitespace();
    let port = parts.next().ok_or_else(|| anyhow!("empty state file"))?;
    let port: u16 = port
        .parse()
        .with_context(|| format!("invalid port {port:?}"))?;
    let token = parts
        .next()
        .ok_or_else(|| anyhow!("state file has no token"))?;
    Ok((port, token.to_owned()))
}

fn load_target(settings: &Settings) -> Result<Target> {
    let path = settings
        .state_file
        .clone()
        .or_else(default_state_file)
        .ok_or_else(|| anyhow!("cannot determine the schelix state file location"))?;
    let contents = read_state(&path)?;
    let (port, token) = parse_state(&contents)
        .with_context(|| format!("malformed state file {}", path.display()))?;
    let port = settings.port.unwrap_or(port);
    Ok(Target {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        token,
    })
}

fn read_state(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            anyhow!(
                "sclang with Schelix has not been started (no {}). \
                 Start sclang after installing the Schelix class (`schelix install`).",
                path.display()
            )
        } else {
            anyhow!("cannot read {}: {err}", path.display())
        }
    })
}

static NEXT_ID: AtomicI32 = AtomicI32::new(1);

fn next_id() -> i32 {
    // mix in the pid so concurrent CLI invocations don't share ids
    let base = (std::process::id() as i32 & 0x7fff) << 16;
    base | (NEXT_ID.fetch_add(1, Ordering::Relaxed) & 0xffff)
}

/// Builds the OSC message for a request. Exposed for tests.
pub fn encode_request(path: &str, id: i32, token: &str, extra: Vec<OscType>) -> Result<Vec<u8>> {
    let mut args = vec![OscType::Int(id), OscType::String(token.to_owned())];
    args.extend(extra);
    let packet = OscPacket::Message(OscMessage {
        addr: path.to_owned(),
        args,
    });
    rosc::encoder::encode(&packet).map_err(|err| anyhow!("OSC encode failed: {err:?}"))
}

/// Parses a `/schelix/reply id status payload` message. Returns `None` for
/// packets that are not a reply to `want_id`.
pub fn decode_reply(bytes: &[u8], want_id: i32) -> Result<Option<Reply>> {
    let (_, packet) =
        rosc::decoder::decode_udp(bytes).map_err(|err| anyhow!("OSC decode failed: {err:?}"))?;
    let OscPacket::Message(msg) = packet else {
        return Ok(None);
    };
    if msg.addr != "/schelix/reply" {
        return Ok(None);
    }
    let mut args = msg.args.into_iter();
    match args.next() {
        Some(OscType::Int(id)) if id == want_id => {}
        _ => return Ok(None),
    }
    let status = osc_string(args.next()).unwrap_or_default();
    let payload = osc_string(args.next()).unwrap_or_default();
    Ok(Some(match status.as_str() {
        "ok" => Reply::Ok(payload),
        "parse_error" => Reply::ParseError,
        "runtime_error" => Reply::RuntimeError(payload),
        "pong" => Reply::Pong(payload),
        other => bail!("unexpected reply status {other:?}"),
    }))
}

fn osc_string(arg: Option<OscType>) -> Option<String> {
    match arg? {
        OscType::String(s) => Some(s),
        OscType::Blob(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        other => Some(format!("{other:?}")),
    }
}

/// Max UDP payload; sclang can't receive more in one datagram.
const MAX_PACKET: usize = 65_000;

fn request(settings: &Settings, path: &str, extra: Vec<OscType>) -> Result<Reply> {
    let target = load_target(settings)?;
    let id = next_id();
    let bytes = encode_request(path, id, &target.token, extra)?;
    if bytes.len() > MAX_PACKET {
        bail!(
            "code too large to send in one OSC packet ({} bytes)",
            bytes.len()
        );
    }
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).context("binding UDP socket")?;
    socket
        .send_to(&bytes, target.addr)
        .context("sending to sclang")?;

    let deadline = Instant::now() + settings.timeout;
    let mut buf = vec![0u8; 65_536];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!(
                "no answer from sclang on port {} within {:.1}s \
                 (busy evaluating, or not running with Schelix?)",
                target.addr.port(),
                settings.timeout.as_secs_f64()
            );
        }
        socket.set_read_timeout(Some(remaining))?;
        match socket.recv_from(&mut buf) {
            Ok((len, _from)) => {
                if let Some(reply) = decode_reply(&buf[..len], id)? {
                    return Ok(reply);
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            // ECONNREFUSED on loopback: nothing listens on the port
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                bail!("sclang is not listening on port {}", target.addr.port())
            }
            Err(err) => return Err(err).context("receiving from sclang"),
        }
    }
}

/// Evaluate `code` in sclang. `file` becomes `thisProcess.nowExecutingPath`.
pub fn eval(settings: &Settings, code: &str, file: Option<&Path>) -> Result<Reply> {
    let file = file
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    request(
        settings,
        "/schelix/eval",
        vec![
            OscType::String(file),
            OscType::Blob(code.as_bytes().to_vec()),
        ],
    )
}

/// Cmd-. : stop all sound, routines and patterns.
pub fn stop(settings: &Settings) -> Result<Reply> {
    request(settings, "/schelix/stop", vec![])
}

pub fn recompile(settings: &Settings) -> Result<Reply> {
    request(settings, "/schelix/recompile", vec![])
}

pub fn ping(settings: &Settings) -> Result<Reply> {
    request(settings, "/schelix/ping", vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_file_parsing() {
        assert_eq!(parse_state("57120 abc\n").unwrap(), (57120, "abc".into()));
        assert!(parse_state("").is_err());
        assert!(parse_state("57120").is_err());
        assert!(parse_state("x abc").is_err());
    }

    fn reply_bytes(args: Vec<OscType>) -> Vec<u8> {
        rosc::encoder::encode(&OscPacket::Message(OscMessage {
            addr: "/schelix/reply".into(),
            args,
        }))
        .unwrap()
    }

    #[test]
    fn decodes_replies() {
        let ok = reply_bytes(vec![OscType::Int(7), "ok".into(), "a Synth".into()]);
        assert_eq!(
            decode_reply(&ok, 7).unwrap(),
            Some(Reply::Ok("a Synth".into()))
        );
        assert_eq!(decode_reply(&ok, 8).unwrap(), None, "other id is ignored");

        let err = reply_bytes(vec![OscType::Int(1), "runtime_error".into(), "boom".into()]);
        assert_eq!(
            decode_reply(&err, 1).unwrap(),
            Some(Reply::RuntimeError("boom".into()))
        );

        let parse = reply_bytes(vec![OscType::Int(1), "parse_error".into(), "".into()]);
        assert_eq!(decode_reply(&parse, 1).unwrap(), Some(Reply::ParseError));

        // Schelix sends payloads as blobs; bytes that aren't UTF-8 must not
        // make the whole reply undecodable
        let blob = reply_bytes(vec![
            OscType::Int(2),
            "ok".into(),
            OscType::Blob(b"\xc3\xbc \xc3".to_vec()),
        ]);
        assert_eq!(
            decode_reply(&blob, 2).unwrap(),
            Some(Reply::Ok("ü \u{fffd}".into()))
        );
    }

    #[test]
    fn round_trip_against_fake_sclang() {
        // a fake sclang that answers evals with the code it received
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("schelix-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let state = dir.join("state");
        fs::write(&state, format!("{port} secret\n")).unwrap();

        let handle = std::thread::spawn(move || {
            let mut buf = [0u8; 65_536];
            let (len, from) = server.recv_from(&mut buf).unwrap();
            let (_, OscPacket::Message(msg)) = rosc::decoder::decode_udp(&buf[..len]).unwrap()
            else {
                panic!("expected message")
            };
            assert_eq!(msg.addr, "/schelix/eval");
            let OscType::Int(id) = msg.args[0] else {
                panic!()
            };
            assert_eq!(msg.args[1], OscType::String("secret".into()));
            assert_eq!(msg.args[2], OscType::String("/x.scd".into()));
            let OscType::Blob(code) = &msg.args[3] else {
                panic!()
            };
            let answer = reply_bytes(vec![
                OscType::Int(id),
                "ok".into(),
                String::from_utf8(code.clone()).unwrap().into(),
            ]);
            server.send_to(&answer, from).unwrap();
        });

        let settings = Settings {
            state_file: Some(state),
            ..Default::default()
        };
        let reply = eval(&settings, "1 + 1 // ünïcode", Some(Path::new("/x.scd"))).unwrap();
        assert_eq!(reply, Reply::Ok("1 + 1 // ünïcode".into()));
        handle.join().unwrap();
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn missing_state_file_explains_itself() {
        let settings = Settings {
            state_file: Some(PathBuf::from("/nonexistent/schelix/state")),
            ..Default::default()
        };
        let err = ping(&settings).unwrap_err().to_string();
        assert!(err.contains("has not been started"), "{err}");
    }
}
