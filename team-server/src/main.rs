//! MonetBrowser team server — the binary: its setup from the environment,
//! then [`Server::serve`] until Ctrl-C.
//!
//! * `MONET_TEAM_DATA_DIR` — the directory holding `team.sqlite` and
//!   `server.key`. Default `./data`, made if it is not there. Back up both,
//!   together: the database without its key is unreadable by design.
//! * `MONET_TEAM_BIND` — host and port to listen on. Default
//!   `127.0.0.1:8787`.
//! * `MONET_TEAM_NAME` — the team's name, read on the first run only
//!   (`PATCH /admin/team` renames it later). Default `Team`.
//! * `MONET_TEAM_TRASH_DAYS` — how many days a deleted team item stays
//!   in the trash before it is purged. Default 30.
//! * `MONET_TEAM_PUBLIC_URL` — the address launchers reach the server
//!   at, as the printed invite starts with it. Default `http://` and the bind
//!   address. Given, the admin's launcher starts member invites with it too.
//!
//! `--print-invite` prints a fresh admin invite for the team in the data
//! directory and exits; the server may be running meanwhile.
//!
//! Launchers reach it at plain `http://`, then switch the connection to TLS
//! with the team's own key (`team-wire`): no certificate or domain to set up.
//! Only `GET /health` answers in the clear, and only that the server is up.
//!
//! `RUST_LOG` picks the log level, `info` if it says nothing.

use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use monetbrowser_team_server::{Config, PublicUrl, Server, DEFAULT_TRASH_DAYS};
use tokio::net::TcpListener;

const ENV_DATA_DIR: &str = "MONET_TEAM_DATA_DIR";
const ENV_BIND: &str = "MONET_TEAM_BIND";
const ENV_TEAM_NAME: &str = "MONET_TEAM_NAME";
const ENV_TRASH_DAYS: &str = "MONET_TEAM_TRASH_DAYS";
const ENV_PUBLIC_URL: &str = "MONET_TEAM_PUBLIC_URL";

const USAGE: &str = "\
Usage: monetbrowser-team-server [--print-invite]

  (no flag)       serve the team in MONET_TEAM_DATA_DIR on MONET_TEAM_BIND
  --print-invite  print a fresh admin invite for that team, then exit
";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Serve,
    PrintInvite,
    Help,
}

fn mode(args: impl IntoIterator<Item = String>) -> Result<Mode> {
    let mut mode = Mode::Serve;
    for a in args {
        mode = match (mode, a.as_str()) {
            (_, "-h" | "--help") => Mode::Help,
            (Mode::Help, _) => Mode::Help,
            (_, "--print-invite") => Mode::PrintInvite,
            (_, other) => bail!("unknown argument {other:?}\n\n{USAGE}"),
        };
    }
    Ok(mode)
}

const DEFAULT_DATA_DIR: &str = "./data";
/// Loopback, because this is somebody's own machine: facing the open internet
/// should be a decision the owner makes, not one we make for them.
const DEFAULT_BIND: &str = "127.0.0.1:8787";

#[tokio::main]
async fn main() -> Result<()> {
    let mode = mode(std::env::args().skip(1))?;
    if mode == Mode::Help {
        print!("{USAGE}");
        return Ok(());
    }
    // No colour codes where nobody reads them as colour: `docker logs`, a file.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let (bind, url, cfg) = settings_from(|k| std::env::var(k).ok())?;

    if mode == Mode::PrintInvite {
        // A wrong directory would quietly make a second team; say so instead.
        let db = cfg.data_dir.join("team.sqlite");
        if !db.exists() {
            bail!(
                "no team in {}: point {} at the server's data directory",
                cfg.data_dir.display(),
                ENV_DATA_DIR
            );
        }
        let server = Server::open(&cfg, &mut std::io::sink()).context("open the team")?;
        return server.print_invite(&url, &mut std::io::stdout().lock());
    }

    let server = Server::open(&cfg, &mut std::io::stdout().lock())
        .context("start the team server")?;

    let listener = TcpListener::bind(&bind)
        .await
        .with_context(|| format!("listen on {bind}"))?;
    tracing::info!(
        "team {} on {} — {}",
        server.team_id(),
        listener.local_addr()?,
        server.db_path().display()
    );

    // Stop accepting and let the requests already in flight answer.
    server
        .serve(listener, async {
            stop_asked().await;
            tracing::info!("stopping: finishing the requests already in flight");
        })
        .await
        .context("serve")?;

    tracing::info!("stopped");
    Ok(())
}

