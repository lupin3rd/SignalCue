//! The egui application shell: three columns, a live log, a MIDI note
//! waterfall, and editors for sources, destinations and routing rules.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use signalcue_core::config::{
    BridgeConfig, BridgeField, DestinationConfig, MatchConfig, MidiMatchConfig, MidiMessageKind,
    RuleConfig, ScaleConfig, SourceConfig, TransformConfig,
};
use signalcue_core::midi::note_name;
use signalcue_core::presets::{self, UserPreset};
use signalcue_core::source::midi::{available_input_ports, available_output_ports};
use signalcue_core::{
    Command, Config, Direction, EngineHandle, Event, Payload, Protocol, Snapshot, ipc, platform,
    start,
};

use crate::brand;
use crate::i18n::{Lang, t, tf};
use crate::notes::{NoteBar, NoteTracker, WINDOW_S};
use crate::theme;

/// Project home: the same two links as the VJmix info window, so the two
/// applications answer the same questions in the same place.
const GITHUB_URL: &str = "https://github.com/lupin3rd/SignalCue";
const DONATE_URL: &str = "https://buymeacoffee.com/lupin3rd";

/// Maximum number of rows kept in the on-screen log.
const LOG_CAPACITY: usize = 20_000;
const PORTS_REFRESH: Duration = Duration::from_secs(3);
/// Row height as a multiple of the message font size, spacing excluded.
const LOG_ROW_FACTOR: f32 = 1.5;
/// Below this rate the log is comfortably readable; above it, following the
/// bottom means losing the row you were reading.
const LOG_BUSY_RATE: f32 = 300.0;

pub struct SignalCueApp {
    backend: Backend,
    /// False in modalità remota: il file di configurazione è del daemon.
    save_config: bool,
    config: Config,
    config_path: PathBuf,
    snapshot: Arc<Snapshot>,
    last_seq: u64,

    history: VecDeque<Event>,
    log: VecDeque<Event>,
    selected: Option<Event>,
    filter: String,
    paused: bool,
    show_out: bool,
    follow: bool,
    /// Scroll position of the log when `follow` is off, in content points.
    ///
    /// The app owns this value (it drives `vertical_scroll_offset`) because the
    /// engine-side `stick_to_bottom` renders one frame behind the content and
    /// re-draws rows in place while the log is full: that is the flicker.
    log_offset: f32,
    /// Height of the log viewport measured on the previous frame.
    log_viewport_h: f32,
    /// Rows dropped from the top of `log` since the last frame: the view is
    /// shifted by the same amount so that the text under the cursor stays put.
    log_trimmed: usize,

    /// MIDI note activity, rebuilt from the event stream.
    notes: NoteTracker,

    /// Finestra delle informazioni (versione, repository, donazioni).
    about_open: bool,
    /// Zoom chiesto a egui e non ancora attivo: egui lo applica al passaggio
    /// successivo, quindi senza questo la configurazione verrebbe sovrascritta
    /// con il valore vecchio prima che il nuovo abbia effetto.
    zoom_requested: Option<f32>,

    lang: Lang,
    toast: Option<(String, Instant)>,

    new_osc_port: u16,
    new_virtual_in: String,
    new_midi_in: String,
    new_osc_host: String,
    new_osc_dest_port: u16,
    new_midi_out: String,
    new_virtual_out: String,

    rule_draft: RuleDraft,
    /// Regola in modifica: id e copia originale, per non perdere i campi che
    /// il form non gestisce (per esempio `osc_types`).
    editing_rule: Option<(String, RuleConfig)>,

    replay_file: String,
    replay_speed: f32,
    replay_loop: bool,

    input_ports: Vec<String>,
    output_ports: Vec<String>,
    ports_age: Instant,

    preset_pending: Option<PresetChoice>,
    /// Preset salvati dall'utente, riletti dal disco quando servono.
    user_presets: Vec<UserPreset>,
    presets_open: bool,
    preset_name: String,
    preset_delete_pending: Option<String>,
    /// Id del primo passo di una cancellazione da confermare.
    pending_delete: Option<String>,

    frame_time: Instant,
    fps: f32,
}

