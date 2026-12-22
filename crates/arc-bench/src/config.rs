//! Command line options, stack selection, and workload kinds.

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::path::PathBuf;

pub(super) const KIB: u64 = 1024;

pub(super) const MIB: u64 = 1024 * 1024;

pub(super) const SMALL_FILE_BYTES: u64 = 4 * KIB;

pub(super) const MIXED_LARGE_BYTES: u64 = 32 * MIB;

pub(super) const MIXED_MEDIUM_BYTES: u64 = MIB;

pub(super) const MIXED_MEDIUM_COUNT: usize = 10;

pub(super) const MIXED_SMALL_COUNT: usize = 200;

pub(super) const DEFAULT_SIZE_MB: u64 = 256;

pub(super) const DEFAULT_SMALL_COUNT: usize = 5000;

pub(super) const DEFAULT_RUNS: usize = 3;

pub(super) const STREAM_RWND_32_MIB: u32 = 32 * 1024 * 1024;

pub(super) const SEND_WND_64_MIB: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum StackKind {
    Arc,
    RawBlobs,
}

impl StackKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Arc => "arc",
            Self::RawBlobs => "raw-blobs",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "arc" => Ok(Self::Arc),
            "raw-blobs" => Ok(Self::RawBlobs),
            _ => bail!("invalid --stack value '{value}'; expected arc|raw-blobs"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WorkloadKind {
    Large,
    Small,
    Mixed,
}

impl WorkloadKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Large => "large",
            Self::Small => "small",
            Self::Mixed => "mixed",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "large" => Ok(Self::Large),
            "small" => Ok(Self::Small),
            "mixed" => Ok(Self::Mixed),
            _ => bail!("invalid --workload value '{value}'; expected large|small|mixed"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CongestionKind {
    Cubic,
    Bbr,
}

impl CongestionKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Cubic => "cubic",
            Self::Bbr => "bbr",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "cubic" => Ok(Self::Cubic),
            "bbr" => Ok(Self::Bbr),
            _ => bail!("invalid --cc value '{value}'; expected cubic|bbr"),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Config {
    pub(super) stack: StackKind,
    pub(super) micro: bool,
    pub(super) workload: WorkloadKind,
    pub(super) size_mb: u64,
    pub(super) small_count: usize,
    pub(super) cc: CongestionKind,
    pub(super) tuned_windows: bool,
    pub(super) runs: usize,
    pub(super) json_out: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            stack: StackKind::Arc,
            micro: false,
            workload: WorkloadKind::Large,
            size_mb: DEFAULT_SIZE_MB,
            small_count: DEFAULT_SMALL_COUNT,
            cc: CongestionKind::Cubic,
            tuned_windows: true,
            runs: DEFAULT_RUNS,
            json_out: None,
        }
    }
}

pub(super) fn print_usage() {
    println!(
        "Usage: arc-bench [--stack arc|raw-blobs] [--micro] [--workload large|small|mixed] \
         [--size-mb <N>] [--small-count <N>] [--cc cubic|bbr] [--tuned-windows] [--default-windows] \
         [--runs <N>] [--json-out <path>]"
    );
}

pub(super) fn parse_args_from<I>(iter: I) -> Result<Option<Config>>
where
    I: IntoIterator<Item = String>,
{
    let mut cfg = Config::default();
    let mut args = iter.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_usage();
                return Ok(None);
            }
            "--stack" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --stack"))?;
                cfg.stack = StackKind::parse(&raw)?;
            }
            "--micro" => {
                cfg.micro = true;
            }
            "--workload" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --workload"))?;
                cfg.workload = WorkloadKind::parse(&raw)?;
            }
            "--size-mb" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --size-mb"))?;
                cfg.size_mb = raw
                    .parse::<u64>()
                    .with_context(|| format!("invalid --size-mb '{raw}'"))?;
                if cfg.size_mb == 0 {
                    bail!("--size-mb must be > 0");
                }
            }
            "--small-count" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --small-count"))?;
                cfg.small_count = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --small-count '{raw}'"))?;
                if cfg.small_count == 0 {
                    bail!("--small-count must be > 0");
                }
            }
            "--cc" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --cc"))?;
                cfg.cc = CongestionKind::parse(&raw)?;
            }
            "--tuned-windows" => {
                cfg.tuned_windows = true;
            }
            "--default-windows" => {
                cfg.tuned_windows = false;
            }
            "--runs" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --runs"))?;
                cfg.runs = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --runs '{raw}'"))?;
                if cfg.runs == 0 {
                    bail!("--runs must be > 0");
                }
            }
            "--json-out" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --json-out"))?;
                if raw.is_empty() {
                    bail!("--json-out path must not be empty");
                }
                cfg.json_out = Some(PathBuf::from(raw));
            }
            other => bail!("unknown argument '{other}'; pass --help for usage"),
        }
    }

    Ok(Some(cfg))
}
