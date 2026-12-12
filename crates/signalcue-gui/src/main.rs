//! SignalCue — OSC and MIDI monitor and router.

mod app;
mod brand;
mod i18n;
mod notes;
mod theme;

use std::path::PathBuf;

const USAGE: &str = "\
signalcue — monitor e router OSC/MIDI

USO:
    signalcue [OPZIONI]

OPZIONI:
    --connect [file]   usa un daemon signalcued invece del motore locale
                       (senza percorso: socket predefinito di piattaforma)
    --version          stampa la versione
    -h, --help         questo aiuto
";

fn parse_socket() -> anyhow::Result<Option<std::path::PathBuf>> {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        match arg.as_str() {
            "--connect" => {
                // An explicit path may follow; otherwise use the default one.
                let next = args.next();
                let path = match next {
                    Some(value) if !value.starts_with('-') => std::path::PathBuf::from(value),
                    _ => signalcue_core::ipc::default_socket_path().ok_or_else(|| {
                        anyhow::anyhow!("impossibile determinare il socket predefinito")
                    })?,
                };
                return Ok(Some(path));
            }
            "--version" | "-V" => {
                println!("signalcue {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => anyhow::bail!("opzione sconosciuta: {other}\n\n{USAGE}"),
        }
    }
    Ok(None)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("signalcue=info,warn")),
        )
        .with_target(false)
        .init();

    let socket = parse_socket()?;

    let config_path =
        signalcue_core::Config::default_path().unwrap_or_else(|| PathBuf::from("signalcue.toml"));
    let (config, created) = signalcue_core::Config::load_or_default(&config_path)?;
    if created {
        tracing::info!(path = %config_path.display(), "configurazione predefinita creata");
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Logical points, not pixels: on a HiDPI screen a large default
            // would be clipped and push the status bar off-screen.
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("SignalCue")
            // The same mark as the wordmark in the bar: the window manager
            // wants pixels, not shapes, so it is rasterized here.
            .with_icon(brand::icon_data(256)),
        ..Default::default()
    };

    eframe::run_native(
        "SignalCue",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::SignalCueApp::new(
                cc,
                config,
                config_path,
                socket,
            )))
        }),
    )
    .map_err(|err| anyhow::anyhow!("avvio della GUI fallito: {err}"))
}