/// Ctrl-C, or SIGTERM, which is how `docker stop` and systemd ask.
async fn stop_asked() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn settings_from(env: impl Fn(&str) -> Option<String>) -> Result<(String, PublicUrl, Config)> {
    let bind = env(ENV_BIND).unwrap_or_else(|| DEFAULT_BIND.to_string());
    let url = PublicUrl::new(env(ENV_PUBLIC_URL).as_deref(), &bind)?;
    let cfg = Config {
        data_dir: PathBuf::from(env(ENV_DATA_DIR).unwrap_or_else(|| DEFAULT_DATA_DIR.to_string())),
        team_name: env(ENV_TEAM_NAME),
        trash_days: trash_days(env(ENV_TRASH_DAYS).as_deref())?,
        url: Some(url.clone()),
    };
    Ok((bind, url, cfg))
}

/// Days in the trash: unset or blank is the default, anything else a whole number.
fn trash_days(raw: Option<&str>) -> Result<u64> {
    match raw.map(str::trim) {
        None | Some("") => Ok(DEFAULT_TRASH_DAYS),
        Some(v) => v
            .parse()
            .with_context(|| format!("{ENV_TRASH_DAYS} is not a whole number of days: {v:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_days_come_from_the_environment_or_the_default() {
        assert_eq!(trash_days(None).unwrap(), DEFAULT_TRASH_DAYS);
        assert_eq!(trash_days(Some("  ")).unwrap(), DEFAULT_TRASH_DAYS);
        assert_eq!(trash_days(Some(" 7 ")).unwrap(), 7);
        assert_eq!(trash_days(Some("0")).unwrap(), 0);
        for bad in ["-1", "seven", "1.5"] {
            assert!(trash_days(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_monet_team_env_vars_are_read_and_usage_names_monetbrowser_team_server() {
        let env = |set: &'static [(&'static str, &'static str)]| {
            move |k: &str| set.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        let (bind, url, cfg) = settings_from(env(&[
            ("MONET_TEAM_BIND", "0.0.0.0:9000"),
            ("MONET_TEAM_DATA_DIR", "/srv/team"),
            ("MONET_TEAM_NAME", "Ops"),
            ("MONET_TEAM_TRASH_DAYS", "14"),
            ("MONET_TEAM_PUBLIC_URL", "https://team.example.com/"),
        ]))
        .unwrap();
        assert_eq!(bind, "0.0.0.0:9000");
        assert_eq!(url.url, "https://team.example.com");
        assert_eq!(cfg.data_dir, PathBuf::from("/srv/team"));
        assert_eq!(cfg.team_name.as_deref(), Some("Ops"));
        assert_eq!(cfg.trash_days, 14);

        // Legacy prefixed team env vars are ignored (clean break).
        let (bind, url, cfg) = settings_from(env(&[
            (concat!("SHARD", "BROWSER_TEAM_BIND"), "0.0.0.0:1"),
            (concat!("SHARD", "X_TEAM_BIND"), "0.0.0.0:2"),
            (concat!("SHARD", "BROWSER_TEAM_DATA_DIR"), "/old1"),
            (concat!("SHARD", "X_TEAM_DATA_DIR"), "/old2"),
            (concat!("SHARD", "BROWSER_TEAM_NAME"), "OldName"),
            (concat!("SHARD", "X_TEAM_TRASH_DAYS"), "3"),
            (concat!("SHARD", "BROWSER_TEAM_PUBLIC_URL"), "https://old.example.com"),
        ]))
        .unwrap();
        assert_eq!(bind, DEFAULT_BIND);
        assert_eq!(url.url, format!("http://{DEFAULT_BIND}"));
        assert_eq!(cfg.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        assert_eq!(cfg.team_name, None);
        assert_eq!(cfg.trash_days, DEFAULT_TRASH_DAYS);

        assert!(USAGE.contains("monetbrowser-team-server"), "{USAGE}");
        assert!(USAGE.contains("MONET_TEAM_DATA_DIR"), "{USAGE}");
        assert!(USAGE.contains("MONET_TEAM_BIND"), "{USAGE}");
    }

    #[test]
    fn the_command_line_serves_prints_an_invite_or_explains_itself() {
        let args = |a: &[&str]| mode(a.iter().map(|s| s.to_string()));
        assert_eq!(args(&[]).unwrap(), Mode::Serve);
        assert_eq!(args(&["--print-invite"]).unwrap(), Mode::PrintInvite);
        assert_eq!(args(&["--help"]).unwrap(), Mode::Help);
        assert_eq!(args(&["--print-invite", "-h"]).unwrap(), Mode::Help);
        let e = args(&["--print-invites"]).unwrap_err().to_string();
        assert!(e.contains("--print-invites") && e.contains("Usage: monetbrowser-team-server"), "{e}");
    }
}