impl SignalCueApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        mut config: Config,
        config_path: PathBuf,
        socket: Option<PathBuf>,
    ) -> Self {
        theme::install(&cc.egui_ctx);
        // The zoom belongs to the context, the value to the configuration: it is
        // applied here and then kept in sync in `update`.
        let zoom = config.ui.zoom();
        cc.egui_ctx.set_zoom_factor(zoom);
        // A hand-edited configuration must not produce a 2-point or a 200-point
        // log: the range is enforced in one place.
        config.ui.font_size = config.ui.font_size();

        let mut config_path = config_path;
        let (backend, save_config) = match socket {
            Some(path) => match RemoteBackend::start(&path) {
                Ok(remote) => {
                    // The daemon owns the show: adopt its configuration and its
                    // path, otherwise the GUI would display (and later push) a
                    // different configuration than the one actually running.
                    config = remote.config().clone();
                    if let Some(remote_path) = remote.config_path() {
                        config_path = PathBuf::from(remote_path);
                    }
                    (Backend::Remote(remote), false)
                }
                Err(err) => {
                    // A daemon that is not there must not lose the user's window:
                    // fall back to a local engine and say so in the status bar.
                    eprintln!("connessione al daemon fallita ({err}); avvio locale");
                    let ring = config.ui.ring_capacity.max(1_000);
                    (
                        Backend::Local(
                            start(config.clone(), ring).expect("avvio del motore fallito"),
                        ),
                        true,
                    )
                }
            },
            None => {
                let ring = config.ui.ring_capacity.max(1_000);
                (
                    Backend::Local(start(config.clone(), ring).expect("avvio del motore fallito")),
                    true,
                )
            }
        };
        let lang = Lang::from_code(&config.ui.language);

        let mut app = Self {
            backend,
            save_config,
            config,
            config_path,
            snapshot: Arc::new(Snapshot::default()),
            last_seq: 0,
            history: VecDeque::new(),
            log: VecDeque::new(),
            selected: None,
            filter: String::new(),
            paused: false,
            show_out: true,
            follow: true,
            log_offset: 0.0,
            log_viewport_h: 300.0,
            log_trimmed: 0,
            notes: NoteTracker::new(),
            about_open: false,
            zoom_requested: Some(zoom),
            lang,
            toast: None,
            new_osc_port: 9000,
            new_virtual_in: "SignalCue A".to_string(),
            new_midi_in: String::new(),
            new_osc_host: "127.0.0.1".to_string(),
            new_osc_dest_port: 7000,
            new_midi_out: String::new(),
            new_virtual_out: "SignalCue Out".to_string(),
            rule_draft: RuleDraft::fresh(),
            editing_rule: None,
            replay_file: String::new(),
            replay_speed: 1.0,
            replay_loop: false,
            input_ports: Vec::new(),
            output_ports: Vec::new(),
            ports_age: Instant::now() - PORTS_REFRESH,
            preset_pending: None,
            user_presets: presets::list_user(),
            presets_open: false,
            preset_name: String::new(),
            preset_delete_pending: None,
            pending_delete: None,
            frame_time: Instant::now(),
            fps: 60.0,
        };
        app.refresh_ports();
        app
    }

    // ---- engine plumbing ---------------------------------------------------

    fn apply(&mut self) {
        self.config.ui.language = self.lang.code().to_string();
        if self.save_config
            && let Err(err) = self.config.save(&self.config_path)
        {
            self.warn(format!("{}: {err}", t(self.lang, "msg-config-error")));
        }
        self.backend.send(Command::SetConfig(self.config.clone()));
    }

    fn warn(&mut self, message: String) {
        self.toast = Some((message, Instant::now()));
    }

    fn refresh_ports(&mut self) {
        self.input_ports = available_input_ports();
        self.output_ports = available_output_ports();
        self.ports_age = Instant::now();
    }

    fn note_view(&self) -> bool {
        self.config.ui.show_notes
    }

    /// Size of the message text, in points, limited to the configured range.
    fn message_font(&self) -> f32 {
        self.config.ui.font_size()
    }

    /// Ingrandisce o riduce tutta l'interfaccia di uno scalino.
    ///
    /// Il passo è del 10%, lo stesso di Ctrl +/- di egui: cambiare font con i
    /// pulsanti non deve dare risultati diversi da cambiarlo con la tastiera.
    fn step_zoom(&mut self, delta: f32) {
        let next = self.config.ui.zoom() + delta;
        let clamped = next.clamp(
            *signalcue_core::config::ZOOM_RANGE.start(),
            *signalcue_core::config::ZOOM_RANGE.end(),
        );
        self.config.ui.zoom = (clamped * 100.0).round() / 100.0;
    }

    /// Applica al contesto lo zoom della configurazione, se diverso.
    fn push_zoom(&mut self, ctx: &egui::Context) {
        let wanted = self.config.ui.zoom();
        if (ctx.zoom_factor() - wanted).abs() > 0.001 {
            ctx.set_zoom_factor(wanted);
            self.zoom_requested = Some(wanted);
        }
    }

    fn pump(&mut self) {
        // Drain the shared queue even when the view is paused, so that the
        // engine never accumulates a backlog; we simply do not display it.
        let events = self.backend.drain();
        let snapshot = self.backend.snapshot();
        self.last_seq = snapshot.seq;

        let capacity = self.config.ui.ring_capacity.max(1_000);
        for event in &events {
            // The note view always shows the present: pausing the log freezes
            // the rows, not the instrument display.
            self.notes.ingest(event);

            if self.paused {
                continue;
            }
            if event.direction == Direction::Out && !self.show_out {
                continue;
            }
            self.history.push_back(event.clone());
            while self.history.len() > capacity {
                self.history.pop_front();
            }
            if self.matches_filter(event) {
                self.log.push_back(event.clone());
            }
        }

        // Trim once per frame and remember how many rows left the top: while
        // the user is not following, the scroll position is moved by the same
        // amount, otherwise the text would crawl under the pointer at exactly
        // the rate of the incoming traffic.
        while self.log.len() > LOG_CAPACITY {
            self.log.pop_front();
            self.log_trimmed += 1;
        }

        let now = signalcue_core::message::now_mono_ns() as f64 / 1e9;
        self.notes.prune(now);
        self.snapshot = snapshot;
    }

    fn matches_filter(&self, event: &Event) -> bool {
        let needle = self.filter.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        if event.source.to_lowercase().contains(&needle) {
            return true;
        }
        event.payload.summary().to_lowercase().contains(&needle)
    }

    fn rebuild_log(&mut self) {
        self.log.clear();
        // The rows are rebuilt from scratch: an old offset would point at a
        // different event, so go back to the top of the new list.
        self.log_offset = 0.0;
        self.log_trimmed = 0;
        for event in &self.history {
            if self.matches_filter(event) {
                self.log.push_back(event.clone());
                if self.log.len() >= LOG_CAPACITY {
                    break;
                }
            }
        }
    }

    fn unique_id(&self, prefix: &str) -> String {
        let taken = |candidate: &str| {
            self.config.sources.iter().any(|s| s.id() == candidate)
                || self.config.destinations.iter().any(|d| d.id() == candidate)
        };
        (1..)
            .map(|n| format!("{prefix}-{n}"))
            .find(|candidate| !taken(candidate))
            .unwrap_or_else(|| prefix.to_string())
    }

    fn status_of(&self, id: &str) -> Option<&signalcue_core::engine::SourceStatus> {
        self.snapshot.sources.iter().find(|s| s.id == id)
    }

    // ---- UI ----------------------------------------------------------------

    fn top_bar(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut changed = false;

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            // The bar holds the brand, the live counters and the panel
            // switches. On a narrow window something has to give: the subtitle
            // and the peak go first, in that order, instead of overlapping the
            // buttons on the right.
            let width = ui.available_width();
            let show_tagline = width >= 1160.0;
            let show_peak = width >= 1020.0;

            ui.add_space(3.0);
            ui.horizontal(|ui| {
                let tagline = if show_tagline {
                    t(lang, "app-tagline")
                } else {
                    String::new()
                };
                brand::wordmark(ui, &t(lang, "app-name"), &tagline);
                ui.separator();

                let osc_running = self
                    .snapshot
                    .sources
                    .iter()
                    .filter(|s| s.running && s.kind == "osc-udp")
                    .count();
                let midi_running = self
                    .snapshot
                    .sources
                    .iter()
                    .filter(|s| s.running && s.kind.starts_with("midi"))
                    .count();

                theme::dot(
                    ui,
                    if osc_running > 0 {
                        theme::OSC
                    } else {
                        theme::TEXT_DIM
                    },
                );
                ui.label(format!("OSC {osc_running}"));
                ui.add_space(6.0);
                theme::dot(
                    ui,
                    if midi_running > 0 {
                        theme::MIDI
                    } else {
                        theme::TEXT_DIM
                    },
                );
                ui.label(format!("MIDI {midi_running}"));

                ui.separator();
                ui.label(
                    egui::RichText::new(format!("{:>8.1}", self.snapshot.rate))
                        .monospace()
                        .size(15.0),
                );
                ui.label(
                    egui::RichText::new(t(lang, "top-rate"))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
                if show_peak {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {:.0}",
                            t(lang, "top-peak"),
                            self.snapshot.peak_rate
                        ))
                        .size(11.5)
                        .color(theme::TEXT_DIM),
                    );
                }
                if self.snapshot.dropped_total > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            t(lang, "top-dropped"),
                            self.snapshot.dropped_total
                        ))
                        .size(11.5)
                        .color(theme::WARN),
                    );
                }
                if self.snapshot.loop_dropped > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            t(lang, "top-loop"),
                            self.snapshot.loop_dropped
                        ))
                        .size(11.5)
                        .color(theme::WARN),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for candidate in [Lang::En, Lang::It] {
                        if ui
                            .selectable_label(self.lang == candidate, candidate.label())
                            .clicked()
                        {
                            self.lang = candidate;
                            changed = true;
                        }
                    }
                    ui.separator();
                    // Ingrandimento dell'interfaccia intera: chi fatica a
                    // leggere vuole tutto più grande, non solo i messaggi.
                    if ui
                        .small_button("A+")
                        .on_hover_text(t(lang, "top-zoom-bigger"))
                        .clicked()
                    {
                        self.step_zoom(0.1);
                        changed = true;
                    }
                    if ui
                        .small_button(format!("{:.0}%", self.config.ui.zoom() * 100.0))
                        .on_hover_text(t(lang, "top-zoom-reset"))
                        .clicked()
                    {
                        self.config.ui.zoom = signalcue_core::config::DEFAULT_ZOOM;
                        changed = true;
                    }
                    if ui
                        .small_button("A-")
                        .on_hover_text(t(lang, "top-zoom-smaller"))
                        .clicked()
                    {
                        self.step_zoom(-0.1);
                        changed = true;
                    }
                    ui.separator();
                    // Panel switches. They are added right-to-left, so the screen
                    // order is I/O · Routing · Note: the same order as the panels
                    // themselves.
                    if ui
                        .selectable_label(self.note_view(), t(lang, "top-notes"))
                        .on_hover_text(t(lang, "top-notes-hint"))
                        .clicked()
                    {
                        self.config.ui.show_notes = !self.config.ui.show_notes;
                        changed = true;
                    }
                    if ui
                        .selectable_label(self.config.ui.show_routing, t(lang, "top-routing"))
                        .on_hover_text(t(lang, "top-routing-hint"))
                        .clicked()
                    {
                        self.config.ui.show_routing = !self.config.ui.show_routing;
                        changed = true;
                    }
                    if ui
                        .selectable_label(self.config.ui.show_io, t(lang, "top-io"))
                        .on_hover_text(t(lang, "top-io-hint"))
                        .clicked()
                    {
                        self.config.ui.show_io = !self.config.ui.show_io;
                        changed = true;
                    }
                    if !self.snapshot.issues.is_empty() {
                        let response = ui
                            .button(
                                egui::RichText::new(format!(
                                    "! {} {}",
                                    self.snapshot.issues.len(),
                                    t(lang, "status-issues")
                                ))
                                .color(theme::WARN),
                            )
                            .on_hover_text(self.snapshot.issues.join("\n"));
                        let _ = response;
                    }
                });
            });
            ui.add_space(3.0);
        });

        if changed {
            self.push_zoom(ctx);
            self.apply();
        }
    }

    fn side_sources(&mut self, ctx: &egui::Context) {
        if !self.config.ui.show_io {
            return;
        }
        egui::SidePanel::left("sources")
            .resizable(true)
            .default_width(310.0)
            .width_range(230.0..=620.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.sources_ui(ui);
                        ui.add_space(14.0);
                        self.destinations_ui(ui);
                    });
            });
    }

    fn sources_ui(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut changed = false;

        // Presets live here, not in the top bar: a popup attached to a panel
        // that sits at the very top of the window is placed above the visible
        // area by egui and becomes unusable.
        //
        // The menu only *loads*; saving has its own button. A popup that grows
        // with the user's presets cannot also hold the action of the menu: with
        // a few presets the last row ends up cut at the scroll edge, and an
        // action you have to scroll to find is an action nobody finds.
        let manage = add_row(ui, true, &t(lang, "preset-save"), |ui, width| {
            egui::ComboBox::from_id_salt("preset-picker")
                .selected_text(t(lang, "preset-menu"))
                .width(width)
                // egui clips the popup at 300 pt and scrolls: worse than the
                // cut row, so give it room. Past that, scrolling is expected.
                .height(420.0)
                .show_ui(ui, |ui| {
                    ui.label(
                        egui::RichText::new(t(lang, "preset-builtin"))
                            .size(10.5)
                            .color(theme::TEXT_DIM),
                    );
                    for preset in presets::PRESETS {
                        let key = format!("preset-{}", preset.id);
                        if ui.selectable_label(false, tf(lang, &key)).clicked() {
                            self.preset_pending = Some(PresetChoice::Builtin(preset.id));
                        }
                    }
                    if !self.user_presets.is_empty() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(t(lang, "preset-mine"))
                                .size(10.5)
                                .color(theme::TEXT_DIM),
                        );
                        for preset in &self.user_presets {
                            if ui.selectable_label(false, &preset.id).clicked() {
                                self.preset_pending = Some(PresetChoice::User(preset.clone()));
                            }
                        }
                    }
                });
        });

        if manage {
            self.preset_name.clear();
            self.preset_delete_pending = None;
            self.user_presets = presets::list_user();
            self.presets_open = true;
        }

        theme::section_title(ui, &t(lang, "sources-title"), theme::OSC);

        if self.config.sources.is_empty() {
            ui.label(
                egui::RichText::new(t(lang, "sources-empty"))
                    .italics()
                    .color(theme::TEXT_DIM),
            );
        }

        let mut remove: Option<usize> = None;
        for index in 0..self.config.sources.len() {
            let id = self.config.sources[index].id().to_string();
            let detail = self.config.sources[index].detail();
            let kind = self.config.sources[index].kind_label();
            let mut enabled = self.config.sources[index].enabled();
            let status = self.status_of(&id).cloned();

            ui.horizontal(|ui| {
                if ui.checkbox(&mut enabled, "").changed() {
                    self.config.sources[index].set_enabled(enabled);
                    changed = true;
                }
                let color = match &status {
                    Some(status) if status.error.is_some() => theme::ERROR,
                    Some(status) if status.running => theme::OK,
                    _ => theme::TEXT_DIM,
                };
                theme::dot(ui, color);

                // The name shrinks, the right side does not: measure what is
                // needed there first, then give the name what is left. Without
                // this the detail slid under the name as soon as the panel got
                // narrow, which is exactly when the splitter is being dragged.
                let rate = status
                    .as_ref()
                    .filter(|status| status.rate > 0.5)
                    .map(|status| format!("{:.0}/s", status.rate));
                let mut reserve = text_width(ui, "x", egui::TextStyle::Small) + 26.0;
                if let Some(rate) = &rate {
                    reserve += text_width(ui, rate, egui::TextStyle::Small) + 10.0;
                }
                let name_w = (ui.available_width() - reserve).max(48.0);
                elided(ui, egui::RichText::new(&id).strong(), name_w);

                if let Some(rate) = &rate {
                    ui.label(egui::RichText::new(rate).size(11.0).color(theme::TEXT_DIM));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirming = self.pending_delete.as_deref() == Some(id.as_str());
                    let label = if confirming { "ok?" } else { "x" };
                    if ui.small_button(label).clicked() {
                        if confirming {
                            remove = Some(index);
                            self.pending_delete = None;
                        } else {
                            self.pending_delete = Some(id.clone());
                        }
                    }
                    let width = (ui.available_width() - 2.0).max(0.0);
                    if width >= 36.0 {
                        let response = elided_right(
                            ui,
                            egui::RichText::new(&detail)
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                            width,
                        );
                        // Elided is not lost: the full value is one hover away.
                        if font_width(ui, &detail, egui::FontId::monospace(11.0)) > width {
                            response.on_hover_text(&detail);
                        }
                    }
                });
            });

            if let Some(error) = status.as_ref().and_then(|s| s.error.clone()) {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.label(egui::RichText::new(error).size(11.0).color(theme::ERROR));
                    if ui.small_button(t(lang, "sources-retry")).clicked() {
                        self.backend.send(Command::RetryFailed);
                    }
                });
            }
            let _ = kind;
        }

        if let Some(index) = remove {
            self.config.sources.remove(index);
            changed = true;
        }

        ui.add_space(10.0);

        // OSC listener
        add_label(ui, &t(lang, "sources-add-osc"));
        let add = t(lang, "sources-add");
        if add_row(ui, true, &add, |ui, width| {
            ui.add_sized(
                [width, 20.0],
                egui::DragValue::new(&mut self.new_osc_port)
                    .range(1..=65535)
                    .speed(1.0),
            );
        }) {
            let id = self.unique_id("osc");
            self.config.sources.push(SourceConfig::OscUdp {
                id,
                enabled: true,
                bind: "0.0.0.0".to_string(),
                port: self.new_osc_port,
            });
            self.new_osc_port = self.new_osc_port.saturating_add(1);
            changed = true;
        }

        // MIDI input port
        add_label(ui, &t(lang, "sources-add-midi"));
        let ports = self.input_ports.clone();
        let current = self.new_midi_in.clone();
        let none = t(lang, "common-none");
        let can_add = !self.new_midi_in.is_empty();
        if add_row(ui, can_add, &add, |ui, width| {
            egui::ComboBox::from_id_salt("midi-in-port")
                .selected_text(if current.is_empty() {
                    none.clone()
                } else {
                    current.clone()
                })
                .width(width)
                .show_ui(ui, |ui| {
                    for port in &ports {
                        ui.selectable_value(&mut self.new_midi_in, port.clone(), port);
                    }
                });
        }) {
            let id = self.unique_id("midi");
            self.config.sources.push(SourceConfig::MidiIn {
                id,
                enabled: true,
                port: self.new_midi_in.clone(),
            });
            changed = true;
        }

        // Virtual port
        add_label(ui, &t(lang, "sources-add-virtual"));
        let supported = platform::virtual_ports_supported();
        if add_row(ui, supported, &add, |ui, width| {
            ui.add_enabled_ui(supported, |ui| {
                ui.add_sized(
                    [width, 20.0],
                    egui::TextEdit::singleline(&mut self.new_virtual_in).hint_text("SignalCue A"),
                );
            });
        }) && !self.new_virtual_in.trim().is_empty()
        {
            let id = self.unique_id("virt");
            self.config.sources.push(SourceConfig::MidiVirtualIn {
                id,
                enabled: true,
                name: self.new_virtual_in.trim().to_string(),
            });
            changed = true;
        }
        if !supported {
            ui.label(egui::RichText::new("!").color(theme::WARN))
                .on_hover_text(t(lang, "msg-virtual-unsupported"));
        }

        // Replay di una cattura: è una sorgente come le altre. Velocità e ciclo
        // stanno sopra il campo e non accanto: in una colonna stretta tre
        // controlli più il pulsante non ci stanno, e la riga spingeva il
        // pannello oltre la sua larghezza (che poi è il motivo per cui il
        // divisorio sembrava inutile).
        add_label(ui, &t(lang, "replay-add"));
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t(lang, "replay-speed"))
                    .size(11.0)
                    .color(theme::TEXT_DIM),
            );
            ui.add_sized(
                [70.0, 20.0],
                egui::DragValue::new(&mut self.replay_speed)
                    .range(0.1..=20.0)
                    .speed(0.1),
            );
            ui.checkbox(&mut self.replay_loop, t(lang, "replay-loop"));
        });
        if add_row(ui, true, &add, |ui, width| {
            ui.add_sized(
                [width, 20.0],
                egui::TextEdit::singleline(&mut self.replay_file).hint_text("/percorso.jsonl"),
            );
        }) && !self.replay_file.trim().is_empty()
        {
            let id = self.unique_id("replay");
            self.config.sources.push(SourceConfig::Replay {
                id,
                enabled: true,
                file: self.replay_file.trim().to_string(),
                speed: self.replay_speed,
                repeat: self.replay_loop,
            });
            changed = true;
        }

        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(t(lang, "sources-hint-virtual"))
                .size(10.5)
                .color(theme::TEXT_DIM),
        );

        if changed {
            self.apply();
        }
    }

    fn destinations_ui(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut changed = false;
        theme::section_title(ui, &t(lang, "dest-title"), theme::MIDI);

        if self.config.destinations.is_empty() {
            ui.label(
                egui::RichText::new(t(lang, "dest-empty"))
                    .italics()
                    .color(theme::TEXT_DIM),
            );
        }

        let mut remove: Option<usize> = None;
        for index in 0..self.config.destinations.len() {
            let id = self.config.destinations[index].id().to_string();
            let detail = self.config.destinations[index].detail();
            let is_osc = self.config.destinations[index].is_osc();
            let status = self
                .snapshot
                .destinations
                .iter()
                .find(|d| d.id == id)
                .cloned();

            ui.horizontal(|ui| {
                let color = if is_osc { theme::OSC } else { theme::MIDI };
                let open = status.as_ref().map(|s| s.open).unwrap_or(false);
                theme::dot(ui, if open { color } else { theme::TEXT_DIM });

                // Same layout rule as the sources: measure the right side, let
                // the name shrink, elide whatever cannot fit.
                let sent = status
                    .as_ref()
                    .filter(|status| status.sent > 0)
                    .map(|status| format!("{} {}", status.sent, t(lang, "dest-sent")));
                let mut reserve = text_width(ui, "x", egui::TextStyle::Small) + 26.0;
                if let Some(sent) = &sent {
                    reserve += text_width(ui, sent, egui::TextStyle::Small) + 10.0;
                }
                let name_w = (ui.available_width() - reserve).max(48.0);
                elided(ui, egui::RichText::new(&id).strong(), name_w);

                if let Some(sent) = &sent {
                    ui.label(egui::RichText::new(sent).size(10.5).color(theme::TEXT_DIM));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirming = self.pending_delete.as_deref() == Some(id.as_str());
                    let label = if confirming { "ok?" } else { "x" };
                    if ui.small_button(label).clicked() {
                        if confirming {
                            remove = Some(index);
                            self.pending_delete = None;
                        } else {
                            self.pending_delete = Some(id.clone());
                        }
                    }
                    let width = (ui.available_width() - 2.0).max(0.0);
                    if width >= 36.0 {
                        let response = elided_right(
                            ui,
                            egui::RichText::new(&detail)
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                            width,
                        );
                        // Elided is not lost: the full value is one hover away.
                        if font_width(ui, &detail, egui::FontId::monospace(11.0)) > width {
                            response.on_hover_text(&detail);
                        }
                    }
                });
            });

            if let Some(error) = status.as_ref().and_then(|s| s.last_error.clone()) {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.label(egui::RichText::new(error).size(11.0).color(theme::ERROR));
                });
            }
        }

        if let Some(index) = remove {
            let id = self.config.destinations[index].id().to_string();
            self.config.destinations.remove(index);
            for rule in &mut self.config.rules {
                rule.to.retain(|target| target != &id);
            }
            changed = true;
        }

        ui.add_space(10.0);

        // OSC destination
        add_label(ui, &t(lang, "dest-add-osc"));
        let add = t(lang, "sources-add");
        if add_row(ui, true, &add, |ui, width| {
            let port_w = 88.0;
            ui.add_sized(
                [(width - port_w - 10.0).max(48.0), 20.0],
                egui::TextEdit::singleline(&mut self.new_osc_host),
            );
            ui.add_sized(
                [port_w, 20.0],
                egui::DragValue::new(&mut self.new_osc_dest_port)
                    .range(1..=65535)
                    .speed(1.0),
            );
        }) && !self.new_osc_host.trim().is_empty()
        {
            let id = self.unique_id("osc-out");
            self.config.destinations.push(DestinationConfig::OscUdp {
                id,
                host: self.new_osc_host.trim().to_string(),
                port: self.new_osc_dest_port,
            });
            changed = true;
        }

        // MIDI output
        add_label(ui, &t(lang, "dest-add-midi"));
        let ports = self.output_ports.clone();
        let current = self.new_midi_out.clone();
        let none = t(lang, "common-none");
        let can_add = !self.new_midi_out.is_empty();
        if add_row(ui, can_add, &add, |ui, width| {
            egui::ComboBox::from_id_salt("midi-out-port")
                .selected_text(if current.is_empty() {
                    none.clone()
                } else {
                    current.clone()
                })
                .width(width)
                .show_ui(ui, |ui| {
                    for port in &ports {
                        ui.selectable_value(&mut self.new_midi_out, port.clone(), port);
                    }
                });
        }) {
            let id = self.unique_id("midi-out");
            self.config.destinations.push(DestinationConfig::MidiOut {
                id,
                port: self.new_midi_out.clone(),
            });
            changed = true;
        }

        // Virtual output
        add_label(ui, &t(lang, "dest-add-virtual"));
        let supported = platform::virtual_ports_supported();
        if add_row(ui, supported, &add, |ui, width| {
            ui.add_enabled_ui(supported, |ui| {
                ui.add_sized(
                    [width, 20.0],
                    egui::TextEdit::singleline(&mut self.new_virtual_out),
                );
            });
        }) && !self.new_virtual_out.trim().is_empty()
        {
            let id = self.unique_id("virt-out");
            self.config
                .destinations
                .push(DestinationConfig::MidiVirtualOut {
                    id,
                    name: self.new_virtual_out.trim().to_string(),
                });
            changed = true;
        }

        if changed {
            self.apply();
        }
    }

    fn side_rules(&mut self, ctx: &egui::Context) {
        if !self.config.ui.show_routing {
            return;
        }
        egui::SidePanel::right("routing")
            .resizable(true)
            .default_width(330.0)
            .width_range(250.0..=640.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.rules_ui(ui);
                    });
            });
    }

    fn bridge_editor(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        egui::CollapsingHeader::new(t(lang, "bridge-title"))
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(
                        &mut self.rule_draft.bridge_kind,
                        BridgeDraft::None,
                        t(lang, "bridge-none"),
                    );
                    ui.selectable_value(
                        &mut self.rule_draft.bridge_kind,
                        BridgeDraft::MidiToOsc,
                        t(lang, "bridge-midi-to-osc"),
                    );
                    ui.selectable_value(
                        &mut self.rule_draft.bridge_kind,
                        BridgeDraft::OscToMidi,
                        t(lang, "bridge-osc-to-midi"),
                    );
                });

                match self.rule_draft.bridge_kind {
                    BridgeDraft::None => {
                        ui.label(
                            egui::RichText::new(t(lang, "bridge-none"))
                                .size(10.5)
                                .color(theme::TEXT_DIM),
                        );
                    }
                    BridgeDraft::MidiToOsc => {
                        egui::Grid::new("bridge-m2o")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(t(lang, "bridge-address"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.rule_draft.bridge_address)
                                        .hint_text("/fader/{ch}")
                                        .desired_width(f32::INFINITY),
                                );
                                ui.end_row();

                                ui.label(t(lang, "bridge-args"));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.rule_draft.bridge_args)
                                        .hint_text(t(lang, "bridge-args-hint"))
                                        .desired_width(f32::INFINITY),
                                );
                                ui.end_row();

                                ui.label(t(lang, "bridge-range"));
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut self.rule_draft.bridge_range_on, "");
                                    ui.add_enabled(
                                        self.rule_draft.bridge_range_on,
                                        egui::DragValue::new(&mut self.rule_draft.bridge_range[0])
                                            .speed(0.01),
                                    );
                                    ui.label("-");
                                    ui.add_enabled(
                                        self.rule_draft.bridge_range_on,
                                        egui::DragValue::new(&mut self.rule_draft.bridge_range[1])
                                            .speed(0.01),
                                    );
                                    let hint = if self.rule_draft.bridge_range_on {
                                        "0..1"
                                    } else {
                                        "0..127"
                                    };
                                    ui.label(
                                        egui::RichText::new(hint).size(10.0).color(theme::TEXT_DIM),
                                    );
                                });
                                ui.end_row();
                            });
                    }
                    BridgeDraft::OscToMidi => {
                        egui::Grid::new("bridge-o2m")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(t(lang, "bridge-message"));
                                egui::ComboBox::from_id_salt("bridge-message")
                                    .selected_text(midi_message_label(
                                        self.rule_draft.bridge_message,
                                    ))
                                    .show_ui(ui, |ui| {
                                        for message in [
                                            MidiMessageKind::NoteOn,
                                            MidiMessageKind::NoteOff,
                                            MidiMessageKind::ControlChange,
                                            MidiMessageKind::ProgramChange,
                                            MidiMessageKind::PitchBend,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.rule_draft.bridge_message,
                                                message,
                                                midi_message_label(message),
                                            );
                                        }
                                    });
                                ui.end_row();

                                ui.label(t(lang, "bridge-channel"));
                                ui.add(
                                    egui::DragValue::new(&mut self.rule_draft.bridge_channel)
                                        .range(1..=16),
                                );
                                ui.end_row();

                                match self.rule_draft.bridge_message {
                                    MidiMessageKind::NoteOn | MidiMessageKind::NoteOff => {
                                        ui.label(t(lang, "bridge-note-arg"));
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut self.rule_draft.bridge_note_arg,
                                            )
                                            .range(0..=8),
                                        );
                                        ui.end_row();
                                        ui.label(t(lang, "bridge-velocity-arg"));
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut self.rule_draft.bridge_velocity_arg,
                                            )
                                            .range(0..=8),
                                        );
                                        ui.end_row();
                                    }
                                    MidiMessageKind::ControlChange => {
                                        ui.label(t(lang, "bridge-cc-arg"));
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut self.rule_draft.bridge_cc_arg,
                                            )
                                            .range(0..=8),
                                        );
                                        ui.end_row();
                                        ui.label(t(lang, "bridge-value-arg"));
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut self.rule_draft.bridge_value_arg,
                                            )
                                            .range(0..=8),
                                        );
                                        ui.end_row();
                                    }
                                    _ => {
                                        ui.label(t(lang, "bridge-value-arg"));
                                        ui.add(
                                            egui::DragValue::new(
                                                &mut self.rule_draft.bridge_value_arg,
                                            )
                                            .range(0..=8),
                                        );
                                        ui.end_row();
                                    }
                                }
                            });
                    }
                }
            });
    }

    fn transform_editor(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        egui::CollapsingHeader::new(t(lang, "transform-title"))
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("transform-form")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(t(lang, "transform-address"));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.rule_draft.transform_address)
                                .hint_text("/nuovo/{0}")
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label(t(lang, "transform-scale"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.rule_draft.transform_scale_on, "");
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::DragValue::new(&mut self.rule_draft.transform_scale_from[0])
                                    .speed(0.01),
                            );
                            ui.label("-");
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::DragValue::new(&mut self.rule_draft.transform_scale_from[1])
                                    .speed(0.01),
                            );
                            ui.label("->");
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::DragValue::new(&mut self.rule_draft.transform_scale_to[0])
                                    .speed(0.01),
                            );
                            ui.label("-");
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::DragValue::new(&mut self.rule_draft.transform_scale_to[1])
                                    .speed(0.01),
                            );
                        });
                        ui.end_row();

                        ui.label(t(lang, "transform-arg"));
                        ui.horizontal(|ui| {
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::DragValue::new(&mut self.rule_draft.transform_scale_arg)
                                    .range(-1..=8),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "-1 = {}",
                                    t(lang, "transform-arg-all")
                                ))
                                .size(10.0)
                                .color(theme::TEXT_DIM),
                            );
                            ui.add_enabled(
                                self.rule_draft.transform_scale_on,
                                egui::Checkbox::new(
                                    &mut self.rule_draft.transform_scale_clamp,
                                    t(lang, "transform-clamp"),
                                ),
                            );
                        });
                        ui.end_row();

                        ui.label(t(lang, "transform-throttle"));
                        ui.add(
                            egui::DragValue::new(&mut self.rule_draft.transform_throttle_ms)
                                .range(0..=5_000)
                                .speed(1.0),
                        );
                        ui.end_row();

                        ui.label(t(lang, "transform-drop"));
                        ui.checkbox(&mut self.rule_draft.transform_drop, "");
                        ui.end_row();
                    });
            });
    }

    fn rules_ui(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut changed = false;
        let mut start_edit: Option<RuleConfig> = None;
        theme::section_title(ui, &t(lang, "rules-title"), theme::TEXT);

        if self.config.rules.is_empty() {
            ui.label(
                egui::RichText::new(t(lang, "rules-empty"))
                    .italics()
                    .color(theme::TEXT_DIM),
            );
        }

        let mut remove: Option<usize> = None;
        for index in 0..self.config.rules.len() {
            let rule = self.config.rules[index].clone();
            let status = self
                .snapshot
                .rules
                .iter()
                .find(|r| r.id == rule.id)
                .cloned();
            let is_editing = self
                .editing_rule
                .as_ref()
                .map(|(id, _)| id == &rule.id)
                .unwrap_or(false);

            let mut enabled = rule.enabled;
            ui.horizontal(|ui| {
                if ui.checkbox(&mut enabled, "").changed() {
                    self.config.rules[index].enabled = enabled;
                    changed = true;
                }
                let name = if rule.name.is_empty() {
                    rule.id.clone()
                } else {
                    rule.name.clone()
                };
                // Come per sorgenti e destinazioni: prima si misura quello che
                // serve a destra, poi il nome prende quel che resta e finisce
                // con "…" invece di finire sotto i pulsanti.
                let hits = status
                    .as_ref()
                    .filter(|status| status.hits > 0)
                    .map(|status| format!("{} {}", status.hits, t(lang, "rules-hits")));
                let rate = status
                    .as_ref()
                    .filter(|status| status.rate > 0)
                    .map(|status| format!("{}/s", status.rate));
                let mut reserve = text_width(ui, "x", egui::TextStyle::Small)
                    + text_width(ui, t(lang, "rules-edit").as_str(), egui::TextStyle::Small)
                    + 26.0;
                if let Some(hits) = &hits {
                    reserve += text_width(ui, hits, egui::TextStyle::Small) + 10.0;
                }
                if let Some(rate) = &rate {
                    reserve += text_width(ui, rate, egui::TextStyle::Small) + 10.0;
                }
                let name_w = (ui.available_width() - reserve).max(48.0);
                let title = egui::RichText::new(name).strong();
                elided(
                    ui,
                    if is_editing {
                        title.color(theme::OSC)
                    } else {
                        title
                    },
                    name_w,
                );

                if let Some(hits) = &hits {
                    ui.label(egui::RichText::new(hits).size(10.5).color(theme::TEXT_DIM));
                }
                if let Some(rate) = &rate {
                    ui.label(egui::RichText::new(rate).size(11.0).color(theme::OK));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirming = self.pending_delete.as_deref() == Some(rule.id.as_str());
                    if ui
                        .small_button(if confirming { "ok?" } else { "x" })
                        .clicked()
                    {
                        if confirming {
                            remove = Some(index);
                            self.pending_delete = None;
                        } else {
                            self.pending_delete = Some(rule.id.clone());
                        }
                    }
                    if ui
                        .small_button(t(lang, "rules-edit"))
                        .on_hover_text(t(lang, "rules-edit-hint"))
                        .clicked()
                    {
                        start_edit = Some(rule.clone());
                    }
                });
            });

            ui.horizontal(|ui| {
                ui.add_space(22.0);
                let matcher = status
                    .as_ref()
                    .map(|s| s.matcher.clone())
                    .unwrap_or_default();
                ui.label(
                    egui::RichText::new(matcher)
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_space(22.0);
                for target in &rule.to {
                    ui.label(
                        egui::RichText::new(format!("-> {target}"))
                            .size(10.5)
                            .color(theme::OSC),
                    );
                }
            });
            let badges = rule_badges(&rule);
            if !badges.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(22.0);
                    for badge in badges {
                        ui.label(
                            egui::RichText::new(badge)
                                .size(10.0)
                                .color(theme::MIDI)
                                .monospace(),
                        );
                    }
                });
            }
            ui.add_space(4.0);
        }

        if let Some(index) = remove {
            if let Some((id, _)) = &self.editing_rule
                && self.config.rules.get(index).map(|r| &r.id) == Some(id)
            {
                self.editing_rule = None;
                self.rule_draft.reset();
            }
            self.config.rules.remove(index);
            changed = true;
        }

        if let Some(rule) = start_edit {
            self.rule_draft = RuleDraft::from_rule(&rule);
            self.editing_rule = Some((rule.id.clone(), rule));
        }

        let editing = self.editing_rule.is_some();
        let header = if editing {
            t(lang, "rules-editing")
        } else {
            t(lang, "rules-add")
        };

        ui.add_space(8.0);
        egui::CollapsingHeader::new(header)
            .id_salt("rule-form-header")
            // While editing the form must be visible: `default_open` only
            // applies the first time, and the user may have collapsed it.
            .open(editing.then_some(true))
            .default_open(self.config.rules.is_empty())
            .show(ui, |ui| {
                egui::Grid::new("rule-form")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(t(lang, "rules-name"));
                        ui.text_edit_singleline(&mut self.rule_draft.name);
                        ui.end_row();

                        ui.label(t(lang, "rules-source"));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.rule_draft.source)
                                .hint_text("midi-*")
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label(t(lang, "rules-osc"));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.rule_draft.osc)
                                .hint_text("/mixer/**")
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();

                        ui.label(t(lang, "rules-midi-channel"));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.rule_draft.midi_enabled, "");
                            ui.add_enabled(
                                self.rule_draft.midi_enabled,
                                egui::DragValue::new(&mut self.rule_draft.channel[0]).range(1..=16),
                            );
                            ui.label("-");
                            ui.add_enabled(
                                self.rule_draft.midi_enabled,
                                egui::DragValue::new(&mut self.rule_draft.channel[1]).range(1..=16),
                            );
                        });
                        ui.end_row();

                        ui.label(t(lang, "rules-stop"));
                        ui.checkbox(&mut self.rule_draft.stop, "");
                        ui.end_row();

                        ui.label(t(lang, "rules-to"));
                        ui.vertical(|ui| {
                            let destinations = self.config.destinations.clone();
                            for destination in &destinations {
                                let id = destination.id().to_string();
                                let mut on = self.rule_draft.to.contains(&id);
                                if ui
                                    .checkbox(&mut on, format!("{id}  {}", destination.detail()))
                                    .changed()
                                {
                                    if on {
                                        self.rule_draft.to.push(id);
                                    } else {
                                        self.rule_draft.to.retain(|x| x != &id);
                                    }
                                }
                            }
                            if destinations.is_empty() {
                                ui.label(
                                    egui::RichText::new(t(lang, "msg-need-destination"))
                                        .size(10.5)
                                        .color(theme::WARN),
                                );
                            }
                        });
                        ui.end_row();

                        ui.label("");
                        ui.vertical(|ui| {
                            self.bridge_editor(ui);
                            self.transform_editor(ui);
                        });
                        ui.end_row();
                    });

                ui.add_space(6.0);
                let can_commit = !self.rule_draft.to.is_empty() || self.rule_draft.transform_drop;

                if editing {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(can_commit, egui::Button::new(t(lang, "rules-save")))
                            .clicked()
                            && let Some((id, original)) = self.editing_rule.clone()
                        {
                            let mut rule = original;
                            self.rule_draft.apply_to(&mut rule);
                            rule.id = id.clone();
                            if let Some(slot) = self.config.rules.iter_mut().find(|r| r.id == id) {
                                *slot = rule;
                            }
                            self.editing_rule = None;
                            self.rule_draft.reset();
                            changed = true;
                        }
                        if ui.button(t(lang, "common-cancel")).clicked() {
                            self.editing_rule = None;
                            self.rule_draft.reset();
                        }
                    });
                } else if ui
                    .add_enabled(can_commit, egui::Button::new(t(lang, "rules-add")))
                    .clicked()
                {
                    let id = self.unique_id("rule");
                    let mut rule = RuleConfig {
                        id: id.clone(),
                        name: String::new(),
                        enabled: true,
                        stop: false,
                        when: MatchConfig::default(),
                        to: Vec::new(),
                        bridge: None,
                        then: None,
                    };
                    self.rule_draft.apply_to(&mut rule);
                    if rule.name.trim().is_empty() {
                        rule.name = match &rule.when.source {
                            Some(source) => source.trim_end_matches('*').trim().to_string(),
                            None => t(lang, "rules-all"),
                        };
                    }
                    self.config.rules.push(rule);
                    self.rule_draft.reset();
                    changed = true;
                }
            });

        if changed {
            self.apply();
        }
    }

    fn central(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        egui::CentralPanel::default().show(ctx, |ui| {
            // Wrapped: with long labels the toolbar must reflow instead of
            // pushing the last checkbox out of the panel.
            ui.horizontal_wrapped(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text(t(lang, "log-filter"))
                        .desired_width(150.0),
                );
                if response.changed() {
                    self.rebuild_log();
                }
                if ui
                    .selectable_label(
                        self.paused,
                        t(
                            lang,
                            if self.paused {
                                "log-resume"
                            } else {
                                "log-pause"
                            },
                        ),
                    )
                    .clicked()
                {
                    self.paused = !self.paused;
                }
                if ui.button(t(lang, "log-clear")).clicked() {
                    self.log.clear();
                    self.history.clear();
                    self.log_offset = 0.0;
                    self.log_trimmed = 0;
                    // The waterfall is a view of the same stream: clearing the
                    // log clears it too, so a stuck note can be dismissed.
                    self.notes.reset();
                    self.backend.send(Command::Clear);
                }
                ui.checkbox(&mut self.show_out, t(lang, "log-show-out"));
                ui.checkbox(&mut self.follow, t(lang, "log-follow"));

                let recording = self.snapshot.capture_path.clone();
                let capture_label = if recording.is_some() {
                    t(lang, "capture-stop")
                } else {
                    t(lang, "capture-start")
                };
                let response = ui
                    .selectable_label(recording.is_some(), capture_label)
                    .on_hover_text(t(lang, "capture-hint"));
                if response.clicked() {
                    match &recording {
                        Some(_) => self.backend.send(Command::Capture(None)),
                        None => self.backend.send(Command::StartCapture),
                    }
                }
                if let Some(path) = &recording {
                    ui.label(
                        egui::RichText::new(format!(
                            "REC {} {}",
                            self.snapshot.capture_written,
                            t(lang, "capture-written")
                        ))
                        .size(10.5)
                        .color(theme::ERROR),
                    )
                    .on_hover_text(path);
                }

                // Kept inside the wrapped row: a right-to-left layout would
                // overlap the controls instead of wrapping with them.
                ui.label(
                    egui::RichText::new(format!("{} {}", self.log.len(), t(lang, "common-events")))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
                if self.paused {
                    ui.label(
                        egui::RichText::new(t(lang, "log-paused"))
                            .size(11.0)
                            .color(theme::WARN),
                    );
                } else if self.follow && self.snapshot.rate > LOG_BUSY_RATE {
                    // At this rate the bottom of the log moves faster than a
                    // row can be read: say so instead of letting the user
                    // wonder why the text is a blur.
                    ui.label(
                        egui::RichText::new(t(lang, "log-busy"))
                            .size(11.0)
                            .color(theme::WARN),
                    );
                }
            });

            ui.add_space(4.0);
            self.log_table(ui);
        });
    }

    /// The message list.
    ///
    /// Rows are painted by hand, in a virtualised `show_rows`: the scroll
    /// offset is ours (`stick_to_bottom` only applies the offset *after*
    /// laying out the content, so the list was drawn one frame behind the
    /// data), the stripes are keyed to the event instead of its position, and
    /// the column widths follow the font size. Those three properties are what
    /// keep the log readable while rows pour in.
    fn log_table(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;

        if self.log.is_empty() {
            self.log_trimmed = 0;
            self.log_offset = 0.0;
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.label(
                    egui::RichText::new(tf(lang, "log-empty"))
                        .color(theme::TEXT_DIM)
                        .italics(),
                );
            });
            return;
        }

        let font = self.message_font();
        let row_h = (font * LOG_ROW_FACTOR).round();
        let pitch = row_h + ui.spacing().item_spacing.y;
        let trimmed = self.log_trimmed;
        self.log_trimmed = 0;

        // A wheel turn over the log while following means "let me read": stop
        // following instead of undoing the user's scroll on the next frame.
        let area = ui.available_rect_before_wrap();
        if self.follow
            && ui.rect_contains_pointer(area)
            && ui.input(|i| i.smooth_scroll_delta.y.abs() > 0.5 || i.raw_scroll_delta.y.abs() > 0.5)
        {
            self.follow = false;
        }

        // `show_rows` reserves `rows * pitch - spacing`, and that is what egui
        // compares with the viewport: using `rows * pitch` scrolls six points
        // too far and clips the newest row.
        let spacing = ui.spacing().item_spacing.y;
        let content_height = (self.log.len() as f32 * pitch - spacing).max(0.0);
        let offset = log_scroll_offset(
            self.follow,
            self.log_offset,
            trimmed,
            content_height,
            pitch,
            self.log_viewport_h,
        );

        let width = ui.available_width();
        let cols = LogColumns::new(width, font);

        let (header, _) = ui.allocate_exact_size(
            egui::vec2(width, (font * 0.92).max(12.0) + 6.0),
            egui::Sense::hover(),
        );
        {
            let painter = ui.painter();
            let title_font = egui::FontId::proportional((font * 0.88).clamp(9.0, 16.0));
            let y = header.center().y;
            for (x, key) in [
                (0.0, "log-col-time"),
                (cols.source_x, "log-col-source"),
                (cols.dir_x, "log-col-dir"),
                (cols.proto_x, "log-col-proto"),
                (cols.message_x, "log-col-message"),
            ] {
                painter.text(
                    egui::pos2(header.left() + x, y),
                    egui::Align2::LEFT_CENTER,
                    t(lang, key),
                    title_font.clone(),
                    theme::TEXT_DIM,
                );
            }
        }

        let selected_id = self.selected.as_ref().map(|e| e.id);
        let log = &self.log;
        let mut clicked: Option<Event> = None;

        let output = egui::ScrollArea::vertical()
            .id_salt("log-rows")
            .auto_shrink([false, false])
            .vertical_scroll_offset(offset)
            .show_rows(ui, row_h, log.len(), |ui, range| {
                let top = ui.max_rect().top();
                let left = ui.max_rect().left();
                let painter = ui.painter().clone();
                let mono = egui::FontId::monospace(font);
                let small = egui::FontId::monospace((font * 0.92).max(8.0));

                let first = range.start;
                for index in range {
                    let event = &log[index];
                    let y = top + (index - first) as f32 * pitch;
                    let band =
                        egui::Rect::from_min_size(egui::pos2(left, y), egui::vec2(width, pitch));
                    let response = ui.interact(
                        band,
                        ui.id().with(("log-row", event.id)),
                        egui::Sense::click(),
                    );

                    // The stripe is keyed to the event id, not to the row
                    // position: while the buffer is full and rows keep leaving
                    // the top, a position-keyed stripe inverts every frame and
                    // the whole table appears to blink.
                    let fill = if selected_id == Some(event.id) {
                        ui.visuals().selection.bg_fill
                    } else if response.hovered() {
                        theme::WIDGET_HOVER.gamma_multiply(0.30)
                    } else if event.id.is_multiple_of(2) {
                        theme::BG
                    } else {
                        ui.visuals().faint_bg_color
                    };
                    painter.rect_filled(band, 0.0, fill);

                    let cy = band.center().y;
                    let color = theme::protocol_color(event.payload.protocol());

                    painter.text(
                        egui::pos2(left + cols.time_x, cy),
                        egui::Align2::LEFT_CENTER,
                        event.time_label(),
                        small.clone(),
                        theme::TEXT_DIM,
                    );
                    let mut cut = paint_elided(
                        &painter,
                        left + cols.source_x,
                        cy,
                        &event.source,
                        small.clone(),
                        theme::TEXT_DIM,
                        cols.source_w,
                    );
                    let (label, color_dir) = match event.direction {
                        Direction::In => ("in", theme::TEXT_DIM),
                        Direction::Out => ("out", theme::OK),
                    };
                    painter.text(
                        egui::pos2(left + cols.dir_x, cy),
                        egui::Align2::LEFT_CENTER,
                        label,
                        small.clone(),
                        color_dir,
                    );
                    painter.text(
                        egui::pos2(left + cols.proto_x, cy),
                        egui::Align2::LEFT_CENTER,
                        event.payload.protocol().label(),
                        small.clone(),
                        color,
                    );
                    let summary = event.payload.summary();
                    cut |= paint_elided(
                        &painter,
                        left + cols.message_x,
                        cy,
                        &summary,
                        mono.clone(),
                        color,
                        cols.message_w,
                    );

                    let response = if cut {
                        response.on_hover_text(egui::RichText::new(&summary).monospace())
                    } else {
                        response
                    };
                    if response.clicked() {
                        clicked = Some(event.clone());
                    }
                }
            });

        self.log_viewport_h = output.inner_rect.height();
        // Following: remember the bottom so that turning `Segui` off leaves the
        // view where the user is looking, not at the top of the buffer.
        self.log_offset = if self.follow {
            offset
        } else {
            output.state.offset.y
        };

        if let Some(event) = clicked {
            self.selected = Some(event);
        }
    }

    /// Show the detail of the selected event, if any.
    fn detail_panel(&mut self, ctx: &egui::Context) {
        let Some(event) = self.selected.clone() else {
            return;
        };
        let lang = self.lang;

        egui::TopBottomPanel::bottom("detail")
            .resizable(true)
            .default_height(150.0)
            .height_range(90.0..=420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t(lang, "detail-title"))
                            .strong()
                            .size(12.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(t(lang, "detail-close")).clicked() {
                            self.selected = None;
                        }
                    });
                });
                ui.separator();

                let protocol = event.payload.protocol();
                // A long OSC argument list must not push the last rows out of
                // the window: the pane scrolls instead.
                egui::ScrollArea::vertical()
                    .id_salt("detail-scroll")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("detail-grid")
                            .num_columns(2)
                            .spacing([12.0, 3.0])
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(t(lang, "detail-time"))
                                        .color(theme::TEXT_DIM),
                                );
                                ui.label(egui::RichText::new(event.time_label()).monospace());
                                ui.end_row();

                                ui.label(
                                    egui::RichText::new(t(lang, "detail-source"))
                                        .color(theme::TEXT_DIM),
                                );
                                ui.label(egui::RichText::new(&event.source).monospace());
                                ui.end_row();

                                ui.label(
                                    egui::RichText::new(t(lang, "detail-protocol"))
                                        .color(theme::TEXT_DIM),
                                );
                                ui.label(
                                    egui::RichText::new(protocol.label())
                                        .monospace()
                                        .color(theme::protocol_color(protocol)),
                                );
                                ui.end_row();

                                ui.label(
                                    egui::RichText::new(t(lang, "detail-message"))
                                        .color(theme::TEXT_DIM),
                                );
                                ui.label(
                                    egui::RichText::new(event.payload.summary())
                                        .monospace()
                                        .color(theme::protocol_color(protocol)),
                                );
                                ui.end_row();

                                if protocol == Protocol::Osc {
                                    ui.label(
                                        egui::RichText::new(t(lang, "detail-types"))
                                            .color(theme::TEXT_DIM),
                                    );
                                    ui.label(
                                        egui::RichText::new(event.payload.type_tags()).monospace(),
                                    );
                                    ui.end_row();

                                    ui.label(
                                        egui::RichText::new(t(lang, "detail-args"))
                                            .color(theme::TEXT_DIM),
                                    );
                                    ui.label(
                                        egui::RichText::new(osc_args(&event.payload)).monospace(),
                                    );
                                    ui.end_row();
                                } else {
                                    ui.label(
                                        egui::RichText::new(t(lang, "detail-raw"))
                                            .color(theme::TEXT_DIM),
                                    );
                                    ui.label(egui::RichText::new(event.payload.raw()).monospace());
                                    ui.end_row();
                                }

                                ui.label(
                                    egui::RichText::new(t(lang, "detail-hop"))
                                        .color(theme::TEXT_DIM),
                                );
                                ui.label(
                                    egui::RichText::new(event.hop_count.to_string()).monospace(),
                                );
                                ui.end_row();
                            });
                    });
            });
    }

    // ---- MIDI note waterfall -----------------------------------------------

    /// Live view of the notes carried by the MIDI messages, incoming and
    /// outgoing (bridges included): a keyboard that lights up, and a piano roll
    /// of the last [`WINDOW_S`] seconds.
    fn notes_panel(&mut self, ctx: &egui::Context) {
        if !self.note_view() {
            return;
        }
        let lang = self.lang;
        let now = signalcue_core::message::now_mono_ns() as f64 / 1e9;
        self.notes.prune(now);
        let mut close = false;

        egui::TopBottomPanel::bottom("notes")
            .resizable(true)
            .default_height(190.0)
            .height_range(130.0..=560.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t(lang, "notes-title"))
                            .strong()
                            .size(12.0),
                    );
                    theme::dot(ui, theme::MIDI);
                    ui.label(
                        egui::RichText::new(t(lang, "notes-in"))
                            .size(10.5)
                            .color(theme::TEXT_DIM),
                    );
                    theme::dot(ui, theme::OK);
                    ui.label(
                        egui::RichText::new(t(lang, "notes-out"))
                            .size(10.5)
                            .color(theme::TEXT_DIM),
                    );
                    ui.separator();
                    let held = self.held_summary(now);
                    if held.is_empty() {
                        ui.label(
                            egui::RichText::new(t(lang, "notes-idle"))
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new(held)
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(t(lang, "detail-close")).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(2.0);
                self.paint_notes(ui, now);
            });

        if close {
            self.config.ui.show_notes = false;
            self.apply();
        }
    }

    /// `ch1 C4 E4 G4   ch2 D3`, empty when nothing is sounding.
    fn held_summary(&self, now: f64) -> String {
        let mut by_channel: std::collections::BTreeMap<u8, Vec<&NoteBar>> =
            std::collections::BTreeMap::new();
        for bar in self.notes.held(now) {
            by_channel.entry(bar.channel).or_default().push(bar);
        }
        by_channel
            .iter()
            .map(|(channel, bars)| {
                let mut bars = bars.clone();
                bars.sort_by_key(|bar| bar.note);
                let names: Vec<String> = bars
                    .iter()
                    .take(12)
                    .map(|bar| note_name(bar.note))
                    .collect();
                let ellipsis = if bars.len() > names.len() { " ..." } else { "" };
                format!("ch{channel} {}{ellipsis}", names.join(" "))
            })
            .collect::<Vec<_>>()
            .join("   ")
    }

    fn paint_notes(&self, ui: &mut egui::Ui, now: f64) {
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        if rect.width() < 80.0 || rect.height() < 56.0 {
            return;
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, theme::BG);

        let keys_h = (rect.height() * 0.24).clamp(18.0, 44.0);
        let keys = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 2.0, rect.top() + 2.0),
            egui::vec2(rect.width() - 4.0, keys_h),
        );
        let labels = egui::Rect::from_min_max(
            egui::pos2(keys.left(), keys.bottom() + 1.0),
            egui::pos2(keys.right(), keys.bottom() + 12.0),
        );
        let roll = egui::Rect::from_min_max(
            egui::pos2(keys.left(), labels.bottom() + 2.0),
            egui::pos2(keys.right(), rect.bottom() - 2.0),
        );
        if roll.height() < 20.0 {
            return;
        }

        let col = roll.width() / 128.0;
        let left_of = |note: u16| roll.left() + note as f32 * col;
        // Newest at the bottom: the roll scrolls downwards, like a tape.
        let y_of =
            |t: f64| roll.bottom() - ((now - t) / WINDOW_S).clamp(0.0, 1.0) as f32 * roll.height();

        let mut held_in = [false; 128];
        let mut held_out = [false; 128];
        for bar in self.notes.held(now) {
            if bar.outbound {
                held_out[bar.note as usize] = true;
            } else {
                held_in[bar.note as usize] = true;
            }
        }

        // Keyboard: white keys first, adjacent columns with no gap, then the
        // black keys on top, a little wider so they read as sitting between
        // their neighbours.
        let white = egui::Color32::from_rgb(0x3a, 0x41, 0x4d);
        let black = egui::Color32::from_rgb(0x18, 0x1b, 0x21);
        for note in 0..128u16 {
            if is_black_note(note as u8) {
                continue;
            }
            let key = egui::Rect::from_min_size(
                egui::pos2(left_of(note), keys.top()),
                egui::vec2(col.max(1.0), keys.height()),
            );
            painter.rect_filled(key, 0.0, white);
            if held_out[note as usize] {
                painter.rect_filled(key, 0.0, theme::OK);
            } else if held_in[note as usize] {
                painter.rect_filled(key, 0.0, theme::MIDI);
            }
        }
        for note in 0..128u16 {
            if !is_black_note(note as u8) {
                continue;
            }
            let width = (col * 1.3).max(1.0);
            let key = egui::Rect::from_min_size(
                egui::pos2(left_of(note) + col * 0.5 - width * 0.5, keys.top()),
                egui::vec2(width, keys.height() * 0.62),
            );
            painter.rect_filled(key, 1.0, black);
            if held_out[note as usize] {
                painter.rect_filled(key, 1.0, theme::OK.gamma_multiply(0.85));
            } else if held_in[note as usize] {
                painter.rect_filled(key, 1.0, theme::MIDI.gamma_multiply(0.85));
            }
        }

        let label_font = egui::FontId::monospace((col * 1.5).clamp(7.0, 10.0));
        for octave in 0..=10u16 {
            let note = octave * 12;
            if note > 127 {
                break;
            }
            // The first label would otherwise be clipped by the left edge.
            let (x, anchor) = if note == 0 {
                (left_of(0), egui::Align2::LEFT_TOP)
            } else {
                (left_of(note) + col * 0.5, egui::Align2::CENTER_TOP)
            };
            painter.text(
                egui::pos2(x, labels.top()),
                anchor,
                note_name(note as u8),
                label_font.clone(),
                theme::TEXT_DIM,
            );
        }

        // Octave grid: the same lines as the key marks, so a bar is immediately
        // readable against the keyboard above it.
        for octave in 0..=10u16 {
            let note = octave * 12;
            if note > 128 {
                break;
            }
            let x = left_of(note);
            painter.line_segment(
                [egui::pos2(x, roll.top()), egui::pos2(x, roll.bottom())],
                egui::Stroke::new(1.0_f32, theme::BORDER),
            );
        }

        for second in 1..=(WINDOW_S as i32) {
            let y = y_of(now - second as f64);
            painter.line_segment(
                [egui::pos2(roll.left(), y), egui::pos2(roll.right(), y)],
                egui::Stroke::new(1.0_f32, theme::BORDER),
            );
            painter.text(
                egui::pos2(roll.right() - 3.0, y - 1.0),
                egui::Align2::RIGHT_BOTTOM,
                format!("-{second}s"),
                egui::FontId::proportional(9.0),
                theme::TEXT_DIM,
            );
        }

        // Bars: from note-on (top, older) down to note-off or to the bottom
        // edge while the note is still held.
        for bar in self.notes.bars() {
            if now - bar.start > WINDOW_S {
                continue;
            }
            let x0 = left_of(bar.note as u16);
            let x1 = (x0 + col).min(roll.right());
            let top = y_of(bar.start).max(roll.top());
            let bottom = y_of(bar.end_at(now)).min(roll.bottom());
            let bottom = bottom.max(top + 1.5).min(roll.bottom());
            if bottom <= top {
                continue;
            }
            let base = if bar.outbound { theme::OK } else { theme::MIDI };
            let intensity = 0.35 + 0.65 * (bar.velocity as f32 / 127.0);
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(x0, top), egui::pos2(x1, bottom)),
                0.5,
                base.gamma_multiply(intensity),
            );
        }
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}/{}",
                        t(lang, "status-ring"),
                        self.snapshot.ring_len,
                        self.snapshot.ring_capacity
                    ))
                    .size(10.5)
                    .color(theme::TEXT_DIM),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "{} {}",
                        t(lang, "status-backend"),
                        platform::midi_backend_name()
                    ))
                    .size(10.5)
                    .color(theme::TEXT_DIM),
                );
                ui.separator();
                let (mode, colour) = match &self.backend {
                    Backend::Local(_) => ("locale".to_string(), theme::TEXT_DIM),
                    Backend::Remote(remote) => {
                        (format!("daemon {}", remote.path().display()), theme::OK)
                    }
                };
                ui.label(egui::RichText::new(mode).size(10.5).color(colour));
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("{:.0} fps", self.fps))
                        .size(10.5)
                        .color(theme::TEXT_DIM),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // L'angolo in basso a destra è il posto in cui si cerca
                    // "informazioni": versione, repository, donazioni.
                    if ui
                        .small_button(t(lang, "info-button"))
                        .on_hover_text(t(lang, "info-hint"))
                        .clicked()
                    {
                        self.about_open = true;
                    }
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            t(lang, "status-config"),
                            self.config_path.display()
                        ))
                        .size(10.0)
                        .color(theme::TEXT_DIM),
                    );
                });
            });
        });
    }

    fn preset_dialog(&mut self, ctx: &egui::Context) {
        let Some(choice) = self.preset_pending.clone() else {
            return;
        };
        let lang = self.lang;
        let mut close = false;
        let mut apply = false;

        egui::Window::new(t(lang, "preset-confirm-title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(t(lang, "preset-confirm-body"));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(t(lang, "common-cancel")).clicked() {
                        close = true;
                    }
                    if ui.button(t(lang, "preset-apply")).clicked() {
                        apply = true;
                    }
                });
            });

        if apply {
            // A user preset is a file: it can be missing or edited by hand, so
            // the error is reported instead of being silently ignored.
            let loaded: Result<Config, String> = match &choice {
                PresetChoice::Builtin(id) => presets::PRESETS
                    .iter()
                    .find(|preset| preset.id == *id)
                    .ok_or_else(|| format!("preset '{id}' non trovato"))
                    .and_then(|preset| presets::parse(preset).map_err(|err| err.to_string())),
                PresetChoice::User(preset) => {
                    presets::load_user(preset).map_err(|err| err.to_string())
                }
            };

            match loaded {
                Ok(mut config) => {
                    config.ui.language = self.lang.code().to_string();
                    self.config = config;
                    self.log.clear();
                    self.history.clear();
                    self.selected = None;
                    self.apply();
                }
                Err(err) => self.warn(err),
            }
            close = true;
        }
        if close {
            self.preset_pending = None;
        }
    }

    /// Save the current configuration as a preset, and delete the ones that are
    /// no longer wanted. One window for both: saving and tidying up are the same
    /// housekeeping task, and two menus for it would be two places to look.
    fn presets_dialog(&mut self, ctx: &egui::Context) {
        if !self.presets_open {
            return;
        }
        let lang = self.lang;
        let mut open = true;
        let mut save = false;
        let mut delete: Option<UserPreset> = None;

        egui::Window::new(t(lang, "preset-save-title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(320.0);
                ui.label(
                    egui::RichText::new(t(lang, "preset-save-body"))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
                ui.add_space(4.0);
                let can_save = !self.preset_name.trim().is_empty();
                if add_row(ui, can_save, &t(lang, "preset-save"), |ui, width| {
                    ui.add_sized(
                        [width, 20.0],
                        egui::TextEdit::singleline(&mut self.preset_name).hint_text("studio-mixer"),
                    );
                }) {
                    save = true;
                }

                ui.add_space(10.0);
                ui.label(egui::RichText::new(t(lang, "preset-mine")).strong());
                if self.user_presets.is_empty() {
                    ui.label(
                        egui::RichText::new(t(lang, "preset-none"))
                            .italics()
                            .color(theme::TEXT_DIM),
                    );
                }
                for preset in &self.user_presets {
                    ui.horizontal(|ui| {
                        ui.label(&preset.id);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let confirming =
                                self.preset_delete_pending.as_deref() == Some(&preset.id);
                            let label = if confirming {
                                t(lang, "preset-delete-confirm")
                            } else {
                                t(lang, "preset-delete")
                            };
                            if ui.small_button(label).clicked() {
                                if confirming {
                                    delete = Some(preset.clone());
                                    self.preset_delete_pending = None;
                                } else {
                                    self.preset_delete_pending = Some(preset.id.clone());
                                }
                            }
                        });
                    });
                }
            });

        if save {
            let name = self.preset_name.trim().to_string();
            match presets::save_user(&name, &self.config) {
                Ok(preset) => {
                    self.user_presets = presets::list_user();
                    self.preset_name.clear();
                    let message = tf(lang, "preset-saved");
                    self.warn(format!("{message}: {}", preset.id));
                }
                Err(err) => self.warn(err.to_string()),
            }
        }

        if let Some(preset) = delete {
            match presets::delete_user(&preset) {
                Ok(()) => {
                    self.user_presets = presets::list_user();
                    let message = tf(lang, "preset-deleted");
                    self.warn(format!("{message}: {}", preset.id));
                }
                Err(err) => self.warn(err.to_string()),
            }
        }

        if !open {
            self.presets_open = false;
        }
    }

    /// Informazioni sul programma: versione, dove vive, come offrire un caffè.
    ///
    /// Gli stessi contenuti del pannello Info di VJmix, così i due programmi si
    /// comportano allo stesso modo.
    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let lang = self.lang;
        let mut open = true;
        let mut close = false;

        egui::Window::new(t(lang, "info-title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                brand::wordmark(ui, &t(lang, "app-name"), &t(lang, "app-tagline"));
                ui.add_space(10.0);

                let row = |ui: &mut egui::Ui, label: String, value: String| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(label).size(11.0).color(theme::TEXT_DIM));
                        ui.label(egui::RichText::new(value).size(12.0));
                    });
                };
                row(
                    ui,
                    t(lang, "info-version"),
                    env!("CARGO_PKG_VERSION").to_string(),
                );
                row(ui, t(lang, "info-license"), "GPL-3.0-or-later".to_string());
                row(
                    ui,
                    t(lang, "info-author"),
                    "Luca Franceschini (Lupin3rd)".to_string(),
                );

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(t(lang, "info-repo"))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
                ui.hyperlink_to(egui::RichText::new(GITHUB_URL).size(12.0), GITHUB_URL);

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(t(lang, "info-support"))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                );
                ui.hyperlink_to(
                    egui::RichText::new(t(lang, "info-donate"))
                        .size(12.5)
                        .color(theme::MIDI),
                    DONATE_URL,
                );

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button(t(lang, "info-close")).clicked() {
                        close = true;
                    }
                });
            });

        if close || !open {
            self.about_open = false;
        }
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let Some((message, at)) = self.toast.clone() else {
            return;
        };
        if at.elapsed() > Duration::from_secs(4) {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::new("toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -48.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(egui::RichText::new(message).color(theme::WARN));
                });
            });
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

