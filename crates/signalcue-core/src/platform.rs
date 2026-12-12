//! Platform boundary.
//!
//! Everything operating-system specific lives here. The rest of the crate must
//! never touch `std::os::*`, `/dev`, `/proc` or absolute paths (ADR-0002).

use std::path::PathBuf;

/// Directory holding `config.toml`.
pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("it", "franceschini", "signalcue")
        .map(|dirs| dirs.config_dir().to_path_buf())
}

/// Directory for runtime files (sockets): `$XDG_RUNTIME_DIR` when available,
/// otherwise the data directory.
pub fn runtime_dir() -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("it", "franceschini", "signalcue")?;
    Some(
        dirs.runtime_dir()
            .map(|path| path.to_path_buf())
            .unwrap_or_else(|| dirs.data_dir().to_path_buf()),
    )
}

/// Directory for captures and other generated data.
pub fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("it", "franceschini", "signalcue")
        .map(|dirs| dirs.data_dir().to_path_buf())
}

/// Name of the MIDI backend in use, shown in the UI and in bug reports.
///
/// The name must be the backend we actually compile, not the one we would like
/// to have: `midir` picks WinMM on Windows until the `winmidi2` feature is
/// enabled (ADR-0002), and a bug report that says "Windows MIDI Services" while
/// the process talks WinMM sends the investigation in the wrong direction.
pub fn midi_backend_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "ALSA sequencer"
    }
    #[cfg(target_os = "windows")]
    {
        // `midir` without the `winmidi2` feature: MIDI 1.0 through WinMM, which
        // works on any Windows 10/11 and needs no DLL next to the exe. Update
        // this string when the port switches backend.
        "WinMM (MIDI 1.0)"
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        "unsupported"
    }
}

/// Whether SignalCue can create virtual MIDI ports on this platform.
///
/// Linux: yes, via ALSA sequencer (verified, see docs/spikes).
/// Windows: only from 25H2 with Windows MIDI Services, deferred (ADR-0002).
pub fn virtual_ports_supported() -> bool {
    cfg!(target_os = "linux")
}

/// Reason shown in the UI when virtual ports are unavailable.
pub fn virtual_ports_unavailable_reason() -> Option<&'static str> {
    if virtual_ports_supported() {
        None
    } else if cfg!(target_os = "windows") {
        Some("richiede Windows 11 25H2+ con Windows MIDI Services (non ancora implementato)")
    } else {
        Some("non supportato su questa piattaforma")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn config_dir_is_absolute() {
        if let Some(dir) = super::config_dir() {
            assert!(dir.is_absolute());
            assert!(dir.ends_with("signalcue"));
        }
    }

    #[test]
    fn backend_name_is_not_empty() {
        assert!(!super::midi_backend_name().is_empty());
    }

    #[test]
    fn backend_name_matches_the_compiled_backend() {
        #[cfg(target_os = "linux")]
        assert_eq!(super::midi_backend_name(), "ALSA sequencer");
        #[cfg(target_os = "windows")]
        assert_eq!(super::midi_backend_name(), "WinMM (MIDI 1.0)");
    }

    #[test]
    fn unsupported_platform_has_a_reason() {
        if !super::virtual_ports_supported() {
            assert!(super::virtual_ports_unavailable_reason().is_some());
        }
    }
}
