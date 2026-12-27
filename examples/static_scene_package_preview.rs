//! Open a verified offline scene package in the shared visual inspector.
use anyhow::{ensure, Context, Result};
use eqoxide::preview::{run_package, PreviewOptions};
use std::path::PathBuf;

const USAGE: &str =
    "usage: static_scene_package_preview LOCAL_STORE EXPECTED_ZONE EXPECTED_REVISION [--api-port PORT]";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let store = PathBuf::from(args.next().context(USAGE)?);
    let zone = args
        .next()
        .context(USAGE)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("zone must be UTF-8"))?;
    let revision = args
        .next()
        .context(USAGE)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("revision must be UTF-8"))?;
    let api_port = if let Some(option) = args.next() {
        ensure!(option == "--api-port", "{USAGE}");
        let port = args.next().context(USAGE)?;
        Some(
            port.to_str()
                .context("invalid API port")?
                .parse()
                .context("invalid API port")?,
        )
    } else {
        None
    };
    ensure!(args.next().is_none(), "{USAGE}");
    run_package(&store, &zone, &revision, PreviewOptions { api_port })
}