impl eframe::App for SignalCueApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let delta = now.duration_since(self.frame_time).as_secs_f32();
        self.frame_time = now;
        if delta > 0.0 {
            self.fps = self.fps * 0.9 + (1.0 / delta) * 0.1;
        }

        // Lo zoom può cambiarlo anche egui (Ctrl +, Ctrl -, Ctrl 0): la
        // configurazione lo segue e riporta il valore nei limiti che
        // l'interfaccia regge. `zoom_requested` evita di leggere il valore
        // vecchio nel passaggio in cui abbiamo appena chiesto il nuovo.
        if self.zoom_requested.take().is_none() {
            let active = ctx.zoom_factor();
            if (active - self.config.ui.zoom()).abs() > 0.001 {
                let clamped = active.clamp(
                    *signalcue_core::config::ZOOM_RANGE.start(),
                    *signalcue_core::config::ZOOM_RANGE.end(),
                );
                if (clamped - active).abs() > 0.001 {
                    ctx.set_zoom_factor(clamped);
                    self.zoom_requested = Some(clamped);
                }
                self.config.ui.zoom = (clamped * 100.0).round() / 100.0;
                self.apply();
            }
        }

        self.pump();
        if self.ports_age.elapsed() >= PORTS_REFRESH {
            self.refresh_ports();
        }

        self.top_bar(ctx);
        self.status_bar(ctx);
        // Bottom panels are laid out in declaration order, from the bottom of
        // the window upwards: the detail sits right under the log it describes,
        // the note waterfall above it.
        self.notes_panel(ctx);
        self.detail_panel(ctx);
        self.side_sources(ctx);
        self.side_rules(ctx);
        self.central(ctx);
        self.preset_dialog(ctx);
        self.presets_dialog(ctx);
        self.about_window(ctx);
        self.toast(ctx);

        let animating_notes = self.note_view() && !self.notes.is_empty();
        let interval = if self.paused || self.log.is_empty() {
            if animating_notes {
                Duration::from_millis(33)
            } else {
                Duration::from_millis(120)
            }
        } else {
            Duration::from_millis(16)
        };
        ctx.request_repaint_after(interval);
    }
}

