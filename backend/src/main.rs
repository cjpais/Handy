mod mcp_stdio;
use clap::Parser;
use handy_app_lib::CliArgs;

fn main() -> anyhow::Result<()> {
    if handy_app_lib::engine_supervisor::is_worker_invocation() {
        std::process::exit(handy_app_lib::engine_supervisor::run_worker());
    }
    if std::env::args().nth(1).as_deref() == Some("--diarize-worker") {
        std::process::exit(handy_app_lib::control_api_diarize_worker());
    }
    if std::env::args().nth(1).as_deref() == Some("mcp-stdio") {
        std::process::exit(mcp_stdio::run());
    }
    std::process::exit(handy_app_lib::run(CliArgs::parse())?)
}
