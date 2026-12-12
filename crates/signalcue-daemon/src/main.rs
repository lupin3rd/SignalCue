//! `signalcued` — headless SignalCue.
//!
//! Owns the engine and the configuration file, and exposes a control socket
//! that the GUI connects to with `signalcue --connect`. Nothing here is
//! GUI-specific: it is the same `signalcue-core` the desktop app uses, which is
//! the point of keeping the engine headless from day one.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use signalcue_core::engine::EngineOptions;
use signalcue_core::ipc;

const USAGE: &str = "\
signalcued — daemon headless di SignalCue

USO:
    signalcued [OPZIONI]

OPZIONI:
    --config <file>   file di configurazione (default: quello di piattaforma)
    --socket <file>   socket di controllo (default: quello di piattaforma)
    --check           valida la configurazione ed esce (0 = ok, 1 = errori)
    --version         stampa la versione
    -h, --help        questo aiuto

Il daemon resta in esecuzione finché un client non invia Shutdown (Ctrl-C va
bene comunque: le porte virtuali vengono chiuse dal sistema).
";

struct Args {
    config: Option<PathBuf>,
    socket: Option<PathBuf>,
    check: bool,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        config: None,
        socket: None,
        check: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" => {
                args.config = Some(PathBuf::from(
                    iter.next().ok_or("--config richiede un percorso")?,
                ));
            }
            "--socket" => {
                args.socket = Some(PathBuf::from(
                    iter.next().ok_or("--socket richiede un percorso")?,
                ));
            }
            "--check" => args.check = true,
            "--version" | "-V" => {
                println!("signalcued {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            other => return Err(format!("opzione sconosciuta: {other}")),
        }
    }
    Ok(Some(args))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("errore: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("signalcue=info,warn")),
        )
        .with_target(false)
        .init();

    let config_path = args
        .config
        .or_else(signalcue_core::Config::default_path)
        .unwrap_or_else(|| PathBuf::from("signalcue.toml"));

    let (config, created) = match signalcue_core::Config::load_or_default(&config_path) {
        Ok(result) => result,
        Err(err) => {
            eprintln!("errore: {err}");
            return ExitCode::FAILURE;
        }
    };
    if created {
        tracing::info!(path = %config_path.display(), "configurazione predefinita creata");
    }

    // Configuration problems are reported, never fatal: a broken rule must not
    // stop the daemon from running the rest of the show.
    for issue in config.validate() {
        tracing::warn!("{issue}");
    }
    if args.check {
        let errors = config
            .validate()
            .into_iter()
            .filter(|issue| issue.severity == signalcue_core::config::Severity::Error)
            .count();
        if errors > 0 {
            eprintln!("configurazione non valida: {errors} errori");
            return ExitCode::FAILURE;
        }
        println!("configurazione valida: {}", config_path.display());
        return ExitCode::SUCCESS;
    }

    if !ipc::control_supported() {
        eprintln!(
            "errore: il socket di controllo non è ancora supportato su questa piattaforma; \
             usa la GUI, che può gestire il motore in locale"
        );
        return ExitCode::FAILURE;
    }

    let socket_path = args.socket.or_else(ipc::default_socket_path);
    let Some(socket_path) = socket_path else {
        eprintln!("errore: impossibile determinare il percorso del socket");
        return ExitCode::FAILURE;
    };

    let ring_capacity = config.ui.ring_capacity.max(1_000);
    let info = Arc::new(ipc::ServerInfo::new(
        config.clone(),
        Some(config_path.clone()),
    ));
    let engine = match signalcue_core::engine::start_with(
        config,
        EngineOptions {
            ring_capacity,
            persist_path: Some(config_path.clone()),
        },
    ) {
        Ok(engine) => Arc::new(engine),
        Err(err) => {
            eprintln!("errore: avvio del motore fallito: {err}");
            return ExitCode::FAILURE;
        }
    };

    match ipc::serve(&socket_path, Arc::clone(&engine), info) {
        Ok(()) => {
            // Dropping the last handle stops the sources and flushes any capture.
            drop(engine);
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("errore: {err}");
            ExitCode::FAILURE
        }
    }
}
