use clap::Parser;
use orchestra_runtime::OrchestraRuntime;
use std::{path::PathBuf, sync::Arc};

#[derive(Parser)]
#[command(
    version,
    about = "Orchestra JSON-RPC server over newline-delimited stdio"
)]
struct Args {
    /// Project to serve. Requests cannot select another working directory.
    #[arg(long)]
    workspace: PathBuf,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = Args::parse().workspace.canonicalize()?;
    if !workspace.is_dir() {
        return Err("workspace must be a directory".into());
    }
    let runtime = Arc::new(OrchestraRuntime::with_default_backends(Some(
        workspace.join(".orchestra/sessions"),
    ))?);
    orchestra_app_server::serve(
        runtime,
        workspace,
        tokio::io::BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await?;
    Ok(())
}