/// Every OSC argument with its type tag, untruncated: the log row has room for
/// four arguments, the detail pane shows them all.
fn osc_args(payload: &Payload) -> String {
    match payload {
        Payload::Osc { args, .. } if !args.is_empty() => args
            .iter()
            .map(|arg| format!("{}:{}", arg.type_tag(), arg.display()))
            .collect::<Vec<_>>()
            .join("  "),
        _ => String::from("—"),
    }
}

/// Black keys of the chromatic scale.
fn is_black_note(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// Horizontal layout of the log, in points from the left edge of the panel.
///
/// The columns are proportional to the available width: with fixed widths the
/// message column ended up fifteen characters wide, which is not a monitor.
struct LogColumns {
    time_x: f32,
    source_x: f32,
    source_w: f32,
    dir_x: f32,
    proto_x: f32,
    message_x: f32,
    message_w: f32,
}

impl LogColumns {
    /// `font` is the message font size in points: wider text needs wider
    /// columns, otherwise the time overlaps the source (`23:11:56.400i-keys`).
    fn new(width: f32, font: f32) -> Self {
        let char_w = font * 0.60;
        let time_x = 0.0;
        let time_w = (char_w * 12.0 + 8.0).clamp(64.0, 260.0);
        let source_x = time_x + time_w;
        let source_w = (char_w * 10.0).clamp(52.0, (width * 0.22).max(52.0));
        let dir_x = source_x + source_w;
        let dir_w = (char_w * 3.0).max(22.0);
        let proto_x = dir_x + dir_w;
        let proto_w = (char_w * 4.6).max(36.0);
        let message_x = proto_x + proto_w;
        // Trailing room for the floating scroll bar, which draws over the text.
        let message_w = (width - message_x - 12.0).max(24.0);
        Self {
            time_x,
            source_x,
            source_w,
            dir_x,
            proto_x,
            message_x,
            message_w,
        }
    }
}

/// Draw single-line text that ends with an ellipsis when it does not fit.
///
/// Returns `true` when something was cut, so the caller can offer the full text
/// in a tooltip: a message log you cannot read is a message log you do not have.
fn paint_elided(
    painter: &egui::Painter,
    left: f32,
    center_y: f32,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> bool {
    if max_width < 8.0 || text.is_empty() {
        return false;
    }
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let elided = galley.elided;
    let pos = egui::pos2(left, center_y - galley.size().y * 0.5);
    painter.galley(pos, galley, color);
    elided
}

/// Scroll position of a row list, in content points.
///
/// * following: the bottom of the content, so the newest row is the last one
///   fully visible. The old code let egui compute this *after* laying out the
///   rows (`stick_to_bottom`), which drew the list one frame behind the data;
/// * not following: the current position, moved by the rows that were dropped
///   from the top, so the text under the pointer does not crawl.
fn log_scroll_offset(
    follow: bool,
    current: f32,
    trimmed_rows: usize,
    content_height: f32,
    pitch: f32,
    viewport: f32,
) -> f32 {
    let max_offset = (content_height - viewport.max(pitch)).max(0.0);
    if follow {
        max_offset
    } else {
        (current - trimmed_rows as f32 * pitch).clamp(0.0, max_offset)
    }
}

#[cfg(test)]
mod log_scroll_tests {
    use super::*;

    const PITCH: f32 = 25.0;
    const VIEWPORT: f32 = 183.0;

    #[test]
    fn following_puts_the_newest_row_flush_with_the_bottom() {
        // 100 rows: the last one must be entirely visible and nothing after it.
        let content = 100.0 * PITCH - 6.0;
        let offset = log_scroll_offset(true, 0.0, 0, content, PITCH, VIEWPORT);
        assert_eq!(offset, content - VIEWPORT);
        assert!((offset + VIEWPORT - content).abs() < 0.001);
    }

    #[test]
    fn following_a_short_list_does_not_scroll() {
        assert_eq!(
            log_scroll_offset(true, 0.0, 0, 3.0 * PITCH - 6.0, PITCH, 500.0),
            0.0
        );
    }

    #[test]
    fn dropping_rows_keeps_the_view_anchored() {
        // Reading at row 500; 10 rows leave the top: the same events must stay
        // under the pointer.
        let before = 500.0 * PITCH;
        let content = 1000.0 * PITCH - 6.0;
        let after = log_scroll_offset(false, before, 10, content, PITCH, 200.0);
        assert_eq!(after, before - 10.0 * PITCH);
    }

    #[test]
    fn anchoring_never_goes_negative_or_past_the_end() {
        let content = 100.0 * PITCH - 6.0;
        assert_eq!(
            log_scroll_offset(false, 10.0, 5, content, PITCH, 200.0),
            0.0
        );
        let max = content - 200.0;
        assert_eq!(log_scroll_offset(false, 1e9, 0, content, PITCH, 200.0), max);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeDraft {
    None,
    MidiToOsc,
    OscToMidi,
}

fn parse_bridge_args(text: &str) -> Vec<BridgeField> {
    let mut out = Vec::new();
    for token in text.split(',') {
        let field = match token.trim().to_ascii_lowercase().as_str() {
            "value" | "val" => BridgeField::Value,
            "note" => BridgeField::Note,
            "velocity" | "vel" => BridgeField::Velocity,
            "cc" => BridgeField::Cc,
            "channel" | "ch" => BridgeField::Channel,
            "kind" => BridgeField::Kind,
            _ => continue,
        };
        if !out.contains(&field) {
            out.push(field);
        }
    }
    if out.is_empty() {
        out.push(BridgeField::Value);
    }
    out
}

fn midi_message_label(message: MidiMessageKind) -> &'static str {
    match message {
        MidiMessageKind::NoteOn => "note-on",
        MidiMessageKind::NoteOff => "note-off",
        MidiMessageKind::ControlChange => "cc",
        MidiMessageKind::ProgramChange => "program-change",
        MidiMessageKind::PitchBend => "pitch-bend",
    }
}

/// Short badges describing what a rule does beyond matching and forwarding.
fn rule_badges(rule: &RuleConfig) -> Vec<String> {
    let mut badges = Vec::new();
    match &rule.bridge {
        Some(BridgeConfig::MidiToOsc { address, range, .. }) => {
            let mut text = format!("MIDI->OSC {address}");
            if let Some([lo, hi]) = range {
                text.push_str(&format!(" [{lo}..{hi}]"));
            }
            badges.push(text);
        }
        Some(BridgeConfig::OscToMidi {
            channel, message, ..
        }) => {
            badges.push(format!(
                "OSC->MIDI {} ch{channel}",
                midi_message_label(*message)
            ));
        }
        None => {}
    }
    if let Some(transform) = &rule.then {
        if transform.drop {
            badges.push("drop".to_string());
        }
        if let Some(address) = &transform.address {
            badges.push(format!("addr {address}"));
        }
        if let Some(scale) = &transform.scale {
            badges.push(format!(
                "scale {}..{} -> {}..{}",
                scale.from[0], scale.from[1], scale.to[0], scale.to[1]
            ));
        }
        if let Some(ms) = transform.throttle_ms {
            badges.push(format!("throttle {ms}ms"));
        }
    }
    badges
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Caption above an "add" row in the side panels.
///
/// The rows used to be a single line: a long label followed by two or three
/// widgets. In a narrow panel the label pushed the button out of the panel, and
/// in a wide one the widgets kept their hardcoded size, so dragging the splitter
/// changed nothing the eye could see.
/// Width of a text in the given font, used to reserve room before laying out
/// the part that can shrink.
fn font_width(ui: &egui::Ui, text: &str, font: egui::FontId) -> f32 {
    ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

fn text_width(ui: &egui::Ui, text: &str, style: egui::TextStyle) -> f32 {
    font_width(ui, text, style.resolve(ui.style()))
}

/// A label that occupies exactly `width` and ends with "…" when the text does
/// not fit, instead of running under the controls to its right.
///
/// `add_sized` centres its content, which is wrong here: these are columns of a
/// row, so the alignment is part of the meaning.
fn elided(ui: &mut egui::Ui, text: egui::RichText, width: f32) -> egui::Response {
    elided_aligned(ui, text, width, egui::Align::Min)
}

/// Same, but flush with the right edge: the detail column of a row.
fn elided_right(ui: &mut egui::Ui, text: egui::RichText, width: f32) -> egui::Response {
    elided_aligned(ui, text, width, egui::Align::Max)
}

fn elided_aligned(
    ui: &mut egui::Ui,
    text: egui::RichText,
    width: f32,
    align: egui::Align,
) -> egui::Response {
    let size = egui::vec2(width.max(16.0), 18.0);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_max_width(size.x);
            ui.with_layout(
                egui::Layout::left_to_right(egui::Align::Center).with_main_align(align),
                |ui| {
                    ui.add(egui::Label::new(text).truncate());
                },
            );
        },
    )
    .response
}

fn add_label(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(11.5).color(theme::TEXT_DIM));
}

/// One "add" row: the fields on the left, the button pinned to the right edge.
///
/// `fields` receives the width that is left once the button has been measured,
/// so every input inside the side panels follows the splitter instead of keeping
/// a fixed pixel width.
fn add_row(
    ui: &mut egui::Ui,
    enabled: bool,
    button: &str,
    fields: impl FnOnce(&mut egui::Ui, f32),
) -> bool {
    // Measuring the label beats guessing a reserve: the same row is "Aggiungi"
    // in Italian and "Add" in English.
    let galley = ui.painter().layout_no_wrap(
        button.to_string(),
        egui::TextStyle::Button.resolve(ui.style()),
        egui::Color32::PLACEHOLDER,
    );
    let reserved =
        galley.size().x + ui.spacing().button_padding.x * 2.0 + ui.spacing().item_spacing.x;

    let mut clicked = false;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - reserved).max(56.0);
        fields(ui, width);
        clicked = ui.add_enabled(enabled, egui::Button::new(button)).clicked();
    });
    ui.add_space(2.0);
    clicked
}

