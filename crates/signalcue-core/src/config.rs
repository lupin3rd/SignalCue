//! Configuration schema, persistence and validation.
//!
//! The configuration file is the single source of truth: the GUI edits a copy,
//! the engine applies it. See SPEC.md §7.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::message::{DestinationId, RuleId, SourceId};
use crate::midi::MidiKind;

pub const SCHEMA_VERSION: u32 = 1;

fn default_true() -> bool {
    true
}

fn default_bind() -> String {
    "0.0.0.0".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
    #[serde(default)]
    pub destinations: Vec<DestinationConfig>,
    #[serde(default)]
    pub rules: Vec<RuleConfig>,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ui: UiConfig::default(),
            sources: vec![SourceConfig::OscUdp {
                id: "osc-main".to_string(),
                enabled: true,
                bind: default_bind(),
                port: 9000,
            }],
            destinations: Vec::new(),
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_ring_capacity")]
    pub ring_capacity: usize,
    /// Dimensione del testo dei messaggi, in punti.
    ///
    /// Riguarda il log e il pannello di dettaglio, non i pannelli laterali: chi
    /// non legge i messaggi deve poterli ingrandire senza che il resto
    /// dell'interfaccia si sfaldi. Il valore viene limitato a
    /// [`FONT_SIZE_RANGE`].
    ///
    /// È una misura *dentro* lo zoom: il testo effettivo è `font_size * zoom`.
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    /// Ingrandimento dell'interfaccia intera: 1.0 è la misura normale.
    ///
    /// I pulsanti A+/A− della barra in alto cambiano questo valore, non
    /// `font_size`: chi fatica a leggere vuole tutto più grande, non solo i
    /// messaggi. Il valore viene limitato a [`ZOOM_RANGE`].
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    /// Mostra il waterfall delle note MIDI in fondo alla finestra.
    ///
    /// `note_view` è il nome usato nella prima stesura del campo: accettato in
    /// lettura così una configurazione già scritta non impedisce l'avvio.
    #[serde(default = "default_true", alias = "note_view")]
    pub show_notes: bool,
    /// Mostra il pannello sinistro (sorgenti, destinazioni, preset).
    #[serde(default = "default_true")]
    pub show_io: bool,
    /// Mostra il pannello destro (regole di routing).
    #[serde(default = "default_true")]
    pub show_routing: bool,
}

/// Limiti della dimensione del testo dei messaggi, in punti.
pub const FONT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 9.0..=28.0;

/// Limiti dell'ingrandimento dell'interfaccia.
///
/// Sotto 0.75 i testi da 10 pt diventano illeggibili; sopra 1.75 la finestra
/// minima non contiene più niente di utile.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.75..=1.75;

/// Ingrandimento predefinito: nessuno.
pub const DEFAULT_ZOOM: f32 = 1.0;

/// Dimensione predefinita del testo dei messaggi, in punti.
pub const DEFAULT_FONT_SIZE: f32 = 12.5;

fn default_language() -> String {
    "it".to_string()
}

fn default_ring_capacity() -> usize {
    100_000
}

fn default_font_size() -> f32 {
    DEFAULT_FONT_SIZE
}

fn default_zoom() -> f32 {
    DEFAULT_ZOOM
}

impl UiConfig {
    /// Dimensione del testo dei messaggi, normalizzata nei limiti ammessi.
    pub fn font_size(&self) -> f32 {
        if self.font_size.is_finite() {
            self.font_size
                .clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
        } else {
            DEFAULT_FONT_SIZE
        }
    }

