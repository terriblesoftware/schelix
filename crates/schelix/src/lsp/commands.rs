//! `workspace/executeCommand` handlers.
//!
//! | command              | arguments                 |
//! |----------------------|---------------------------|
//! | `schelix.evalBlock`  | path, line [, selection first line, selection last line] |
//! | `schelix.evalLine`   | path, line                |
//! | `schelix.evalLines`  | path, first line, last line |
//! | `schelix.eval`       | code                      |
//! | `schelix.stop`       |                           |
//! | `schelix.recompile`  |                           |
//! | `schelix.ping`       |                           |
//!
//! Lines are 1-based, as Helix's `%{cursor_line}` etc. expand. The path is
//! Helix's `%{buffer_name}`. The code is taken from the editor's copy of the
//! buffer, so unsaved changes are evaluated too.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Result};
use lsp_types::{MessageType, Url};
use serde_json::Value;

use super::docs::EvalError;
use super::Ctx;
use crate::osc::{self, Reply};
use crate::region::{self, Region};

pub const EVAL_BLOCK: &str = "schelix.evalBlock";
pub const EVAL_LINE: &str = "schelix.evalLine";
pub const EVAL_LINES: &str = "schelix.evalLines";
pub const EVAL: &str = "schelix.eval";
pub const STOP: &str = "schelix.stop";
pub const RECOMPILE: &str = "schelix.recompile";
pub const PING: &str = "schelix.ping";

pub const ALL: &[&str] = &[
    EVAL_BLOCK, EVAL_LINE, EVAL_LINES, EVAL, STOP, RECOMPILE, PING,
];

/// Longest message we put in the statusline.
const STATUS_MAX: usize = 200;

pub fn execute(ctx: &Ctx, command: String, args: Vec<Value>) {
    if let Err(err) = dispatch(ctx, &command, &args) {
        ctx.show(MessageType::ERROR, format!("{command}: {err:#}"));
    }
}

fn dispatch(ctx: &Ctx, command: &str, args: &[Value]) -> Result<()> {
    match command {
        EVAL_BLOCK | EVAL_LINE | EVAL_LINES => {
            let path = string_arg(args, 0, "path")?;
            let line = line_arg(args, 1, "line")?;
            let target = resolve(ctx, &path)?;
            let region = match command {
                EVAL_LINE => region::line_region(&target.text, line),
                EVAL_LINES => {
                    let last = line_arg(args, 2, "last line")?;
                    region::lines_region(&target.text, line, last)
                }
                // evalBlock may get the selection's lines: a selection over
                // several lines (e.g. after `x x`) is evaluated as those lines
                _ => match (args.get(2), args.get(3)) {
                    (Some(_), Some(_)) => {
                        let first = line_arg(args, 2, "selection first line")?;
                        let last = line_arg(args, 3, "selection last line")?;
                        if first == last {
                            region::block_region(&target.text, line)
                        } else {
                            region::lines_region(&target.text, first, last)
                        }
                    }
                    _ => region::block_region(&target.text, line),
                },
            };
            let Some(region) = region else {
                ctx.show(MessageType::INFO, "nothing to evaluate");
                return Ok(());
            };
            let code = region.text(&target.text).to_owned();
            spawn_eval(ctx, code, Some((target, region)));
        }
        EVAL => {
            let code = string_arg(args, 0, "code")?;
            spawn_eval(ctx, code, None);
        }
        STOP => spawn_request(ctx, osc::stop, |ctx, _| {
            clear_all_errors(ctx);
            ctx.show(MessageType::INFO, "■ stopped");
        }),
        RECOMPILE => spawn_request(ctx, osc::recompile, |ctx, _| {
            clear_all_errors(ctx);
            ctx.show(MessageType::INFO, "recompiling class library…");
        }),
        PING => spawn_request(ctx, osc::ping, |ctx, reply| match reply {
            Reply::Pong(info) => {
                let (typ, message) = pong_message(&info);
                ctx.show(typ, message);
            }
            other => ctx.show(MessageType::WARNING, format!("unexpected reply {other:?}")),
        }),
        other => bail!("unknown command {other}"),
    }
    Ok(())
}

/// Sends a request without code on a thread; `on_reply` handles the answer.
fn spawn_request(
    ctx: &Ctx,
    request: fn(&osc::Settings) -> Result<Reply>,
    on_reply: fn(&Ctx, Reply),
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || match request(&ctx.osc) {
        Ok(reply) => on_reply(&ctx, reply),
        Err(err) => ctx.show(MessageType::ERROR, format!("{err:#}")),
    });
}

/// What a ping answer means for the user, flagging a Schelix class that does
/// not match this binary (`schelix install` updates it).
fn pong_message(info: &str) -> (MessageType, String) {
    let mut parts = info.split_whitespace();
    let version = parts.next().unwrap_or("?");
    let port = parts.next().unwrap_or("?");
    let ours = env!("CARGO_PKG_VERSION");
    if version == ours {
        (
            MessageType::INFO,
            format!("sclang is up (Schelix {version}, port {port})"),
        )
    } else {
        (
            MessageType::WARNING,
            format!(
                "sclang is up (port {port}), but its Schelix class is {version} and \
                 schelix is {ours}: run `schelix install` and restart sclang"
            ),
        )
    }
}

/// The document to evaluate from.
struct Target {
    /// The open document and its version when the code was taken, or `None`
    /// when the file is not open in the editor and was read from disk.
    doc: Option<(Url, u64)>,
    path: Option<PathBuf>,
    text: String,
}