/// Where the engine lives: in this process, or behind a control socket.
enum Backend {
    Local(EngineHandle),
    Remote(RemoteBackend),
}

impl Backend {
    fn snapshot(&self) -> Arc<Snapshot> {
        match self {
            Backend::Local(engine) => engine.snapshot(),
            Backend::Remote(remote) => remote.snapshot(),
        }
    }

    fn drain(&self) -> Vec<Event> {
        match self {
            Backend::Local(engine) => engine.drain(),
            Backend::Remote(remote) => remote.drain(),
        }
    }

    fn send(&self, command: Command) {
        match self {
            Backend::Local(engine) => engine.send(command),
            Backend::Remote(remote) => remote.send(command),
        }
    }
}

/// Polls a daemon over the control socket and caches what it receives.
///
/// The GUI keeps its frame loop non-blocking: the socket lives on its own
/// thread, so a slow or dying daemon can never freeze the interface.
struct RemoteBackend {
    client: Arc<ipc::Client>,
    config: Config,
    config_path: Option<String>,
    snapshot: Arc<arc_swap::ArcSwap<Snapshot>>,
    events: Arc<Mutex<VecDeque<Event>>>,
    last_error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RemoteBackend {
    fn start(path: &Path) -> anyhow::Result<Self> {
        let (client, handshake) = ipc::Client::connect(path)?;
        let client = Arc::new(client);
        let snapshot = Arc::new(arc_swap::ArcSwap::from_pointee(Snapshot::default()));
        let events: Arc<Mutex<VecDeque<Event>>> = Arc::new(Mutex::new(VecDeque::new()));
        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let join = {
            let client = Arc::clone(&client);
            let snapshot = Arc::clone(&snapshot);
            let events = Arc::clone(&events);
            let last_error = Arc::clone(&last_error);
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("signalcue-ipc-poll".to_string())
                .spawn(move || {
                    let mut tick: u64 = 0;
                    let mut failing = false;
                    while !stop.load(Ordering::Relaxed) {
                        match client.poll(tick.is_multiple_of(3)) {
                            Ok((state, batch)) => {
                                if failing {
                                    tracing::info!(target: "signalcue::ipc", "daemon riconnesso");
                                    failing = false;
                                    *last_error.lock().unwrap() = None;
                                }
                                if let Some(state) = state {
                                    snapshot.store(Arc::new(state));
                                }
                                if !batch.is_empty() {
                                    let mut queue = events.lock().unwrap();
                                    queue.extend(batch);
                                    // Bound the queue: if the GUI cannot keep up,
                                    // the oldest events are the ones to lose.
                                    while queue.len() > 50_000 {
                                        queue.pop_front();
                                    }
                                }
                            }
                            Err(err) => {
                                if !failing {
                                    tracing::warn!(target: "signalcue::ipc", %err, "daemon non raggiungibile");
                                    failing = true;
                                    *last_error.lock().unwrap() = Some(err.to_string());
                                }
                                std::thread::sleep(Duration::from_millis(400));
                            }
                        }
                        tick = tick.wrapping_add(1);
                        std::thread::sleep(Duration::from_millis(16));
                    }
                })?
        };

        Ok(Self {
            client,
            config: handshake.config,
            config_path: handshake.config_path,
            snapshot,
            events,
            last_error,
            stop,
            join: Some(join),
        })
    }

    fn config(&self) -> &Config {
        &self.config
    }

    fn config_path(&self) -> Option<&str> {
        self.config_path.as_deref()
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        let mut state = (*self.snapshot.load_full()).clone();
        if let Some(error) = self.last_error.lock().ok().and_then(|e| e.clone()) {
            state.issues.push(format!("daemon: {error}"));
        }
        Arc::new(state)
    }

    fn drain(&self) -> Vec<Event> {
        let mut queue = self.events.lock().unwrap_or_else(|p| p.into_inner());
        queue.drain(..).collect()
    }

    fn send(&self, command: Command) {
        if let Err(err) = self.client.command(command) {
            tracing::warn!(target: "signalcue::ipc", %err, "comando non inviato");
        }
    }

    fn path(&self) -> &Path {
        self.client.path()
    }
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn bridge_field_slug(field: BridgeField) -> &'static str {
    match field {
        BridgeField::Value => "value",
        BridgeField::Note => "note",
        BridgeField::Velocity => "velocity",
        BridgeField::Cc => "cc",
        BridgeField::Channel => "channel",
        BridgeField::Kind => "kind",
    }
}

/// Everything the rule form edits, detached from the configuration.
///
/// What the confirmation dialog is about to load.
///
/// A preset can come from the binary (compiled in, shipped with the app) or from
/// the user's own folder. The two are loaded differently but the confirmation is
/// the same, so the dialog needs to know which one it is holding.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PresetChoice {
    Builtin(&'static str),
    User(UserPreset),
}

/// Having a struct instead of a dozen fields on the app makes the round trip
/// testable, which matters: a rule that comes back from the editor subtly
/// different is the kind of bug nobody notices until a show.
#[derive(Debug, Clone, PartialEq)]
struct RuleDraft {
    name: String,
    source: String,
    osc: String,
    midi_enabled: bool,
    channel: [u8; 2],
    stop: bool,
    to: Vec<String>,

