mod appendage;
mod avatar;
mod body;
#[path = "viewport/capture.rs"]
mod capture;
mod cinema;
mod collision;
mod combat;
#[cfg(feature = "desktop")]
mod contact_panel;
mod core;
#[cfg(feature = "desktop")]
mod creature_panel;
#[cfg(feature = "desktop")]
mod edit_panel;
mod export;
#[cfg(feature = "desktop")]
mod export_panel;
mod graph;
mod ik;
mod import;
mod joint;
mod keys;
mod mcp;
mod motion;
mod production;
mod project_file;
mod props;
mod reduce;
mod secondary;
#[cfg(feature = "desktop")]
mod trace_panel;
mod tracer;
#[cfg(feature = "desktop")]
mod viewport;

use std::{env, path::PathBuf, sync::Arc};

use anyhow::{Result, bail};
use core::SharedProject;

fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    let (desktop, mcp, path) = match first.as_ref().and_then(|arg| arg.to_str()) {
        #[cfg(feature = "desktop")]
        Some("--animate") => {
            let (Some(job), Some(output), None) = (args.next(), args.next(), args.next()) else {
                bail!("Usage: animationapp --animate job.json result.animproj");
            };
            return viewport::agent::run(std::path::Path::new(&job), std::path::Path::new(&output));
        }
        Some("--mcp") => (true, true, args.next()),
        Some("--headless-mcp") => (false, true, args.next()),
        Some("--help" | "-h") => {
            #[cfg(feature = "desktop")]
            println!("AnimationApp --animate job.json result.animproj");
            println!(
                "AnimationApp [rig.glb | project.animproj]\nAnimationApp --mcp [rig.glb | project.animproj]\nAnimationApp --headless-mcp [rig.glb | project.animproj]"
            );
            return Ok(());
        }
        Some(flag) if flag.starts_with('-') => bail!("Unknown option {flag}"),
        _ => (true, false, first),
    };
    if args.next().is_some() {
        bail!("Expected at most one .glb or .animproj path");
    }
    let project = Arc::new(SharedProject::default());
    let mut initial_file = path.map(PathBuf::from);
    // MCP clients expect the initial rig to be available before the first request.
    if mcp && let Some(path) = initial_file.take() {
        let (rig, saved) = project_file::open(&path)?;
        project.write().unwrap().load(rig, saved, &path);
    }
    if mcp && !desktop {
        return mcp::serve(project, || {}).map_err(Into::into);
    }
    #[cfg(feature = "desktop")]
    {
        viewport::run(project, mcp, initial_file).map_err(|error| anyhow::anyhow!("{error}"))
    }
    #[cfg(not(feature = "desktop"))]
    bail!("Desktop support is disabled. Use --headless-mcp.")
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}