    /// Ingrandimento dell'interfaccia, normalizzato nei limiti ammessi.
    pub fn zoom(&self) -> f32 {
        if self.zoom.is_finite() {
            self.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end())
        } else {
            DEFAULT_ZOOM
        }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            language: default_language(),
            ring_capacity: 100_000,
            font_size: default_font_size(),
            zoom: default_zoom(),
            show_notes: true,
            show_io: true,
            show_routing: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SourceConfig {
    OscUdp {
        id: SourceId,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_bind")]
        bind: String,
        port: u16,
    },
    /// MIDI input port selected by name pattern: indices are not stable.
    MidiIn {
        id: SourceId,
        #[serde(default = "default_true")]
        enabled: bool,
        port: String,
    },
    /// Virtual port created by SignalCue itself (ALSA on Linux).
    MidiVirtualIn {
        id: SourceId,
        #[serde(default = "default_true")]
        enabled: bool,
        name: String,
    },
    /// Replay a JSONL capture produced by the recorder.
    Replay {
        id: SourceId,
        #[serde(default = "default_true")]
        enabled: bool,
        file: String,
        #[serde(default = "default_speed")]
        speed: f32,
        #[serde(default)]
        repeat: bool,
    },
}

fn default_speed() -> f32 {
    1.0
}

impl SourceConfig {
    pub fn id(&self) -> &str {
        match self {
            SourceConfig::OscUdp { id, .. }
            | SourceConfig::MidiIn { id, .. }
            | SourceConfig::MidiVirtualIn { id, .. }
            | SourceConfig::Replay { id, .. } => id,
        }
    }

    pub fn enabled(&self) -> bool {
        match self {
            SourceConfig::OscUdp { enabled, .. }
            | SourceConfig::MidiIn { enabled, .. }
            | SourceConfig::MidiVirtualIn { enabled, .. }
            | SourceConfig::Replay { enabled, .. } => *enabled,
        }
    }

    pub fn set_enabled(&mut self, value: bool) {
        match self {
            SourceConfig::OscUdp { enabled, .. }
            | SourceConfig::MidiIn { enabled, .. }
            | SourceConfig::MidiVirtualIn { enabled, .. }
            | SourceConfig::Replay { enabled, .. } => *enabled = value,
        }
    }