    bridge_kind: BridgeDraft,
    bridge_address: String,
    bridge_args: String,
    bridge_range_on: bool,
    bridge_range: [f32; 2],
    bridge_channel: u8,
    bridge_message: MidiMessageKind,
    bridge_note_arg: usize,
    bridge_velocity_arg: usize,
    bridge_cc_arg: usize,
    bridge_value_arg: usize,

    transform_address: String,
    transform_scale_on: bool,
    transform_scale_from: [f32; 2],
    transform_scale_to: [f32; 2],
    transform_scale_arg: i32,
    transform_scale_clamp: bool,
    transform_throttle_ms: u32,
    transform_drop: bool,
}

impl RuleDraft {
    fn fresh() -> Self {
        Self {
            name: String::new(),
            source: String::new(),
            osc: String::new(),
            midi_enabled: false,
            channel: [1, 16],
            stop: false,
            to: Vec::new(),
            bridge_kind: BridgeDraft::None,
            bridge_address: "/fader/{ch}".to_string(),
            bridge_args: "value".to_string(),
            bridge_range_on: true,
            bridge_range: [0.0, 1.0],
            bridge_channel: 1,
            bridge_message: MidiMessageKind::NoteOn,
            bridge_note_arg: 0,
            bridge_velocity_arg: 1,
            bridge_cc_arg: 0,
            bridge_value_arg: 1,
            transform_address: String::new(),
            transform_scale_on: false,
            transform_scale_from: [0.0, 1.0],
            transform_scale_to: [0.0, 127.0],
            transform_scale_arg: -1,
            transform_scale_clamp: true,
            transform_throttle_ms: 0,
            transform_drop: false,
        }
    }

