//! Open a verified offline scene package in the shared visual inspector.
use anyhow::{ensure, Context, Result};
use eqoxide::{
    asset_sync::AssetSync,
    preview::{run_package, run_remote_package, PreviewOptions},
};
use std::path::Path;

const USAGE: &str =
    "usage: static_scene_package_preview LOCAL_STORE EXPECTED_ZONE EXPECTED_REVISION [--api-port PORT]";
const HTTP_USAGE: &str = "usage: static_scene_package_preview --asset-server BASE_URL EXPECTED_ZONE EXPECTED_REVISION [--api-port PORT]";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().context(USAGE)?;
    let from_http = first == "--asset-server";
    let (source, usage) = if from_http {
        (args.next().context(HTTP_USAGE)?, HTTP_USAGE)
    } else {
        (first, USAGE)
    };
    let zone = args
        .next()
        .context(usage)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("zone must be UTF-8"))?;
    let revision = args
        .next()
        .context(usage)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("revision must be UTF-8"))?;
    let api_port = if let Some(option) = args.next() {
        ensure!(option == "--api-port", "{usage}");
        let port = args.next().context(usage)?;
        Some(
            port.to_str()
                .context("invalid API port")?
                .parse()
                .context("invalid API port")?,
        )
    } else {
        None
    };
    ensure!(args.next().is_none(), "{usage}");
    let options = PreviewOptions { api_port };
    if from_http {
        let base = source
            .into_string()
            .map_err(|_| anyhow::anyhow!("asset server URL must be UTF-8"))?;
        let user = std::env::var("EQOXIDE_ASSET_USERNAME").context("EQOXIDE_ASSET_USERNAME")?;
        let password = std::env::var("EQOXIDE_ASSET_PASSWORD").context("EQOXIDE_ASSET_PASSWORD")?;
        let session = AssetSync::login(base.trim_end_matches('/'), &user, &password)?;
        run_remote_package(&session, &zone, &revision, options)
    } else {
        run_package(Path::new(&source), &zone, &revision, options)
    }
}
