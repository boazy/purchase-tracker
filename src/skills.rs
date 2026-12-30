//! Installs this project's agent skills with the `skills` CLI (<https://github.com/vercel-labs/skills>),
//! which links them into each agent's directory and records their source for `skills update`.

use clap::Subcommand;
use eyre::{Result, WrapErr, ensure};
use std::process::Command;

const REPOSITORY: &str = "boazy/purchase-tracker";

#[derive(Subcommand)]
pub enum Skills {
    /// Install or update the skills from github.com/boazy/purchase-tracker for your user
    Install {
        /// Do not ask which agents to install for
        #[arg(long, short)]
        yes: bool,
    },
}

pub fn run(action: Skills) -> Result<()> {
    let Skills::Install { yes } = action;
    let mut command = Command::new("npx");
    command.args([
        "--yes",
        "skills@1",
        "add",
        REPOSITORY,
        "--global",
        "--skill",
        "*",
        "--no-telemetry",
    ]);
    if yes {
        command.arg("--yes");
    }
    let status = command
        .status()
        .wrap_err("running npx; install Node.js 22.20 or later")?;
    ensure!(status.success(), "installing the skills failed");
    Ok(())
}