    fn reset(&mut self) {
        *self = Self::fresh();
    }

    fn from_rule(rule: &RuleConfig) -> Self {
        let mut draft = Self::fresh();
        draft.name = rule.name.clone();
        draft.source = rule.when.source.clone().unwrap_or_default();
        draft.osc = rule.when.osc.clone().unwrap_or_default();
        draft.stop = rule.stop;
        draft.to = rule.to.clone();
        if let Some(midi) = &rule.when.midi {
            draft.midi_enabled = true;
            if let Some([lo, hi]) = midi.channel {
                draft.channel = [lo, hi];
            }
        }

        match &rule.bridge {
            Some(BridgeConfig::MidiToOsc {
                address,
                range,
                args,
            }) => {
                draft.bridge_kind = BridgeDraft::MidiToOsc;
                draft.bridge_address = address.clone();
                draft.bridge_range_on = range.is_some();
                if let Some([lo, hi]) = range {
                    draft.bridge_range = [*lo, *hi];
                }
                draft.bridge_args = args
                    .iter()
                    .map(|field| bridge_field_slug(*field))
                    .collect::<Vec<_>>()
                    .join(", ");
            }
            Some(BridgeConfig::OscToMidi {
                channel,
                message,
                note_arg,
                velocity_arg,
                cc_arg,
                value_arg,
            }) => {
                draft.bridge_kind = BridgeDraft::OscToMidi;
                draft.bridge_channel = *channel;
                draft.bridge_message = *message;
                if let Some(value) = note_arg {
                    draft.bridge_note_arg = *value;
                }
                if let Some(value) = velocity_arg {
                    draft.bridge_velocity_arg = *value;
                }
                if let Some(value) = cc_arg {
                    draft.bridge_cc_arg = *value;
                }
                if let Some(value) = value_arg {
                    draft.bridge_value_arg = *value;
                }
            }
            None => draft.bridge_kind = BridgeDraft::None,
        }

        if let Some(transform) = &rule.then {
            draft.transform_address = transform.address.clone().unwrap_or_default();
            if let Some(scale) = &transform.scale {
                draft.transform_scale_on = true;
                draft.transform_scale_from = scale.from;
                draft.transform_scale_to = scale.to;
                draft.transform_scale_arg = scale.arg.map(|i| i as i32).unwrap_or(-1);
                draft.transform_scale_clamp = scale.clamp;
            }
            draft.transform_throttle_ms = transform.throttle_ms.unwrap_or(0);
            draft.transform_drop = transform.drop;
        }

        draft
    }

