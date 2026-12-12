use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const VERSION: &str = match option_env!("LU_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, Default, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    #[default]
    Safe,
    Moderate,
    Caution,
    Never,
}

#[derive(Parser, Debug)]
#[command(name="lu-cleaner",version=VERSION,about="Free disk space on a macOS developer machine",after_help="Without a command, open the dashboard or print a scan report. Use --dry-run before cleaning.")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
    /// Categories to include, separated by commas
    #[arg(short = 'c', long, global = true, value_delimiter = ',')]
    pub category: Vec<String>,
    /// Item kinds or provider IDs
    #[arg(short = 'k', long, global = true, value_delimiter = ',')]
    pub kind: Vec<String>,
    /// Minimum allocated size, e.g. 100MB
    #[arg(long, global = true)]
    pub min_size: Option<String>,
    /// Only items unused for this long, e.g. 30d or 2w
    #[arg(long, global = true)]
    pub older_than: Option<String>,
    /// Highest risk to include (safe, moderate, caution)
    #[arg(long, global = true)]
    pub risk: Option<Risk>,
    /// Select only recommended items
    #[arg(long, global = true)]
    pub smart: bool,
    /// Simulate cleaning without removing anything
    #[arg(short = 'n', long, global = true)]
    pub dry_run: bool,
    /// Clean without the picker, with a specific scope
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,
    /// Move to Trash. Use --trash=false to override use_trash
    #[arg(long,global=true,action=ArgAction::Set,num_args=0..=1,require_equals=true,default_missing_value="true")]
    pub trash: Option<bool>,
    /// Override running-process guards
    #[arg(long, global = true)]
    pub force: bool,
    /// Machine-readable JSON
    #[arg(long, global = true)]
    pub json: bool,
    /// Project root to scan for artifacts, repeatable
    #[arg(long, global = true)]
    pub root: Vec<PathBuf>,
    /// Disable colors
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Print scan diagnostics on stderr
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,
    /// Scan profile (fast by default, eco for reduced load)
    #[arg(long,global=true,value_parser=["fast","eco"])]
    pub scan_mode: Option<String>,
}
#[derive(Debug, Args)]
pub struct List {
    /// Print a report instead of opening the picker
    #[arg(short = 'l', long)]
    pub list: bool,
}
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Report reclaimable space by category
    Scan {
        /// Find large folders, duplicate files, inactive projects, models and VMs (read-only)
        #[arg(long)]
        deep: bool,
        /// Save a private snapshot of the totals in a new file
        #[arg(long, value_name = "FILE")]
        save: Option<PathBuf>,
        /// Show changes since a snapshot with the same scope
        #[arg(long, value_name = "FILE")]
        compare: Option<PathBuf>,
        /// Only show totals by category
        #[arg(long)]
        summary: bool,
        /// Maximum results per category
        #[arg(long, default_value_t = 15)]
        top: usize,
        /// Show every result
        #[arg(long)]
        all: bool,
        /// Sort by size, age, name or path
        #[arg(long,default_value="size",value_parser=["size","path","name","age"])]
        sort: String,
    },
    /// Select and clean items, or use --yes with a filter
    Clean {
        #[arg(long, hide = true)]
        no_smart: bool,
    },
    /// Find project dependencies, builds and caches
    Artifacts {
        roots: Vec<PathBuf>,
        /// Filter by artifact type
        #[arg(short = 't', long, value_delimiter = ',')]
        target: Vec<String>,
        #[command(flatten)]
        mode: List,
    },
    /// Inspect linked Git worktrees
    #[command(visible_alias = "wt")]
    Worktrees(List),
    /// Inspect simulators and Android devices
    Devices(List),
    /// Explore disk usage below a directory
    Analyze {
        path: Option<PathBuf>,
        /// Maximum results
        #[arg(long, default_value_t = 25)]
        top: usize,
        /// Show every result
        #[arg(long)]
        all: bool,
    },
    /// Diagnose disk usage, Trash and local snapshots
    Doctor {
        /// Skip the cleanup scan
        #[arg(long)]
        no_scan: bool,
    },
    /// Show recent cleanups
    History {
        /// Maximum number of entries, 0 for all
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Audit built-in paths and rules
    Catalog,
    /// Manage config.toml
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Manage optional technical reports
    Diagnostics {
        #[command(subcommand)]
        action: Option<DiagCmd>,
    },
    /// Install a verified macOS release or configure automatic updates
    Update(UpdateArgs),
    /// Print the installed build version
    Version,
    #[command(hide = true)]
    GenDocs {
        #[arg(long, default_value = "site/src/content/docs/reference")]
        out: PathBuf,
    },
    #[command(hide = true)]
    Completion { shell: clap_complete::Shell },
}
#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Print the config file location
    Path,
    /// Write a sample file without overwriting existing settings
    Init,
    /// Show effective configuration and scan limits
    Show,
    /// Open the configuration in your editor
    Edit,
}
#[derive(Debug, Subcommand)]
pub enum DiagCmd {
    /// Display consent and destination
    Status,
    /// Opt in after reading the technical report notice
    Enable {
        /// Consent to the specified version of the notice
        #[arg(long)]
        accept_notice: Option<String>,
    },
    /// Revoke consent and remove local report
    Disable,
    /// Print the last local technical report
    Export,
}
impl Cli {
    pub fn cleaning(&self) -> bool {
        self.yes
            && matches!(
                &self.cmd,
                None | Some(
                    Cmd::Clean { .. }
                        | Cmd::Artifacts {
                            mode: List { list: false },
                            ..
                        }
                        | Cmd::Devices(List { list: false })
                        | Cmd::Worktrees(List { list: false })
                )
            )
    }
    pub fn picker(&self) -> bool {
        !self.json
            && !self.yes
            && crate::interactive()
            && matches!(
                &self.cmd,
                None | Some(
                    Cmd::Clean { .. }
                        | Cmd::Artifacts {
                            mode: List { list: false },
                            ..
                        }
                        | Cmd::Devices(List { list: false })
                        | Cmd::Worktrees(List { list: false })
                )
            )
    }
}

#[derive(Debug, Args, Default)]
#[group(multiple = false)]
pub struct UpdateArgs {
    /// Check for a newer stable release without installing it
    #[arg(long)]
    pub check: bool,
    /// Show the update mode and installation type
    #[arg(long)]
    pub status: bool,
    /// Install verified releases automatically (default)
    #[arg(long)]
    pub auto: bool,
    /// Ask before installing a newer release
    #[arg(long)]
    pub prompt: bool,
    /// Disable automatic checks
    #[arg(long)]
    pub off: bool,
    /// Restore the previous direct installation and switch to prompt mode
    #[arg(long)]
    pub rollback: bool,
    #[arg(long, hide = true)]
    pub background: bool,
}