    /// Short label for the UI, e.g. `:9000` or `KeyStep*`.
    pub fn detail(&self) -> String {
        match self {
            SourceConfig::OscUdp { bind, port, .. } => format!("{bind}:{port}"),
            SourceConfig::MidiIn { port, .. } => port.clone(),
            SourceConfig::MidiVirtualIn { name, .. } => name.clone(),
            SourceConfig::Replay { file, speed, .. } => format!("{file} x{speed}"),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            SourceConfig::OscUdp { .. } => "osc-udp",
            SourceConfig::MidiIn { .. } => "midi-in",
            SourceConfig::MidiVirtualIn { .. } => "midi-virtual-in",
            SourceConfig::Replay { .. } => "replay",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DestinationConfig {
    OscUdp {
        id: DestinationId,
        host: String,
        port: u16,
    },
    MidiOut {
        id: DestinationId,
        /// Name pattern of an existing output port.
        port: String,
    },
    MidiVirtualOut {
        id: DestinationId,
        name: String,
    },
}

impl DestinationConfig {
    pub fn id(&self) -> &str {
        match self {
            DestinationConfig::OscUdp { id, .. }
            | DestinationConfig::MidiOut { id, .. }
            | DestinationConfig::MidiVirtualOut { id, .. } => id,
        }
    }

    pub fn detail(&self) -> String {
        match self {
            DestinationConfig::OscUdp { host, port, .. } => format!("{host}:{port}"),
            DestinationConfig::MidiOut { port, .. } => port.clone(),
            DestinationConfig::MidiVirtualOut { name, .. } => name.clone(),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            DestinationConfig::OscUdp { .. } => "osc-udp",
            DestinationConfig::MidiOut { .. } => "midi-out",
            DestinationConfig::MidiVirtualOut { .. } => "midi-virtual-out",
        }
    }

    pub fn is_osc(&self) -> bool {
        matches!(self, DestinationConfig::OscUdp { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleConfig {
    pub id: RuleId,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Stop evaluating further rules after this one matches.
    #[serde(default)]
    pub stop: bool,
    #[serde(default)]
    pub when: MatchConfig,
    #[serde(default)]
    pub to: Vec<DestinationId>,
    /// Protocol conversion applied per destination (SPEC §6.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<BridgeConfig>,
    /// Rewrite / scale / throttle / drop applied after the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<TransformConfig>,
}

fn default_bridge_args() -> Vec<BridgeField> {
    vec![BridgeField::Value]
}

fn default_channel() -> u8 {
    1
}

/// MIDI 1.0 to OSC conversion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BridgeConfig {
    MidiToOsc {
        /// Template: `{ch}`, `{note}`, `{vel}`, `{cc}`, `{val}`, `{kind}`, `{raw}`.
        address: String,
        /// When set, values are mapped from their natural range into this one
        /// and emitted as floats; otherwise they stay integers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f32; 2]>,
        #[serde(default = "default_bridge_args")]
        args: Vec<BridgeField>,
    },
    OscToMidi {
        /// 1-based MIDI channel.
        #[serde(default = "default_channel")]
        channel: u8,
        message: MidiMessageKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note_arg: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        velocity_arg: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cc_arg: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_arg: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BridgeField {
    Value,
    Note,
    Velocity,
    Cc,
    Channel,
    Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MidiMessageKind {
    NoteOn,
    NoteOff,
    ControlChange,
    ProgramChange,
    PitchBend,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConfig {
    /// New OSC address; `{addr}`, `{0}`, `{1}`... are substituted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleConfig>,
    /// Minimum interval between two events matched by this rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle_ms: Option<u32>,
    #[serde(default)]
    pub drop: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleConfig {
    pub from: [f32; 2],
    pub to: [f32; 2],
    /// Argument index; all numeric arguments when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg: Option<usize>,
    #[serde(default = "default_true")]
    pub clamp: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchConfig {
    /// Glob over the source id, e.g. `midi-*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// OSC address pattern, e.g. `/mixer/*/fader`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc: Option<String>,
    /// OSC type tag pattern, e.g. `ff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_types: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi: Option<MidiMatchConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MidiMatchConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<MidiKind>>,
    /// Inclusive 1-based channel range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<[u8; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationIssue {
    pub severity: Severity,
    pub message: String,
}

impl fmt::Display for ValidationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match self.severity {
            Severity::Error => "errore",
            Severity::Warning => "avviso",
        };
        write!(f, "{tag}: {}", self.message)
    }
}

impl Config {
    pub fn validate(&self) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        let mut push = |severity: Severity, message: String| {
            issues.push(ValidationIssue { severity, message })
        };

        if self.schema_version != SCHEMA_VERSION {
            push(
                Severity::Error,
                format!(
                    "schema_version {} non supportata (attesa {SCHEMA_VERSION})",
                    self.schema_version
                ),
            );
        }

        let mut seen_ids = HashSet::new();
        let mut bind_ports = HashSet::new();

        if !FONT_SIZE_RANGE.contains(&self.ui.font_size) {
            push(
                Severity::Warning,
                format!(
                    "ui.font_size fuori da {:.0}..={:.0}: viene limitato",
                    FONT_SIZE_RANGE.start(),
                    FONT_SIZE_RANGE.end()
                ),
            );
        }

        if !ZOOM_RANGE.contains(&self.ui.zoom) {
            push(
                Severity::Warning,
                format!(
                    "ui.zoom fuori da {:.2}..={:.2}: viene limitato",
                    ZOOM_RANGE.start(),
                    ZOOM_RANGE.end()
                ),
            );
        }

        for source in &self.sources {
            if !seen_ids.insert(source.id().to_string()) {
                push(
                    Severity::Error,
                    format!("id sorgente duplicato: {}", source.id()),
                );
            }
            match source {
                SourceConfig::OscUdp { id, bind, port, .. } => {
                    if *port == 0 {
                        push(Severity::Error, format!("{id}: porta OSC 0 non valida"));
                    }
                    let key = (bind.clone(), *port);
                    if !bind_ports.insert(key) {
                        push(
                            Severity::Error,
                            format!("{id}: due listener sulla stessa {bind}:{port}"),
                        );
                    }
                    if bind.parse::<std::net::IpAddr>().is_err() {
                        push(
                            Severity::Warning,
                            format!("{id}: '{bind}' non è un indirizzo IP, uso 0.0.0.0"),
                        );
                    }
                }
                SourceConfig::MidiIn { id, port, .. } => {
                    if port.trim().is_empty() {
                        push(Severity::Error, format!("{id}: nome porta MIDI vuoto"));
                    }
                }
                SourceConfig::MidiVirtualIn { id, name, .. } => {
                    if name.trim().is_empty() {
                        push(Severity::Error, format!("{id}: nome porta virtuale vuoto"));
                    }
                }
                SourceConfig::Replay {
                    id, file, speed, ..
                } => {
                    if file.trim().is_empty() {
                        push(
                            Severity::Error,
                            format!("{id}: file di replay non specificato"),
                        );
                    } else if !Path::new(file).exists() {
                        push(
                            Severity::Warning,
                            format!("{id}: file di replay non trovato: {file}"),
                        );
                    }
                    if !(0.1..=20.0).contains(speed) {
                        push(
                            Severity::Error,
                            format!("{id}: velocità di replay {speed} fuori intervallo 0.1-20"),
                        );
                    }
                }
            }
        }

        // Virtual port names are visible to other applications: duplicates are
        // indistinguishable there, so reject them here (spike finding #4).
        let mut virtual_names = HashSet::new();
        for source in &self.sources {
            if let SourceConfig::MidiVirtualIn { name, .. } = source
                && !virtual_names.insert(name.trim())
            {
                push(
                    Severity::Error,
                    format!("nome porta virtuale duplicato: {name}"),
                );
            }
        }
        for destination in &self.destinations {
            if let DestinationConfig::MidiVirtualOut { name, .. } = destination
                && !virtual_names.insert(name.trim())
            {
                push(
                    Severity::Error,
                    format!("nome porta virtuale duplicato: {name}"),
                );
            }
        }

        for destination in &self.destinations {
            if !seen_ids.insert(destination.id().to_string()) {
                push(
                    Severity::Error,
                    format!("id destinazione duplicato: {}", destination.id()),
                );
            }
            match destination {
                DestinationConfig::OscUdp { id, host, port } => {
                    if *port == 0 {
                        push(Severity::Error, format!("{id}: porta OSC 0 non valida"));
                    }
                    if host.trim().is_empty() {
                        push(Severity::Error, format!("{id}: host vuoto"));
                    }
                }
                DestinationConfig::MidiOut { id, port } => {
                    if port.trim().is_empty() {
                        push(Severity::Error, format!("{id}: nome porta MIDI vuoto"));
                    }
                }
                DestinationConfig::MidiVirtualOut { id, name } => {
                    if name.trim().is_empty() {
                        push(Severity::Error, format!("{id}: nome porta virtuale vuoto"));
                    }
                }
            }
        }

        let destination_ids: HashSet<&str> = self.destinations.iter().map(|d| d.id()).collect();
        let mut rule_ids = HashSet::new();

        for rule in &self.rules {
            if !rule_ids.insert(rule.id.as_str()) {
                push(Severity::Error, format!("id regola duplicato: {}", rule.id));
            }
            let drops = rule.then.as_ref().map(|t| t.drop).unwrap_or(false);
            if rule.to.is_empty() && !drops {
                push(
                    Severity::Warning,
                    format!("regola '{}': nessuna destinazione", rule.name),
                );
            }
            for target in &rule.to {
                if !destination_ids.contains(target.as_str()) {
                    push(
                        Severity::Error,
                        format!(
                            "regola '{}': destinazione sconosciuta '{target}'",
                            rule.name
                        ),
                    );
                }
            }
            if let Some(range) = rule.when.midi.as_ref().and_then(|m| m.channel)
                && (range[0] < 1 || range[1] > 16 || range[0] > range[1])
            {
                push(
                    Severity::Error,
                    format!("regola '{}': intervallo canali non valido", rule.name),
                );
            }
            if let Some(pattern) = &rule.when.osc
                && !pattern.starts_with('/')
                && pattern != "*"
            {
                push(
                    Severity::Warning,
                    format!(
                        "regola '{}': il pattern OSC '{pattern}' non inizia con '/'",
                        rule.name
                    ),
                );
            }
            validate_bridge(rule, &mut push);
            validate_transform(rule, &mut push);
        }

        issues
    }

    pub fn has_errors(&self) -> bool {
        self.validate()
            .iter()
            .any(|i| i.severity == Severity::Error)
    }

    pub fn load_or_default(path: &Path) -> Result<(Config, bool), ConfigError> {
        if !path.exists() {
            let config = Config::default();
            config.save(path)?;
            return Ok((config, true));
        }
        let text = std::fs::read_to_string(path).map_err(ConfigError::Io)?;
        let config: Config = toml::from_str(&text).map_err(ConfigError::Parse)?;
        Ok((config, false))
    }

    /// Write atomically: a crash never leaves a half-written configuration.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(ConfigError::Io)?;
        }
        let text = toml::to_string_pretty(self).map_err(ConfigError::Serialize)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(ConfigError::Io)?;
        std::fs::rename(&tmp, path).map_err(ConfigError::Io)?;
        Ok(())
    }

    /// Config file location, delegated to the platform layer.
    pub fn default_path() -> Option<PathBuf> {
        crate::platform::config_dir().map(|dir| dir.join("config.toml"))
    }
}

fn validate_bridge(rule: &RuleConfig, push: &mut impl FnMut(Severity, String)) {
    let Some(bridge) = &rule.bridge else {
        return;
    };
    let has_osc_match = rule.when.osc.is_some() || rule.when.osc_types.is_some();
    let has_midi_match = rule.when.midi.is_some();

    match bridge {
        BridgeConfig::MidiToOsc { address, range, .. } => {
            if address.trim().is_empty() {
                push(
                    Severity::Error,
                    format!("regola '{}': indirizzo del bridge vuoto", rule.name),
                );
            } else if !address.trim_start().starts_with('/') {
                push(
                    Severity::Warning,
                    format!(
                        "regola '{}': l'indirizzo del bridge '{address}' non inizia con '/'",
                        rule.name
                    ),
                );
            }
            if let Some([lo, hi]) = range
                && (lo - hi).abs() < f32::EPSILON
            {
                push(
                    Severity::Error,
                    format!("regola '{}': range del bridge degenere", rule.name),
                );
            }
            if has_osc_match {
                push(
                    Severity::Error,
                    format!(
                        "regola '{}': un bridge MIDI->OSC non può avere un match OSC",
                        rule.name
                    ),
                );
            }
        }
        BridgeConfig::OscToMidi {
            channel,
            message,
            note_arg,
            cc_arg,
            value_arg,
            ..
        } => {
            if !(1..=16).contains(channel) {
                push(
                    Severity::Error,
                    format!("regola '{}': canale MIDI del bridge fuori range", rule.name),
                );
            }
            if has_midi_match {
                push(
                    Severity::Error,
                    format!(
                        "regola '{}': un bridge OSC->MIDI non può avere un match MIDI",
                        rule.name
                    ),
                );
            }
            let missing = match message {
                MidiMessageKind::NoteOn | MidiMessageKind::NoteOff => note_arg.is_none(),
                MidiMessageKind::ControlChange => cc_arg.is_none() || value_arg.is_none(),
                MidiMessageKind::ProgramChange | MidiMessageKind::PitchBend => value_arg.is_none(),
            };
            if missing {
                push(
                    Severity::Error,
                    format!(
                        "regola '{}': al bridge OSC->MIDI mancano gli indici degli argomenti",
                        rule.name
                    ),
                );
            }
        }
    }
}

fn validate_transform(rule: &RuleConfig, push: &mut impl FnMut(Severity, String)) {
    let Some(transform) = &rule.then else {
        return;
    };
    if let Some(scale) = &transform.scale
        && (scale.from[0] - scale.from[1]).abs() < f32::EPSILON
    {
        push(
            Severity::Error,
            format!("regola '{}': scale.from degenere", rule.name),
        );
    }
    if transform.throttle_ms == Some(0) {
        push(
            Severity::Warning,
            format!("regola '{}': throttle_ms = 0 ignorato", rule.name),
        );
    }
    if transform.drop && (transform.address.is_some() || transform.scale.is_some()) {
        push(
            Severity::Warning,
            format!(
                "regola '{}': drop ha effetto, rewrite e scale vengono ignorati",
                rule.name
            ),
        );
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("lettura configurazione fallita: {0}")]
    Io(#[from] std::io::Error),
    #[error("configurazione non valida: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("serializzazione configurazione fallita: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config::default()
    }

    #[test]
    fn missing_ui_section_keeps_documented_defaults() {
        let config: Config = toml::from_str("schema_version = 1\n").unwrap();
        assert_eq!(config.ui.ring_capacity, 100_000);
        assert_eq!(config.ui.language, "it");
        assert_eq!(config.ui.font_size, DEFAULT_FONT_SIZE);
        assert!(config.ui.show_notes);
        assert!(config.ui.show_io);
        assert!(config.ui.show_routing);
    }

    #[test]
    fn font_size_is_clamped_and_never_nan() {
        let mut ui = UiConfig {
            font_size: 90.0,
            ..UiConfig::default()
        };
        assert_eq!(ui.font_size(), *FONT_SIZE_RANGE.end());
        ui.font_size = 1.0;
        assert_eq!(ui.font_size(), *FONT_SIZE_RANGE.start());
        ui.font_size = f32::NAN;
        assert_eq!(ui.font_size(), DEFAULT_FONT_SIZE);
    }

    #[test]
    fn zoom_defaults_to_normal_and_is_clamped() {
        let mut ui = UiConfig::default();
        assert_eq!(ui.zoom(), DEFAULT_ZOOM);
        ui.zoom = 9.0;
        assert_eq!(ui.zoom(), *ZOOM_RANGE.end());
        ui.zoom = 0.1;
        assert_eq!(ui.zoom(), *ZOOM_RANGE.start());
        ui.zoom = f32::NAN;
        assert_eq!(ui.zoom(), DEFAULT_ZOOM);
    }

    #[test]
    fn out_of_range_zoom_is_a_warning_not_an_error() {
        let mut config = sample();
        config.ui.zoom = 4.0;
        assert!(!config.has_errors());
        assert!(config.validate().iter().any(|i| i.message.contains("zoom")));
    }

    /// Una configurazione scritta prima dello zoom deve continuare a leggersi.
    #[test]
    fn a_config_without_zoom_gets_the_default() {
        let config: Config = toml::from_str("schema_version = 1\n").unwrap();
        assert_eq!(config.ui.zoom, DEFAULT_ZOOM);
        assert_eq!(config.ui.zoom(), 1.0);
    }

    #[test]
    fn out_of_range_font_size_is_a_warning_not_an_error() {
        let mut config = sample();
        config.ui.font_size = 90.0;
        assert!(!config.has_errors());
        assert!(
            config
                .validate()
                .iter()
                .any(|i| i.message.contains("font_size"))
        );
    }

    #[test]
    fn the_old_note_view_key_still_loads() {
        // A configuration written before the rename must not stop the app from
        // starting: `deny_unknown_fields` would reject it.
        let config: Config =
            toml::from_str("schema_version = 1\n[ui]\nnote_view = false\nshow_io = false\n")
                .unwrap();
        assert!(!config.ui.show_notes);
        assert!(!config.ui.show_io);
        assert!(config.ui.show_routing);
    }

    #[test]
    fn ui_preferences_survive_a_toml_round_trip() {
        let mut config = sample();
        config.ui.font_size = 18.0;
        config.ui.show_notes = false;
        config.ui.show_io = false;
        config.ui.show_routing = false;
        let text = toml::to_string_pretty(&config).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.ui.font_size, 18.0);
        assert!(!back.ui.show_notes);
        assert!(!back.ui.show_io);
        assert!(!back.ui.show_routing);
    }

    #[test]
    fn default_config_is_valid() {
        assert!(sample().validate().is_empty(), "{:?}", sample().validate());
    }

    #[test]
    fn duplicate_source_ids_are_errors() {
        let mut config = sample();
        config.sources.push(SourceConfig::OscUdp {
            id: "osc-main".into(),
            enabled: true,
            bind: "0.0.0.0".into(),
            port: 9001,
        });
        assert!(config.has_errors());
    }

    #[test]
    fn two_listeners_on_same_port_are_rejected() {
        let mut config = Config::default();
        config.sources.push(SourceConfig::OscUdp {
            id: "second".into(),
            enabled: true,
            bind: "0.0.0.0".into(),
            port: 9000,
        });
        assert!(config.has_errors());
    }

    #[test]
    fn duplicate_virtual_port_names_are_rejected() {
        let mut config = Config::default();
        config.sources.push(SourceConfig::MidiVirtualIn {
            id: "v1".into(),
            enabled: true,
            name: "Bus A".into(),
        });
        config.destinations.push(DestinationConfig::MidiVirtualOut {
            id: "v2".into(),
            name: "Bus A".into(),
        });
        assert!(config.has_errors());
    }

    #[test]
    fn unknown_destination_reference_is_an_error() {
        let mut config = sample();
        config.rules.push(RuleConfig {
            id: "r1".into(),
            name: "nope".into(),
            enabled: true,
            stop: false,
            when: MatchConfig::default(),
            to: vec!["ghost".into()],
            bridge: None,
            then: None,
        });
        assert!(config.has_errors());
    }

    #[test]
    fn roundtrips_through_toml() {
        let mut config = Config::default();
        config.destinations.push(DestinationConfig::OscUdp {
            id: "td".into(),
            host: "127.0.0.1".into(),
            port: 7000,
        });
        config.rules.push(RuleConfig {
            id: "r1".into(),
            name: "CC".into(),
            enabled: true,
            stop: false,
            when: MatchConfig {
                source: Some("midi-*".into()),
                midi: Some(MidiMatchConfig {
                    status: Some(vec![MidiKind::ControlChange]),
                    channel: Some([1, 16]),
                    ..Default::default()
                }),
                ..Default::default()
            },
            to: vec!["td".into()],
            bridge: None,
            then: None,
        });
        let text = toml::to_string_pretty(&config).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(config, back);
        assert!(back.validate().is_empty());
    }

    #[test]
    fn spec_example_config_parses() {
        let text = r#"
schema_version = 1

[ui]
language = "it"

[[sources]]
id = "osc-main"
kind = "osc-udp"
enabled = true
bind = "0.0.0.0"
port = 9000

[[sources]]
id = "midi-keys"
kind = "midi-in"
port = "KeyStep*"

[[destinations]]
id = "td"
kind = "osc-udp"
host = "127.0.0.1"
port = 7000

[[rules]]
id = "cc-ovunque"
name = "Tutti i CC"
to = ["td"]

[rules.when]
source = "midi-*"

[rules.when.midi]
status = ["control-change"]
channel = [1, 16]
"#;
        let config: Config = toml::from_str(text).unwrap();
        assert!(config.validate().is_empty(), "{:?}", config.validate());
        assert_eq!(
            config.rules[0].when.midi.as_ref().unwrap().channel,
            Some([1, 16])
        );
    }

    #[test]
    fn save_and_load_roundtrip_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let config = Config::default();
        config.save(&path).unwrap();
        let (loaded, created) = Config::load_or_default(&path).unwrap();
        assert!(!created);
        assert_eq!(config, loaded);
    }

    #[test]
    fn missing_file_creates_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let (config, created) = Config::load_or_default(&path).unwrap();
        assert!(created);
        assert!(path.exists());
        assert_eq!(config, Config::default());
    }
}