    /// Write the edited fields back onto a rule.
    ///
    /// Fields the form does not expose (`osc_types`, MIDI status/CC/note
    /// filters) are preserved from `rule`, so editing a preset rule never
    /// silently drops part of its matcher.
    fn apply_to(&self, rule: &mut RuleConfig) {
        rule.name = self.name.trim().to_string();
        rule.stop = self.stop;
        rule.when.source = non_empty(&self.source);
        rule.when.osc = non_empty(&self.osc);
        rule.when.midi = match (&rule.when.midi, self.midi_enabled) {
            (_, false) => None,
            (Some(existing), true) => {
                let mut midi = existing.clone();
                midi.channel = Some(self.channel);
                Some(midi)
            }
            (None, true) => Some(MidiMatchConfig {
                status: None,
                channel: Some(self.channel),
                cc: None,
                note: None,
            }),
        };
        rule.to = self.to.clone();
        rule.bridge = self.bridge();
        rule.then = self.transform();
    }

    fn bridge(&self) -> Option<BridgeConfig> {
        match self.bridge_kind {
            BridgeDraft::None => None,
            BridgeDraft::MidiToOsc => Some(BridgeConfig::MidiToOsc {
                address: self.bridge_address.trim().to_string(),
                range: self.bridge_range_on.then_some(self.bridge_range),
                args: parse_bridge_args(&self.bridge_args),
            }),
            BridgeDraft::OscToMidi => {
                // Only the indices that the chosen message actually uses are
                // written, so a saved rule stays minimal and round-trips.
                let (note_arg, velocity_arg, cc_arg, value_arg) = match self.bridge_message {
                    MidiMessageKind::NoteOn | MidiMessageKind::NoteOff => (
                        Some(self.bridge_note_arg),
                        Some(self.bridge_velocity_arg),
                        None,
                        None,
                    ),
                    MidiMessageKind::ControlChange => (
                        None,
                        None,
                        Some(self.bridge_cc_arg),
                        Some(self.bridge_value_arg),
                    ),
                    MidiMessageKind::ProgramChange | MidiMessageKind::PitchBend => {
                        (None, None, None, Some(self.bridge_value_arg))
                    }
                };
                Some(BridgeConfig::OscToMidi {
                    channel: self.bridge_channel,
                    message: self.bridge_message,
                    note_arg,
                    velocity_arg,
                    cc_arg,
                    value_arg,
                })
            }
        }
    }

    fn transform(&self) -> Option<TransformConfig> {
        let config = TransformConfig {
            address: non_empty(&self.transform_address),
            scale: self.transform_scale_on.then_some(ScaleConfig {
                from: self.transform_scale_from,
                to: self.transform_scale_to,
                arg: (self.transform_scale_arg >= 0).then_some(self.transform_scale_arg as usize),
                clamp: self.transform_scale_clamp,
            }),
            throttle_ms: (self.transform_throttle_ms > 0).then_some(self.transform_throttle_ms),
            drop: self.transform_drop,
        };
        if config.address.is_none()
            && config.scale.is_none()
            && config.throttle_ms.is_none()
            && !config.drop
        {
            None
        } else {
            Some(config)
        }
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    /// Draw one row inside a fixed-width side panel and return
    /// `(content width, viewport width)`.
    fn probe(panel: f32, mut body: impl FnMut(&mut egui::Ui)) -> (f32, f32) {
        let ctx = egui::Context::default();
        let mut measured = (0.0, 0.0);
        // Two frames: egui measures a row on the first pass and settles on the
        // second, which is the one the user actually sees.
        for _ in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::SidePanel::left("probe")
                    .resizable(true)
                    .width_range(panel..=panel)
                    .show(ctx, |ui| {
                        let out = egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| body(ui));
                        measured = (out.content_size.x, out.inner_rect.width());
                    });
            });
        }
        measured
    }

    /// A side panel grows to fit its content, a few pixels per frame, until it
    /// reaches `width_range.max`. That is why the splitters felt useless: the
    /// rows asked for a little more than the panel, so the panel sat at its
    /// maximum and the handle stopped changing anything visible.
    ///
    /// Every row must fit the width it is handed, at any panel width.
    #[test]
    fn add_rows_never_exceed_the_panel_width() {
        let mut text = String::new();
        let mut port = 7000_u16;
        let mut speed = 1.0_f32;
        let mut looped = false;

        for panel in [230.0_f32, 310.0, 620.0] {
            let cases: [(&str, (f32, f32)); 4] = [
                (
                    "campo singolo",
                    probe(panel, |ui| {
                        add_row(ui, true, "Aggiungi", |ui, width| {
                            ui.add_sized([width, 20.0], egui::TextEdit::singleline(&mut text));
                        });
                    }),
                ),
                (
                    "campo e porta",
                    probe(panel, |ui| {
                        add_row(ui, true, "Aggiungi", |ui, width| {
                            let port_w = 88.0;
                            ui.add_sized(
                                [(width - port_w - 10.0).max(48.0), 20.0],
                                egui::TextEdit::singleline(&mut text),
                            );
                            ui.add_sized(
                                [port_w, 20.0],
                                egui::DragValue::new(&mut port).range(1..=65535),
                            );
                        });
                    }),
                ),
                (
                    "combo",
                    probe(panel, |ui| {
                        add_row(ui, true, "Aggiungi", |ui, width| {
                            egui::ComboBox::from_id_salt("probe-combo")
                                .selected_text("nessuna")
                                .width(width)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut text, String::new(), "nessuna");
                                });
                        });
                    }),
                ),
                (
                    "controlli sopra il campo",
                    probe(panel, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Velocita");
                            ui.add_sized(
                                [70.0, 20.0],
                                egui::DragValue::new(&mut speed).range(0.1..=20.0),
                            );
                            ui.checkbox(&mut looped, "Ciclo");
                        });
                        add_row(ui, true, "Aggiungi", |ui, width| {
                            ui.add_sized([width, 20.0], egui::TextEdit::singleline(&mut text));
                        });
                    }),
                ),
            ];

            for (name, (content, viewport)) in cases {
                assert!(
                    content <= viewport + 0.5,
                    "riga '{name}' a {panel} pt: occupa {content} su {viewport}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rich_rule() -> RuleConfig {
        RuleConfig {
            id: "cc-fader".into(),
            name: "CC 7 -> fader".into(),
            enabled: true,
            stop: true,
            when: MatchConfig {
                source: Some("controller".into()),
                osc: None,
                osc_types: None,
                midi: Some(MidiMatchConfig {
                    status: Some(vec![signalcue_core::midi::MidiKind::ControlChange]),
                    channel: Some([1, 1]),
                    cc: Some([7, 7]),
                    note: None,
                }),
            },
            to: vec!["video".into(), "synth".into()],
            bridge: Some(BridgeConfig::MidiToOsc {
                address: "/fader/{ch}".into(),
                range: Some([0.0, 1.0]),
                args: vec![BridgeField::Value, BridgeField::Channel],
            }),
            then: Some(TransformConfig {
                address: Some("/mixer/{0}/fader".into()),
                scale: Some(ScaleConfig {
                    from: [0.0, 1.0],
                    to: [0.0, 127.0],
                    arg: Some(0),
                    clamp: false,
                }),
                throttle_ms: Some(16),
                drop: false,
            }),
        }
    }

    #[test]
    fn draft_round_trips_a_rich_rule() {
        let original = rich_rule();
        let draft = RuleDraft::from_rule(&original);
        let mut rebuilt = original.clone();
        draft.apply_to(&mut rebuilt);
        assert_eq!(rebuilt, original);
    }

    #[test]
    fn editing_keeps_fields_the_form_does_not_expose() {
        let mut original = rich_rule();
        original.when.osc_types = Some("f*".into());
        original.when.osc = Some("/x".into());

        let draft = RuleDraft::from_rule(&original);
        let mut rebuilt = original.clone();
        draft.apply_to(&mut rebuilt);

        // osc_types is not in the form, so it must survive; osc is, so it is
        // rewritten from the draft and stays identical.
        assert_eq!(rebuilt.when.osc_types, Some("f*".into()));
        assert_eq!(rebuilt.when.osc, Some("/x".into()));
    }

    #[test]
    fn osc_to_midi_round_trips() {
        let mut original = rich_rule();
        original.bridge = Some(BridgeConfig::OscToMidi {
            channel: 3,
            message: MidiMessageKind::ControlChange,
            note_arg: None,
            velocity_arg: None,
            cc_arg: Some(0),
            value_arg: Some(1),
        });
        let draft = RuleDraft::from_rule(&original);
        let mut rebuilt = original.clone();
        draft.apply_to(&mut rebuilt);
        assert_eq!(rebuilt, original);
    }

    #[test]
    fn minimalist_rule_has_no_bridge_or_transform() {
        let rule = RuleConfig {
            id: "r".into(),
            name: "tutto".into(),
            enabled: true,
            stop: false,
            when: MatchConfig::default(),
            to: vec!["out".into()],
            bridge: None,
            then: None,
        };
        let draft = RuleDraft::from_rule(&rule);
        assert!(draft.bridge().is_none());
        assert!(draft.transform().is_none());
        let mut rebuilt = rule.clone();
        draft.apply_to(&mut rebuilt);
        assert_eq!(rebuilt, rule);
    }

    #[test]
    fn scale_argument_minus_one_means_every_argument() {
        let mut rule = rich_rule();
        rule.then = Some(TransformConfig {
            scale: Some(ScaleConfig {
                from: [0.0, 1.0],
                to: [0.0, 1.0],
                arg: None,
                clamp: true,
            }),
            ..Default::default()
        });
        let draft = RuleDraft::from_rule(&rule);
        assert_eq!(draft.transform_scale_arg, -1);
        assert_eq!(draft.transform().unwrap().scale.unwrap().arg, None);
    }

    #[test]
    fn bridge_arguments_survive_a_round_trip() {
        let draft = RuleDraft {
            bridge_kind: BridgeDraft::MidiToOsc,
            bridge_args: "note, velocity, cc".into(),
            ..RuleDraft::fresh()
        };
        let bridge = draft.bridge().unwrap();
        match bridge {
            BridgeConfig::MidiToOsc { args, .. } => assert_eq!(
                args,
                vec![BridgeField::Note, BridgeField::Velocity, BridgeField::Cc]
            ),
            _ => panic!("atteso MIDI->OSC"),
        }
    }

    #[test]
    fn empty_draft_produces_a_rule_without_matchers() {
        let draft = RuleDraft::fresh();
        let mut rule = rich_rule();
        draft.apply_to(&mut rule);
        assert!(rule.when.source.is_none());
        assert!(rule.when.osc.is_none());
        assert!(rule.when.midi.is_none());
        assert!(rule.bridge.is_none());
        assert!(rule.then.is_none());
    }
}
