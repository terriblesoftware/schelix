//! schelix: SuperCollider evaluation for Helix.
//!
//! The `Schelix` class inside a running sclang listens for OSC; this binary is
//! both the language server Helix talks to (`schelix lsp`) and a CLI for
//! scripts and `:pipe-to` (`schelix send`, `schelix stop`, ...).

mod lsp;
mod osc;
mod region;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};

use osc::Reply;

const SCHELIX_SC: &str = include_str!("../../../sc/Schelix/Schelix.sc");
const SCHELIX_SCHELP: &str = include_str!("../../../sc/Schelix/HelpSource/Classes/Schelix.schelp");

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// sclang port (default: read from the state file written by Schelix).
    #[arg(long, global = true)]
    port: Option<u16>,
    /// Seconds to wait for sclang to answer.
    #[arg(long, global = true, default_value = "3", value_parser = parse_timeout)]
    timeout: Duration,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the language server on stdio (configure this in Helix).
    Lsp,
    /// Evaluate code read from stdin, e.g. Helix `:pipe-to schelix send`.
    Send {
        /// Value for `thisProcess.nowExecutingPath`.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Evaluate the given code.
    Eval { code: String },
    /// Evaluate the ( … ) block around LINE (1-based) of a file, or that line.
    EvalBlock {
        file: PathBuf,
        #[arg(value_parser = clap::value_parser!(u64).range(1..))]
        line: u64,
    },
    /// Stop all sound, routines and patterns (Cmd-.).
    Stop,
    /// Recompile the class library.
    Recompile,
    /// Check that sclang is reachable.
    Ping,
    /// Install the Schelix class into SuperCollider's user Extensions folder.
    Install {
        /// Extensions directory (default: the platform's user Extensions dir).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("schelix: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let settings = osc::Settings {
        port: cli.port,
        timeout: cli.timeout,
        ..Default::default()
    };
    let reply = match cli.command {
        Command::Lsp => {
            lsp::run()?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Install { dir } => {
            install(dir)?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Send { file } => {
            let mut code = String::new();
            std::io::stdin()
                .read_to_string(&mut code)
                .context("reading stdin")?;
            if code.trim().is_empty() {
                return Ok(ExitCode::SUCCESS);
            }
            osc::eval(&settings, &code, file.as_deref())?
        }
        Command::Eval { code } => osc::eval(&settings, &code, None)?,
        Command::EvalBlock { file, line } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            let Some(region) = region::block_region(&text, line as usize - 1) else {
                return Ok(ExitCode::SUCCESS);
            };
            let abs = std::fs::canonicalize(&file).unwrap_or(file);
            osc::eval(&settings, region.text(&text), Some(&abs))?
        }
        Command::Stop => osc::stop(&settings)?,
        Command::Recompile => osc::recompile(&settings)?,
        Command::Ping => osc::ping(&settings)?,
    };
    Ok(report(reply))
}

fn parse_timeout(s: &str) -> Result<Duration, String> {
    let secs: f64 = s.parse().map_err(|_| format!("{s:?} is not a number"))?;
    if secs.is_finite() && secs > 0.0 && secs <= 86_400.0 {
        Ok(Duration::from_secs_f64(secs))
    } else {
        Err("must be a number of seconds above 0".into())
    }
}

fn report(reply: Reply) -> ExitCode {
    match reply {
        Reply::Ok(result) => {
            if !result.is_empty() {
                println!("-> {result}");
            }
            ExitCode::SUCCESS
        }
        Reply::Pong(info) => {
            println!("sclang is up: Schelix {info}");
            ExitCode::SUCCESS
        }
        Reply::ParseError => {
            eprintln!("parse error (details in the sclang post window)");
            ExitCode::FAILURE
        }
        Reply::RuntimeError(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn user_extension_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME not set"))?;
    if cfg!(target_os = "macos") {
        return Ok(home.join("Library/Application Support/SuperCollider/Extensions"));
    }
    let data = match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home.join(".local/share"),
    };
    Ok(data.join("SuperCollider/Extensions"))
}

fn install(dir: Option<PathBuf>) -> Result<()> {
    let ext = match dir {
        Some(dir) => dir,
        None => user_extension_dir()?,
    };
    let target = ext.join("Schelix");
    std::fs::create_dir_all(&target).with_context(|| format!("creating {}", target.display()))?;
    let file = target.join("Schelix.sc");
    write_if_changed(&file, SCHELIX_SC)?;
    let help_dir = target.join("HelpSource/Classes");
    std::fs::create_dir_all(&help_dir)
        .with_context(|| format!("creating {}", help_dir.display()))?;
    write_if_changed(&help_dir.join("Schelix.schelp"), SCHELIX_SCHELP)?;
    println!("installed {}", target.display());
    println!("(re)start sclang or run `thisProcess.recompile` to load it");
    Ok(())
}

fn write_if_changed(path: &Path, contents: &str) -> Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sc_class_version_matches_crate() {
        let decl = format!("classvar <version = \"{}\";", env!("CARGO_PKG_VERSION"));
        assert!(
            super::SCHELIX_SC.contains(&decl),
            "bump Schelix.sc's version"
        );
    }
}
