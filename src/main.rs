mod android;
mod artifacts;
#[cfg(any(test, target_os = "macos"))]
mod cache;
mod catalog;
mod clean;
mod cli;
mod config;
#[cfg(target_os = "macos")]
mod darwin;
mod deep;
mod docker;
mod docs;
#[cfg(target_os = "macos")]
mod events;
mod guard;
mod model;
mod providers;
mod scan;
mod snapshot;
mod state;
mod system;
mod ui;
mod update;
mod walk;
mod worktrees;
use anyhow::Result;
use clap::{CommandFactory, Parser};
use cli::{Cli, Cmd};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, LazyLock,
    },
};
static SIGNAL: LazyLock<Arc<AtomicUsize>> = LazyLock::new(|| Arc::new(AtomicUsize::new(0)));
fn cancelled() -> bool {
    SIGNAL.load(Ordering::Relaxed) != 0
}
fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}
fn output(value: &impl serde::Serialize) -> Result<()> {
    let mut w = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer_pretty(&mut w, value)?;
    w.write_all(b"\n")?;
    w.flush()?;
    Ok(())
}
fn safe(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
}
fn main() {
    let cli = Cli::parse();
    let result = run(&cli);
    if cancelled() {
        std::process::exit(128 + SIGNAL.load(Ordering::Relaxed) as i32)
    }
    if let Err(e) = result {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|x| x.kind() == io::ErrorKind::BrokenPipe)
        {
            return;
        }
        eprintln!("lu-cleaner: {e:#}");
        std::process::exit(1)
    }
}
fn run(c: &Cli) -> Result<()> {
    match &c.cmd {
        Some(Cmd::GenDocs { out }) => return docs::generate(out),
        Some(Cmd::Version) => {
            if c.json {
                return output(
                    &serde_json::json!({"version":cli::VERSION,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"runtime":"rust"}),
                );
            }
            println!(
                "lu-cleaner {} (Rust {}/{})",
                cli::VERSION,
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            return Ok(());
        }
        Some(Cmd::Completion { shell }) => {
            clap_complete::generate(*shell, &mut Cli::command(), "lu-cleaner", &mut io::stdout());
            return Ok(());
        }
        _ => {}
    }
    let h = config::home()?;
    if let Some(Cmd::Update(args)) = &c.cmd {
        return update::manage(c, args, &h);
    }
    if let Some(Cmd::Config { action }) = &c.cmd {
        return config::manage(&h, action.as_ref().unwrap_or(&cli::ConfigCmd::Show), c);
    }
    if let Some(Cmd::Diagnostics { action }) = &c.cmd {
        return state::diagnostics(&h, c, action.as_ref().unwrap_or(&cli::DiagCmd::Status));
    }
    if let Some(Cmd::History { limit }) = &c.cmd {
        return state::history(&h, c, *limit);
    }
    let s = config::Settings::new(c, h).unwrap_or_else(|e| {
        Cli::command()
            .error(clap::error::ErrorKind::InvalidValue, format!("{e:#}"))
            .exit()
    });
    if let Some(Cmd::Catalog) = &c.cmd {
        return catalog::audit(&s, c.json);
    }
    for sig in [libc::SIGINT, libc::SIGTERM] {
        signal_hook::flag::register_usize(sig, Arc::clone(&SIGNAL), sig as usize)?;
    }
    #[cfg(target_os = "macos")]
    darwin::activate(s.eco)?;
    #[cfg(target_os = "linux")]
    if s.eco {
        unsafe {
            libc::nice(10);
        }
    }
    system::limit(s.eco);
    if c.verbose {
        eprintln!(
            "scan limits: mode={} io={} commands={} prefetch={} batch=256 pause=0s",
            if s.eco { "eco" } else { "fast" },
            s.workers,
            if s.eco { 1 } else { 4 },
            if s.eco { 1 } else { 4 }
        );
    }
    rayon::ThreadPoolBuilder::new()
        .num_threads(s.workers)
        .build_global()?;
    let reporter = state::start(&s.home, c, &s).unwrap_or_else(|e| {
        eprintln!("diagnostics unavailable: {e}");
        None
    });
    if cancelled() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if let Err(e) = update::schedule(c, &s.home) {
        if c.verbose {
            eprintln!("update check unavailable: {e}")
        }
    }
    match &c.cmd {
        Some(Cmd::Analyze { path, top, all }) => {
            let p = path
                .as_ref()
                .map(|p| config::expand(p, &s.home))
                .unwrap_or_else(|| s.home.clone());
            return scan::analyze(c, &s, &p, if *all { 0 } else { *top });
        }
        Some(Cmd::Doctor { no_scan }) => return scan::doctor(c, &s, !no_scan),
        Some(Cmd::Clean { .. }) if !c.yes && !c.picker() => Cli::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "non-interactive clean requires --yes and a scope",
            )
            .exit(),
        _ => {}
    }
    if c.picker() {
        eprintln!("Scanning…")
    }
    let report = scan::collect(c, &s)?;
    let picked = if c.cleaning() {
        None
    } else if c.picker() {
        let Some(selected) = ui::pick(c, &s, &report)? else {
            return Ok(());
        };
        Some(selected)
    } else {
        return report.display(c, &s);
    };
    clean::clean(c, &s, &report.items, picked.as_ref(), reporter.as_ref())
}
