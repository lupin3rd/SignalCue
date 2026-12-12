//! Shipped example configurations.
//!
//! They are compiled into the binary *and* validated by a test, so a preset can
//! never ship broken: `every_shipped_preset_parses_and_validates` fails the build
//! if one of them stops matching the schema.
//!
//! Presets the user saves live in `presets/` next to `config.toml`: same TOML,
//! same schema, so they can be copied, versioned or shared as files.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigError};

pub struct Preset {
    /// Stable identifier, also used to pick the localised label.
    pub id: &'static str,
    pub toml: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "osc-mixer",
        toml: include_str!("../../../presets/osc-mixer.toml"),
    },
    Preset {
        id: "midi-to-osc",
        toml: include_str!("../../../presets/midi-to-osc.toml"),
    },
    Preset {
        id: "osc-to-midi",
        toml: include_str!("../../../presets/osc-to-midi.toml"),
    },
    Preset {
        id: "midi-pass-through",
        toml: include_str!("../../../presets/midi-pass-through.toml"),
    },
];

pub fn parse(preset: &Preset) -> Result<Config, ConfigError> {
    toml::from_str(preset.toml).map_err(ConfigError::Parse)
}

// ---------------------------------------------------------------------------
// Presets saved by the user
// ---------------------------------------------------------------------------

/// A preset stored on disk, as opposed to one compiled into the binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPreset {
    /// File name without extension: also the label shown in the menu.
    pub id: String,
    pub path: PathBuf,
}

/// Directory holding the user presets: `presets/` inside the config directory.
///
/// Keeping them next to `config.toml` means one backup covers both, and a preset
/// is a file the user can copy to another machine by hand.
pub fn user_dir() -> Option<PathBuf> {
    crate::platform::config_dir().map(|dir| dir.join("presets"))
}

/// Every preset on disk, sorted by id.
///
/// Unreadable directories give an empty list instead of an error: a missing
/// folder is the normal state on a fresh install, and the menu must still open.
pub fn list_user() -> Vec<UserPreset> {
    match user_dir() {
        Some(dir) => list_user_in(&dir),
        None => Vec::new(),
    }
}

pub fn list_user_in(dir: &Path) -> Vec<UserPreset> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut presets: Vec<UserPreset> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_string();
            Some(UserPreset { id, path })
        })
        .collect();
    presets.sort_by(|a, b| a.id.cmp(&b.id));
    presets
}

/// File name for a preset: lowercase ASCII letters, digits and single dashes.
///
/// The name travels through the filesystem, so it is not stored as typed: an
/// accented letter or a slash would either break the path or produce a file the
/// next `list_user` cannot show. Returns `None` when nothing usable is left.
pub fn slug(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Write the current configuration as a preset. Existing names are replaced.
pub fn save_user(name: &str, config: &Config) -> Result<UserPreset, ConfigError> {
    let dir = user_dir().ok_or_else(|| ConfigError::Io(no_config_dir()))?;
    save_user_in(&dir, name, config)
}

pub fn save_user_in(dir: &Path, name: &str, config: &Config) -> Result<UserPreset, ConfigError> {
    let id = slug(name).ok_or_else(|| {
        ConfigError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nome del preset vuoto",
        ))
    })?;
    let path = dir.join(format!("{id}.toml"));
    config.save(&path)?;
    Ok(UserPreset { id, path })
}

pub fn load_user(preset: &UserPreset) -> Result<Config, ConfigError> {
    let text = std::fs::read_to_string(&preset.path).map_err(ConfigError::Io)?;
    toml::from_str(&text).map_err(ConfigError::Parse)
}

pub fn delete_user(preset: &UserPreset) -> Result<(), ConfigError> {
    std::fs::remove_file(&preset.path).map_err(ConfigError::Io)
}

fn no_config_dir() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "directory di configurazione non disponibile",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Severity;

    #[test]
    fn every_shipped_preset_parses_and_validates() {
        for preset in PRESETS {
            let config = parse(preset)
                .unwrap_or_else(|err| panic!("preset '{}' non valido: {err}", preset.id));
            let issues = config.validate();
            let errors: Vec<_> = issues
                .iter()
                .filter(|i| i.severity == Severity::Error)
                .collect();
            assert!(errors.is_empty(), "preset '{}': {errors:?}", preset.id);
        }
    }

    #[test]
    fn osc_to_midi_preset_matches_and_bridges_a_note() {
        use crate::message::{Direction, Event, OscArg, Payload};
        use crate::router::Rule;

        let preset = PRESETS.iter().find(|p| p.id == "osc-to-midi").unwrap();
        let config = parse(preset).unwrap();

        let event = Event::new(
            "osc-main".into(),
            Direction::In,
            Payload::Osc {
                addr: "/note/on".into(),
                args: vec![OscArg::Int(60), OscArg::Int(100)],
            },
        );

        let mut bridged = None;
        for rule_config in &config.rules {
            let rule = Rule::from_config(rule_config, 0);
            if !rule.when.matches(&event) {
                continue;
            }
            if let Some(payload) = rule.outbound(&event, false) {
                bridged = Some(payload.into_owned());
            }
        }
        assert_eq!(
            bridged,
            Some(Payload::Midi1 {
                bytes: vec![0x90, 60, 100]
            })
        );
    }

    #[test]
    fn preset_ids_are_unique() {
        let mut ids: Vec<_> = PRESETS.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PRESETS.len());
    }

    // ---- user presets -----------------------------------------------------

    #[test]
    fn slug_keeps_a_usable_file_name() {
        assert_eq!(slug("Studio mixer").as_deref(), Some("studio-mixer"));
        assert_eq!(slug("  Live/Set 2  ").as_deref(), Some("live-set-2"));
        assert_eq!(slug("già fatto").as_deref(), Some("gi-fatto"));
        assert_eq!(slug("---").as_deref(), None);
        assert_eq!(slug("   ").as_deref(), None);
        assert_eq!(slug("").as_deref(), None);
    }

    #[test]
    fn a_saved_preset_can_be_listed_loaded_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.ui.font_size = 21.0;

        let saved = save_user_in(dir.path(), "Mio setup", &config).unwrap();
        assert_eq!(saved.id, "mio-setup");
        assert!(saved.path.exists());

        let listed = list_user_in(dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "mio-setup");

        let loaded = load_user(&listed[0]).unwrap();
        assert_eq!(loaded.ui.font_size, 21.0);

        delete_user(&listed[0]).unwrap();
        assert!(list_user_in(dir.path()).is_empty());
    }

    #[test]
    fn saving_twice_replaces_the_preset_instead_of_duplicating_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        save_user_in(dir.path(), "live", &config).unwrap();
        config.sources.clear();
        save_user_in(dir.path(), "Live", &config).unwrap();

        let listed = list_user_in(dir.path());
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert!(load_user(&listed[0]).unwrap().sources.is_empty());
    }

    #[test]
    fn listing_ignores_files_that_are_not_presets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "ciao").unwrap();
        std::fs::write(dir.path().join("rotto.toml.bak"), "x").unwrap();
        save_user_in(dir.path(), "buono", &Config::default()).unwrap();

        let listed = list_user_in(dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "buono");
    }

    #[test]
    fn an_empty_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save_user_in(dir.path(), "  ", &Config::default()).is_err());
    }

    #[test]
    fn a_missing_directory_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_user_in(&dir.path().join("assente")).is_empty());
    }
}
