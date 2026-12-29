use std::collections::HashMap;
use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

use free_llm_radar::config::{maybe_handle_help_or_version, parse_cli, sanitize_error_message};
use free_llm_radar::runner::execute_command;

#[tokio::main]
async fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();

    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = maybe_handle_help_or_version(&argv) {
        return ExitCode::from(code as u8);
    }

    let env_map: HashMap<String, String> = std::env::vars().collect();
    let secrets_owned: Vec<String> = [
        env_map.get("KILO_API_KEY").cloned(),
        env_map.get("OPENROUTER_API_KEY").cloned(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    let secrets: Vec<&str> = secrets_owned.iter().map(|s| s.as_str()).collect();

    let parsed = match parse_cli(&argv, &env_map) {
        Ok(p) => p,
        Err(err) => {
            eprintln!(
                "Error: {}",
                sanitize_error_message(&err.to_string(), &secrets, 500)
            );
            return ExitCode::from(1);
        }
    };

    if let Err(err) = execute_command(parsed.command, &parsed.config).await {
        eprintln!(
            "Error: {}",
            sanitize_error_message(&err.to_string(), &secrets, 500)
        );
        return ExitCode::from(1);
    }

    ExitCode::SUCCESS
}
