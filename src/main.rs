use anyhow::Result;
use clap::Parser;
use opcore::api;

mod cli_args;
use cli_args::{Cli, Command, DocsCommand};

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(dispatch(Cli::parse().command));
    // Tokio implements async stdin with a blocking reader. Do not let an ASP peer that keeps its
    // pipe open prevent process termination after the protocol's `exit` notification.
    runtime.shutdown_background();
    result
}

async fn dispatch(command: Command) -> Result<()> {
    match command {
        Command::Run {
            args,
            comparison: Some(comparison),
        } => api::run_workflow_with_comparison(args, comparison).await,
        Command::Run {
            args,
            comparison: None,
        } => api::run_workflow(args).await,
        Command::Check(args) => api::check(args).await,
        Command::Sense(args) => api::run_sense(args).await,
        Command::AgentStop {
            allow_unsandboxed_native,
        } => {
            api::agent_stop(allow_unsandboxed_native).await;
            Ok(())
        }
        Command::AgentGate => dispatch_gate().await,
        Command::Serve {
            stdio: true,
            profile,
            project_root,
        } => api::serve_stdio_profile_at(profile, project_root).await,
        Command::Serve { stdio: false, .. } => anyhow::bail!("serve currently requires --stdio"),
        command => dispatch_sync(command),
    }
}

async fn dispatch_gate() -> Result<()> {
    if api::agent_gate().await {
        std::process::exit(2);
    }
    Ok(())
}

fn dispatch_sync(command: Command) -> Result<()> {
    match command {
        Command::Docs { command } => dispatch_docs(command),
        Command::Headroom(args) => api::headroom(&args),
        Command::Status(args) => api::status(&args),
        Command::Doctor(args) => api::doctor(&args),
        Command::Rules { schema: false } => api::rules(),
        Command::Rules { schema: true } => api::configuration_schema(),
        Command::ConfigureHook(args) => api::configure(&args),
        Command::Manifest {
            executable,
            profile,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&api::render_provider_manifest(
                    &executable,
                    profile
                )?)?
            );
            Ok(())
        }
        Command::Run { .. }
        | Command::Check(_)
        | Command::Sense(_)
        | Command::AgentGate
        | Command::AgentStop { .. }
        | Command::Serve { .. } => {
            anyhow::bail!("internal asynchronous command dispatch mismatch")
        }
    }
}

fn dispatch_docs(command: DocsCommand) -> Result<()> {
    match command {
        DocsCommand::Bind {
            repo,
            source,
            document,
            prefix,
        } => api::bind_documentation(&repo, &source, &document, prefix),
        DocsCommand::Sync { repo } => api::sync_documentation(&repo),
    }
}