fn resolve(ctx: &Ctx, path: &str) -> Result<Target> {
    {
        let docs = ctx.docs.lock().unwrap();
        if let Some(uri) = docs.find_by_path(path) {
            let doc = docs.get(uri).expect("found uri");
            return Ok(Target {
                doc: Some((uri.clone(), doc.version)),
                path: doc.path.clone(),
                text: doc.text.clone(),
            });
        }
    }
    // Not open (or not synced yet): fall back to the file on disk.
    let file = expand_tilde(path);
    let text = std::fs::read_to_string(&file)
        .map_err(|err| anyhow!("{path} is not open in the editor and can't be read: {err}"))?;
    Ok(Target {
        doc: None,
        path: std::fs::canonicalize(&file).ok(),
        text,
    })
}

/// `~/x` → `$HOME/x`, as Helix abbreviates paths outside its working directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

fn spawn_eval(ctx: &Ctx, code: String, source: Option<(Target, Region)>) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let file = source.as_ref().and_then(|(t, _)| t.path.clone());
        let reply = osc::eval(&ctx.osc, &code, file.as_deref());
        // where to put (or clear) diagnostics: only an open document
        let place = source.and_then(|(t, r)| Some((t.doc?, r)));
        match reply {
            Ok(Reply::Ok(result)) => {
                update_errors(&ctx, place, None);
                ctx.show(MessageType::INFO, status_line(&format!("-> {result}")));
            }
            Ok(Reply::ParseError) => {
                let message = "parse error (details in the sclang post window)";
                update_errors(&ctx, place, Some(message.into()));
                ctx.show(MessageType::ERROR, message);
            }
            Ok(Reply::RuntimeError(message)) => {
                ctx.show(MessageType::ERROR, status_line(&message));
                update_errors(&ctx, place, Some(message));
            }
            Ok(other) => ctx.show(MessageType::WARNING, format!("unexpected reply {other:?}")),
            Err(err) => ctx.show(MessageType::ERROR, format!("{err:#}")),
        }
    });
}

/// Records `error` on the evaluated lines, or clears errors there after a
/// successful evaluation. Skipped if the document changed meanwhile: the
/// lines may not be the evaluated ones any more.
fn update_errors(ctx: &Ctx, place: Option<((Url, u64), Region)>, error: Option<String>) {
    let Some(((uri, version), r)) = place else {
        return;
    };
    let changed = {
        let mut docs = ctx.docs.lock().unwrap();
        let Some(doc) = docs.get_mut(&uri).filter(|d| d.version == version) else {
            return;
        };
        match error {
            Some(message) => {
                doc.add_error(EvalError {
                    start_line: r.start_line,
                    end_line: r.end_line,
                    message,
                });
                true
            }
            None => doc.clear_errors(r.start_line, r.end_line),
        }
    };
    if changed {
        ctx.publish(&uri);
    }
}

fn clear_all_errors(ctx: &Ctx) {
    let uris = {
        let mut docs = ctx.docs.lock().unwrap();
        let uris = docs.uris_with_errors();
        for uri in &uris {
            if let Some(doc) = docs.get_mut(uri) {
                doc.errors.clear();
            }
        }
        uris
    };
    for uri in uris {
        ctx.publish(&uri);
    }
}

/// First line, trimmed to fit the statusline.
fn status_line(message: &str) -> String {
    let first = message
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let more = message.trim().lines().count() > 1;
    let mut out: String = first.chars().take(STATUS_MAX).collect();
    if more || first.chars().count() > STATUS_MAX {
        out.push_str(" …");
    }
    out
}

fn string_arg(args: &[Value], i: usize, name: &str) -> Result<String> {
    match args.get(i) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        Some(other) => bail!("argument {} ({name}) must be a string, got {other}", i + 1),
        None => bail!("missing argument {} ({name})", i + 1),
    }
}

/// A 1-based line number argument, returned 0-based.
fn line_arg(args: &[Value], i: usize, name: &str) -> Result<usize> {
    let parsed = match args.get(i) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    };
    match parsed {
        Some(n) if n >= 1 => Ok(n as usize - 1),
        _ => bail!(
            "argument {} ({name}) must be a line number (1 or more)",
            i + 1
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line_is_one_line() {
        assert_eq!(status_line("-> a Synth"), "-> a Synth");
        assert_eq!(
            status_line("Message 'foo' not understood.\nRECEIVER:\n   nil"),
            "Message 'foo' not understood. …"
        );
        assert_eq!(
            status_line(&"x".repeat(300)).chars().count(),
            STATUS_MAX + 2
        );
    }

    #[test]
    fn argument_parsing() {
        let args = vec![Value::from("a.scd"), Value::from(3), Value::from(" 4")];
        assert_eq!(string_arg(&args, 0, "p").unwrap(), "a.scd");
        assert_eq!(line_arg(&args, 1, "l").unwrap(), 2);
        assert_eq!(line_arg(&args, 2, "c").unwrap(), 3);
        assert!(line_arg(&args, 3, "x").is_err());
        assert!(line_arg(&[Value::from(-1)], 0, "x").is_err());
        assert!(line_arg(&[Value::from(0)], 0, "x").is_err());
        assert!(line_arg(&[Value::from(1.5)], 0, "x").is_err());
    }

    #[test]
    fn pong_flags_version_mismatch() {
        let ours = env!("CARGO_PKG_VERSION");
        let (typ, msg) = pong_message(&format!("{ours} 57121"));
        assert_eq!(typ, MessageType::INFO);
        assert!(msg.contains("port 57121"), "{msg}");
        let (typ, msg) = pong_message("0.0.0 57120");
        assert_eq!(typ, MessageType::WARNING);
        assert!(msg.contains("schelix install"), "{msg}");
    }

    #[test]
    fn tilde_expands_to_home() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand_tilde("~/a.scd"), PathBuf::from(home).join("a.scd"));
        assert_eq!(expand_tilde("a/~/b"), PathBuf::from("a/~/b"));
    }
}
