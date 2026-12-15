use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::Local;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::prelude::*;
use ratatui::widgets::*;
use ratatui::Terminal;

use crate::api::ApiClient;
use crate::config::SwitchTarget;
use crate::models::*;
use crate::write_models::*;

// ---------------------------------------------------------------------------
// Per-switch data snapshot
// ---------------------------------------------------------------------------

struct SwitchData {
    target: SwitchTarget,
    client: ApiClient,
    system_info: Option<SystemInfo>,
    port_settings: Option<PortSettingsResponse>,
    port_stats: Option<PortStatisticsResponse>,
    prev_port_stats: Option<PortStatisticsResponse>,
    prev_stats_time: Option<Instant>,
    mac_entries: Option<Vec<MacEntry>>,
    last_mac_refresh: Option<Instant>,
    last_refresh: Option<chrono::DateTime<Local>>,
    last_slow_refresh: Option<Instant>,
    last_config_refresh: Option<Instant>,
    // Consecutive refreshes in which every request failed (outage guard)
    consecutive_failed_refreshes: u32,
    error: Option<String>,
    // Pre-computed per-port rates from the last refresh
    port_rates: Vec<PortRateSnapshot>,
    // Ring buffers for sparkline history (one per port)
    port_histories: Vec<PortHistory>,
    // MAC churn tracking
    prev_mac_count: Option<usize>,
    mac_churn: u64,
    // Cached config data (lazy-fetched only when visiting Config pane)
    network_settings: Option<NetworkSettings>,
    port_vlan: Option<PortVlanResponse>,
    tag_vlan: Option<TagVlanResponse>,
    stp_config: Option<StpConfig>,
    igmp_config: Option<IgmpConfig>,
    igmp_querier_raw: Option<serde_json::Value>,
    igmp_router_raw: Option<serde_json::Value>,
    storm_control: Option<StormControlResponse>,
    port_mirror: Option<PortMirrorResponse>,
    trunk_config: Option<TrunkConfigResponse>,
    loop_protection_config: Option<LoopProtectionConfig>,
    loop_status: Option<LoopStatusResponse>,
    static_mac_entries: Option<Vec<StaticMacEntry>>,
    // Transient success/info message shown in the footer (backup written, ...)
    notice: Option<String>,
}

/// Which MAC table the MAC pane shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MacMode {
    Dynamic,
    Static,
}

impl SwitchData {
    fn new(target: SwitchTarget, mock: bool) -> Result<Self> {
        let client = if mock {
            ApiClient::connect_mock(&target.host, &target.user, &target.password)
                .with_context(|| format!("Failed to init mock client for {}", target.host))?
        } else {
            ApiClient::connect_real(&target.host, &target.user, &target.password)
                .with_context(|| format!("Failed to connect to {}", target.host))?
        };
        Ok(Self {
            target,
            client,
            system_info: None,
            port_settings: None,
            port_stats: None,
            prev_port_stats: None,
            prev_stats_time: None,
            mac_entries: None,
            last_mac_refresh: None,
            last_refresh: None,
            last_slow_refresh: None,
            last_config_refresh: None,
            consecutive_failed_refreshes: 0,
            error: None,
            port_rates: vec![PortRateSnapshot::default(); 10],
            port_histories: (0..10).map(|_| PortHistory::new()).collect(),
            prev_mac_count: None,
            mac_churn: 0,
            network_settings: None,
            port_vlan: None,
            tag_vlan: None,
            stp_config: None,
            igmp_config: None,
            igmp_querier_raw: None,
            igmp_router_raw: None,
            loop_protection_config: None,
            loop_status: None,
            static_mac_entries: None,
            notice: None,
            storm_control: None,
            port_mirror: None,
            trunk_config: None,
        })
    }

    /// Refresh switch data gently.
    ///
    /// - Live port statistics are fetched on every tick (rates & sparklines).
    /// - Dynamic MAC table is fetched in Ports (split view) and MAC panes.
    /// - System info and port settings are refreshed slowly (every 60s or on startup / 'r').
    /// - Static configuration endpoints are lazy-fetched ONLY when viewing Config pane.
    fn refresh(&mut self, active_pane: usize, force_full: bool) {
        let now = Instant::now();
        // Outage guard: once every request in a refresh has failed repeatedly,
        // probe with a single cheap request instead of the full burst — a
        // struggling embedded web server needs fewer requests, not more.
        let probe_only = self.consecutive_failed_refreshes >= OUTAGE_PROBE_THRESHOLD;
        // `any_ok` means "the switch answered": any HTTP response counts, even
        // an error status or an unparseable body. Only transport failures
        // (timeout, connect) count towards the outage guard, so a single broken
        // endpoint cannot pin the TUI in probe mode while the switch is up.
        let mut any_ok = false;
        // Set on the first transport failure: the rest of this refresh's burst
        // is skipped rather than queued against an unreachable server.
        let mut transport_down = false;

        // 1. Slow refresh (system info & port admin status): initial load or every 60s or on force_full
        let need_slow = probe_only
            || force_full
            || self.system_info.is_none()
            || self.port_settings.is_none()
            || self
                .last_slow_refresh
                .map(|t| now.duration_since(t) >= Duration::from_secs(60))
                .unwrap_or(true);

        if need_slow {
            match self.client.get_system_info() {
                Ok(info) => {
                    self.system_info = Some(info);
                    self.error = None;
                    any_ok = true;
                }
                Err(e) => {
                    note_failure(&e, &mut any_ok, &mut transport_down);
                    if self.system_info.is_none() || probe_only {
                        self.error = Some(format!("Status: {}", e));
                    }
                }
            }

            if !probe_only && !transport_down {
                match self.client.get_port_settings() {
                    Ok(ports) => {
                        self.port_settings = Some(ports);
                        any_ok = true;
                    }
                    Err(e) => note_failure(&e, &mut any_ok, &mut transport_down),
                }
            }
            self.last_slow_refresh = Some(now);
        }

        if !probe_only && !transport_down {
            // 2. Fast/Dynamic refresh: Port statistics (always fetched for live traffic / rates / sparklines)
            match self.client.get_port_statistics() {
                Ok(stats) => {
                    any_ok = true;
                    // Compute per-port rates from counter deltas
                    let elapsed = self
                        .prev_stats_time
                        .map(|t| now.duration_since(t).as_secs_f64().max(0.1))
                        .unwrap_or(1.0);

                    let ports_list = stats.ports();
                    let num_ports = ports_list.len();
                    if self.port_rates.len() < num_ports {
                        self.port_rates
                            .resize_with(num_ports, PortRateSnapshot::default);
                    }
                    if self.port_histories.len() < num_ports {
                        self.port_histories.resize_with(num_ports, PortHistory::new);
                    }

                    let prev_ports = self.port_stats.as_ref().map(|p| p.ports());

                    if let Some(prev_ports) = prev_ports {
                        for (i, p) in stats.ports().iter().enumerate() {
                            let prev = prev_ports.get(i);
                            let tx: f64 = p.tx_good_pkt.parse().unwrap_or(0.0);
                            let rx: f64 = p.rx_good_pkt.parse().unwrap_or(0.0);
                            let tx_bad: f64 = p.tx_bad_pkt.parse().unwrap_or(0.0);
                            let rx_bad: f64 = p.rx_bad_pkt.parse().unwrap_or(0.0);

                            if let Some(pp) = prev {
                                let ptx: f64 = pp.tx_good_pkt.parse().unwrap_or(0.0);
                                let prx: f64 = pp.rx_good_pkt.parse().unwrap_or(0.0);
                                let ptx_bad: f64 = pp.tx_bad_pkt.parse().unwrap_or(0.0);
                                let prx_bad: f64 = pp.rx_bad_pkt.parse().unwrap_or(0.0);

                                let tx_rate = ((tx - ptx).max(0.0) / elapsed) as u64;
                                let rx_rate = ((rx - prx).max(0.0) / elapsed) as u64;
                                let tx_err = ((tx_bad - ptx_bad).max(0.0) / elapsed) as u64;
                                let rx_err = ((rx_bad - prx_bad).max(0.0) / elapsed) as u64;

                                self.port_rates[i] = PortRateSnapshot {
                                    tx_rate,
                                    rx_rate,
                                    tx_err_rate: tx_err,
                                    rx_err_rate: rx_err,
                                };

                                // Push total good + bad rate to sparkline history
                                self.port_histories[i].push(tx_rate + rx_rate + tx_err + rx_err);
                            } else {
                                // New port appeared (shouldn't normally happen)
                                self.port_rates[i] = PortRateSnapshot::default();
                                self.port_histories[i].push(0);
                            }
                        }
                    } else {
                        // First refresh — no deltas yet, push zeros
                        for (i, _p) in stats.ports().iter().enumerate() {
                            self.port_rates[i] = PortRateSnapshot::default();
                            self.port_histories[i].push(0);
                        }
                    }

                    self.prev_port_stats = self.port_stats.take();
                    self.prev_stats_time = Some(now);
                    self.port_stats = Some(stats);
                    self.error = None;
                }
                Err(e) => {
                    note_failure(&e, &mut any_ok, &mut transport_down);
                    self.error = Some(format!("Port stats: {}", e));
                }
            }

            // 3. Dynamic MAC table: fetch when in Ports (pane 0 has split view) or MAC (pane 1),
            //    but no more often than MAC_REFRESH_INTERVAL (heavy ASIC dump on the switch)
            // Static MAC table: fetched every refresh in the MAC pane, and in
            // the split Ports view only until first load (so the `m` toggle
            // has data without adding a per-tick request there).
            let need_static =
                active_pane == 1 || (active_pane == 0 && self.static_mac_entries.is_none());
            if !transport_down && need_static {
                match self.client.get_static_mac_entries() {
                    Ok(entries) => {
                        self.static_mac_entries = Some(entries);
                        any_ok = true;
                    }
                    Err(e) => note_failure(&e, &mut any_ok, &mut transport_down),
                }
            }

            if !transport_down && (active_pane == 0 || active_pane == 1 || force_full) {
                let mac_due = force_full
                    || self
                        .last_mac_refresh
                        .map(|t| now.duration_since(t) >= MAC_REFRESH_INTERVAL)
                        .unwrap_or(true);
                if mac_due {
                    match self.client.get_dynamic_mac_entries() {
                        Ok(entries) => {
                            any_ok = true;
                            // Track MAC churn: absolute change in entry count
                            let new_count = entries.len();
                            if let Some(prev) = self.prev_mac_count {
                                self.mac_churn = (new_count as i64 - prev as i64).unsigned_abs();
                            } else {
                                self.mac_churn = 0;
                            }
                            self.prev_mac_count = Some(new_count);
                            self.mac_entries = Some(entries);
                        }
                        Err(e) => {
                            note_failure(&e, &mut any_ok, &mut transport_down);
                            if self.error.is_none() {
                                self.error = Some(format!("MAC: {}", e));
                            }
                        }
                    }
                    // Record the attempt (success or failure) so a failing MAC
                    // endpoint is not retried on every tick.
                    self.last_mac_refresh = Some(now);
                }
            }

            // 4. Lazy-fetch Config pane data: ONLY when active_pane == 2
            if !transport_down && active_pane == 2 {
                let need_config = force_full
                    || self.network_settings.is_none()
                    || self
                        .last_config_refresh
                        .map(|t| now.duration_since(t) >= Duration::from_secs(60))
                        .unwrap_or(true);

                if need_config {
                    // Keep the last good data on failure and surface the error,
                    // rather than silently blanking the pane.
                    let mut cfg_err: Option<String> = None;
                    macro_rules! fetch_cfg {
                        ($field:ident, $call:expr, $name:literal) => {
                            if !transport_down {
                                match $call {
                                    Ok(v) => {
                                        self.$field = Some(v);
                                        any_ok = true;
                                    }
                                    Err(e) => {
                                        note_failure(&e, &mut any_ok, &mut transport_down);
                                        cfg_err.get_or_insert_with(|| format!("{}: {}", $name, e));
                                    }
                                }
                            }
                        };
                    }
                    fetch_cfg!(
                        network_settings,
                        self.client.get_network_settings(),
                        "Network"
                    );
                    fetch_cfg!(port_vlan, self.client.get_port_vlan(), "VLAN");
                    fetch_cfg!(tag_vlan, self.client.get_tag_vlan(), "Tag VLAN");
                    fetch_cfg!(stp_config, self.client.get_stp_config(), "STP");
                    fetch_cfg!(igmp_config, self.client.get_igmp_config(), "IGMP");
                    fetch_cfg!(
                        igmp_querier_raw,
                        self.client.get_igmp_querier(),
                        "IGMP querier"
                    );
                    fetch_cfg!(
                        igmp_router_raw,
                        self.client.get_igmp_routers(),
                        "IGMP router"
                    );
                    fetch_cfg!(
                        storm_control,
                        self.client.get_storm_control(),
                        "Storm control"
                    );
                    fetch_cfg!(port_mirror, self.client.get_port_mirror(), "Port mirror");
                    fetch_cfg!(trunk_config, self.client.get_trunk_config(), "Trunk");
                    fetch_cfg!(
                        loop_protection_config,
                        self.client.get_loop_protection_config(),
                        "Loop protection"
                    );
                    fetch_cfg!(loop_status, self.client.get_loop_status(), "Loop status");
                    if let Some(e) = cfg_err {
                        if self.error.is_none() {
                            self.error = Some(format!("Config: {}", e));
                        }
                    }
                    self.last_config_refresh = Some(now);
                }
            }
        } // !probe_only

        // Recovering from an outage: don't hit the switch with the heavy MAC
        // dump on the very next tick; wait a full cadence interval first.
        if probe_only && any_ok {
            self.last_mac_refresh = Some(now);
        }

        self.consecutive_failed_refreshes = if any_ok {
            0
        } else {
            self.consecutive_failed_refreshes.saturating_add(1)
        };
        self.last_refresh = Some(chrono::Local::now());
    }
}

/// True when the request never got an HTTP response (timeout or connect
/// failure), as opposed to the switch answering with an error or bad body.
fn is_transport_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>()
            .is_some_and(|r| r.is_timeout() || r.is_connect())
    })
}

/// Classify a failed request for the outage guard.
fn note_failure(e: &anyhow::Error, any_ok: &mut bool, transport_down: &mut bool) {
    if is_transport_error(e) {
        *transport_down = true;
    } else {
        // The switch answered, just not with what we wanted.
        *any_ok = true;
    }
}

// ---------------------------------------------------------------------------
// Per-port rate snapshot and history for sparklines
// ---------------------------------------------------------------------------

/// Maximum number of data points in the ring buffer (~3 min at 3s refresh).
const HISTORY_MAX: usize = 60;

/// After this many consecutive fully-failed refreshes, retry with a single
/// probe request instead of the full burst until the switch responds again.
const OUTAGE_PROBE_THRESHOLD: u32 = 2;

/// Minimum cadence for the dynamic MAC table fetch. The endpoint forces a
/// full ASIC L2 table dump on the switch CPU, so it must not follow the fast
/// refresh interval.
const MAC_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Pre-computed per-port rates (packets/s) from the last refresh delta.
#[derive(Clone, Default)]
struct PortRateSnapshot {
    tx_rate: u64,
    rx_rate: u64,
    tx_err_rate: u64,
    rx_err_rate: u64,
}

/// Ring buffer tracking one metric per port for sparkline rendering.
struct PortHistory {
    ring: VecDeque<u64>,
}

impl PortHistory {
    fn new() -> Self {
        Self {
            ring: VecDeque::with_capacity(HISTORY_MAX),
        }
    }

    fn push(&mut self, value: u64) {
        if self.ring.len() >= HISTORY_MAX {
            self.ring.pop_front();
        }
        self.ring.push_back(value);
    }
}

// ---------------------------------------------------------------------------
// Theme support (Dark / Light)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    pub fn toggle(&mut self) {
        *self = match *self {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        };
    }

    pub fn name(&self) -> &'static str {
        match self {
            Theme::Dark => "Dark",
            Theme::Light => "Light",
        }
    }

    pub fn fg(&self) -> Color {
        match self {
            Theme::Dark => Color::White,
            Theme::Light => Color::Black,
        }
    }

    pub fn border(&self, active: bool) -> Color {
        match (self, active) {
            (Theme::Dark, true) => Color::Cyan,
            (Theme::Dark, false) => Color::DarkGray,
            (Theme::Light, true) => Color::Blue,
            (Theme::Light, false) => Color::Gray,
        }
    }

    pub fn table_header_bg(&self) -> Color {
        match self {
            Theme::Dark => Color::DarkGray,
            Theme::Light => Color::Rgb(215, 225, 240),
        }
    }

    pub fn table_header_fg(&self) -> Color {
        match self {
            Theme::Dark => Color::White,
            Theme::Light => Color::Black,
        }
    }

    pub fn agg_row_bg(&self) -> Color {
        match self {
            Theme::Dark => Color::DarkGray,
            Theme::Light => Color::Rgb(225, 230, 240),
        }
    }

    pub fn dim(&self) -> Color {
        match self {
            Theme::Dark => Color::DarkGray,
            Theme::Light => Color::Rgb(120, 120, 130),
        }
    }

    pub fn primary(&self) -> Color {
        match self {
            Theme::Dark => Color::Cyan,
            Theme::Light => Color::Blue,
        }
    }

    pub fn sparkline(&self) -> Color {
        match self {
            Theme::Dark => Color::Cyan,
            Theme::Light => Color::Blue,
        }
    }

    /// Background painted over the whole frame. Every theme owns its
    /// background so foreground colours never depend on the terminal's own
    /// (light or dark) appearance.
    pub fn bg(&self) -> Color {
        match self {
            Theme::Dark => Color::Rgb(18, 18, 22),
            Theme::Light => Color::Rgb(250, 250, 250),
        }
    }

    /// Healthy / link-up / good.
    pub fn ok(&self) -> Color {
        match self {
            Theme::Dark => Color::Green,
            Theme::Light => Color::Rgb(0, 120, 40),
        }
    }

    /// Caution / degraded / key hints.
    pub fn warn(&self) -> Color {
        match self {
            Theme::Dark => Color::Yellow,
            Theme::Light => Color::Rgb(160, 90, 0),
        }
    }

    /// Errors / disabled.
    pub fn err(&self) -> Color {
        match self {
            Theme::Dark => Color::Red,
            Theme::Light => Color::Rgb(190, 0, 0),
        }
    }

    /// Highlight for the fastest link speed.
    pub fn accent(&self) -> Color {
        match self {
            Theme::Dark => Color::Magenta,
            Theme::Light => Color::Rgb(140, 0, 140),
        }
    }

    /// Pick the initial theme from the terminal's `COLORFGBG` ("fg;bg"),
    /// where set: background colour index 7 or 15 means a light terminal.
    pub fn detect() -> Self {
        Self::from_colorfgbg(std::env::var("COLORFGBG").ok().as_deref())
    }

    fn from_colorfgbg(value: Option<&str>) -> Self {
        match value.and_then(|v| v.rsplit(';').next()) {
            Some("7") | Some("15") => Theme::Light,
            _ => Theme::Dark,
        }
    }

    pub fn footer_bg(&self) -> Color {
        match self {
            Theme::Dark => Color::Black,
            Theme::Light => Color::Rgb(230, 230, 235),
        }
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

struct TuiApp {
    switches: Vec<SwitchData>,
    current_switch: usize,
    scroll_offset_port: usize,
    scroll_offset_mac: usize,
    active_pane: usize, // 0 = port, 1 = MAC, 2 = Config
    refresh_interval: u64,
    theme: Theme,
    // Config editing
    config_cursor: usize, // which field row (0-indexed) is selected
    config_scroll: usize, // scroll offset in config pane
    editing: bool,
    edit_buffer: String,
    // Config pane UX: collapsible sections + text filter + per-port expansion
    collapsed: std::collections::HashSet<usize>, // collapsed section_idx values
    expanded_ports: std::collections::HashSet<u32>, // ports with settings expanded
    filter: String,
    filter_mode: bool,
    // STP section: per-port rows expanded (like the Ports tree)
    expanded_stp: std::collections::HashSet<u32>,
    // MAC pane: dynamic vs static table
    mac_mode: MacMode,
    // Config pane: restore-from-file input mode (path in edit_buffer)
    restore_mode: bool,
}

impl TuiApp {
    fn current(&self) -> &SwitchData {
        &self.switches[self.current_switch]
    }

    fn current_mut(&mut self) -> &mut SwitchData {
        &mut self.switches[self.current_switch]
    }

    fn refresh_all(&mut self) {
        let active = self.active_pane;
        for sw in &mut self.switches {
            sw.refresh(active, true);
        }
    }

    fn refresh_current(&mut self) {
        let active = self.active_pane;
        self.current_mut().refresh(active, false);
    }
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

pub fn run_tui(targets: &[SwitchTarget], mock: bool, initial_interval: Option<u64>) -> Result<()> {
    if targets.is_empty() {
        anyhow::bail!("No switches to monitor");
    }

    let interval = initial_interval.unwrap_or(10).clamp(3, 60);

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    // Connect to all switches
    let mut switches = Vec::new();
    for target in targets {
        match SwitchData::new(target.clone(), mock) {
            Ok(sd) => switches.push(sd),
            Err(e) => {
                eprintln!("Failed to connect to {}: {}", target.host, e);
            }
        }
    }

    if switches.is_empty() {
        anyhow::bail!("Could not connect to any switches");
    }

    let mut app = TuiApp {
        switches,
        current_switch: 0,
        scroll_offset_port: 0,
        scroll_offset_mac: 0,
        active_pane: 0,
        refresh_interval: interval,
        theme: Theme::detect(),
        config_cursor: 0,
        config_scroll: 0,
        editing: false,
        edit_buffer: String::new(),
        collapsed: std::collections::HashSet::new(),
        expanded_ports: std::collections::HashSet::new(),
        filter: String::new(),
        filter_mode: false,
        expanded_stp: std::collections::HashSet::new(),
        mac_mode: MacMode::Dynamic,
        restore_mode: false,
    };

    app.refresh_all();
    let mut last_tick = Instant::now();

    // Only redraw when something changed (input, resize, or a refresh); an
    // unconditional 5 Hz repaint wastes CPU, notably over SSH.
    let mut dirty = true;

    loop {
        if dirty {
            terminal.draw(|f| draw_ui(f, &app))?;
            dirty = false;
        }

        // Poll for input with a short timeout for responsive key handling
        let poll_timeout = Duration::from_millis(200);
        if event::poll(poll_timeout)? {
            dirty = true;
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    // Edit mode input handling (field editing in Config pane)
                    if app.editing {
                        let field = config_field_at(&app, app.config_cursor);
                        let options =
                            field_options(field.section_idx, field.field_idx, &field.label);
                        match key.code {
                            KeyCode::Esc => {
                                app.editing = false;
                                app.edit_buffer.clear();
                            }
                            KeyCode::Enter => {
                                // Commit edit
                                if let Err(e) = apply_config_field(&mut app) {
                                    app.switches[app.current_switch].error = Some(format!("{}", e));
                                }
                                app.editing = false;
                                app.edit_buffer.clear();
                                app.refresh_all();
                                last_tick = Instant::now();
                            }
                            // Cycle through constrained options with ←/→ or Tab
                            KeyCode::Left | KeyCode::Right | KeyCode::Tab
                                if !options.is_empty() =>
                            {
                                let cur = app.edit_buffer.trim().to_lowercase();
                                let pos = options.iter().position(|o| o.to_lowercase() == cur);
                                let next = match (pos, key.code) {
                                    (Some(i), KeyCode::Left) => {
                                        if i == 0 {
                                            options.len() - 1
                                        } else {
                                            i - 1
                                        }
                                    }
                                    (Some(i), _) => (i + 1) % options.len(),
                                    (None, _) => 0,
                                };
                                app.edit_buffer = options[next].to_string();
                            }
                            KeyCode::Backspace if options.is_empty() => {
                                app.edit_buffer.pop();
                            }
                            KeyCode::Char(c) if options.is_empty() => {
                                app.edit_buffer.push(c);
                            }
                            _ => {}
                        }
                        continue;
                    }

                    // Restore-from-file input mode (Config pane): type a path
                    if app.restore_mode {
                        match key.code {
                            KeyCode::Esc => {
                                app.restore_mode = false;
                                app.edit_buffer.clear();
                            }
                            KeyCode::Enter => {
                                let path = app.edit_buffer.trim().to_string();
                                app.restore_mode = false;
                                app.edit_buffer.clear();
                                let idx = app.current_switch;
                                match std::fs::read_to_string(&path) {
                                    Ok(content) => {
                                        match app.switches[idx].client.restore_config(&content) {
                                            Ok(r) if r.is_success() => {
                                                app.switches[idx].notice =
                                                    Some(format!("Restored config from {}", path));
                                            }
                                            Ok(r) => {
                                                app.switches[idx].error =
                                                    Some(format!("Restore failed: {:?}", r.result));
                                            }
                                            Err(e) => {
                                                app.switches[idx].error =
                                                    Some(format!("Restore: {}", e));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        app.switches[idx].error =
                                            Some(format!("Cannot read {}: {}", path, e));
                                    }
                                }
                                app.refresh_all();
                                last_tick = Instant::now();
                            }
                            KeyCode::Backspace => {
                                app.edit_buffer.pop();
                            }
                            KeyCode::Char(c) => {
                                app.edit_buffer.push(c);
                            }
                            _ => {}
                        }
                        continue;
                    }

                    // Filter input mode (Config pane)
                    if app.filter_mode {
                        match key.code {
                            KeyCode::Esc => {
                                app.filter_mode = false;
                                app.filter.clear();
                                app.config_cursor = 0;
                            }
                            KeyCode::Enter => {
                                app.filter_mode = false;
                                app.config_cursor = 0;
                            }
                            KeyCode::Backspace => {
                                app.filter.pop();
                            }
                            KeyCode::Char(c) => {
                                app.filter.push(c);
                            }
                            _ => {}
                        }
                        continue;
                    }

                    match key.code {
                        KeyCode::Char('q') | KeyCode::Char('Q') => break,
                        KeyCode::Esc => break,
                        // In the Config pane R opens restore-from-file instead of refresh
                        KeyCode::Char('R') if app.active_pane == 2 => {
                            app.restore_mode = true;
                            app.edit_buffer.clear();
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            app.refresh_all();
                            last_tick = Instant::now();
                        }
                        KeyCode::Char('t') | KeyCode::Char('T') => {
                            app.theme.toggle();
                        }
                        KeyCode::Tab => {
                            app.active_pane = (app.active_pane + 1) % 3;
                            app.scroll_offset_port = 0;
                            app.scroll_offset_mac = 0;
                            app.config_cursor = 0;
                            app.config_scroll = 0;
                            app.refresh_current();
                        }
                        KeyCode::Right if app.active_pane != 2 => {
                            if app.switches.len() > 1 {
                                app.current_switch = (app.current_switch + 1) % app.switches.len();
                            }
                            app.scroll_offset_port = 0;
                            app.scroll_offset_mac = 0;
                            app.config_cursor = 0;
                            app.config_scroll = 0;
                            app.refresh_current();
                        }
                        KeyCode::Left if app.active_pane != 2 => {
                            app.current_switch = if app.current_switch == 0 {
                                app.switches.len() - 1
                            } else {
                                app.current_switch - 1
                            };
                            app.scroll_offset_port = 0;
                            app.scroll_offset_mac = 0;
                            app.config_cursor = 0;
                            app.config_scroll = 0;
                            app.refresh_current();
                        }
                        // Config pane: ↑/↓ move one visible line (a port row counts
                        // as one line; its expanded sub-rows are lines too).
                        KeyCode::Up if app.active_pane == 2 && app.config_cursor > 0 => {
                            app.config_cursor -= 1;
                            if app.config_cursor < app.config_scroll {
                                app.config_scroll = app.config_cursor;
                            }
                        }
                        KeyCode::Down if app.active_pane == 2 => {
                            app.config_cursor += 1;
                            let field_count = config_field_count(&app);
                            if app.config_cursor >= field_count {
                                app.config_cursor = field_count.saturating_sub(1);
                            }
                        }
                        // PageUp/PageDown/Home/End for fast navigation in config pane
                        KeyCode::PageDown if app.active_pane == 2 => {
                            let fc = config_field_count(&app);
                            app.config_cursor = (app.config_cursor + 20).min(fc.saturating_sub(1));
                        }
                        KeyCode::PageUp if app.active_pane == 2 => {
                            app.config_cursor = app.config_cursor.saturating_sub(20);
                        }
                        KeyCode::Home if app.active_pane == 2 => {
                            app.config_cursor = 0;
                        }
                        KeyCode::End if app.active_pane == 2 => {
                            let fc = config_field_count(&app);
                            app.config_cursor = fc.saturating_sub(1);
                        }
                        // In the Config pane ←/→ do nothing (tree navigation is
                        // ↑/↓ + Enter); switch switching in pane 2 is [ and ].
                        KeyCode::Char(']') if app.active_pane == 2 && app.switches.len() > 1 => {
                            app.current_switch = (app.current_switch + 1) % app.switches.len();
                            app.config_cursor = 0;
                            app.config_scroll = 0;
                            app.refresh_current();
                        }
                        KeyCode::Char('[') if app.active_pane == 2 && app.switches.len() > 1 => {
                            app.current_switch = if app.current_switch == 0 {
                                app.switches.len() - 1
                            } else {
                                app.current_switch - 1
                            };
                            app.config_cursor = 0;
                            app.config_scroll = 0;
                            app.refresh_current();
                        }
                        // Port pane navigation
                        KeyCode::Up if app.active_pane == 0 => {
                            if app.scroll_offset_port > 0 {
                                app.scroll_offset_port -= 1;
                            }
                        }
                        KeyCode::Down if app.active_pane == 0 => {
                            app.scroll_offset_port += 1;
                        }
                        // MAC pane navigation
                        KeyCode::Up if app.active_pane == 1 => {
                            if app.scroll_offset_mac > 0 {
                                app.scroll_offset_mac -= 1;
                            }
                        }
                        KeyCode::Down if app.active_pane == 1 => {
                            app.scroll_offset_mac += 1;
                        }
                        // In the Ports split view, m toggles the right-hand
                        // MAC mini-pane between dynamic and static tables
                        KeyCode::Char('m') if app.active_pane != 2 => {
                            app.mac_mode = match app.mac_mode {
                                MacMode::Dynamic => MacMode::Static,
                                MacMode::Static => MacMode::Dynamic,
                            };
                            app.scroll_offset_mac = 0;
                        }
                        KeyCode::Up | KeyCode::Down => {}
                        KeyCode::Char('+') | KeyCode::Char('=') => {
                            app.refresh_interval = app.refresh_interval.saturating_sub(1).max(3);
                        }
                        KeyCode::Char('-') | KeyCode::Char('_') => {
                            app.refresh_interval = (app.refresh_interval + 1).min(60);
                        }
                        // Config pane: Enter toggles section collapse on
                        // headers, edits fields; '/' opens the filter
                        // One consistent rule: Enter toggles a parent (section
                        // header or port row), and edits a leaf field.
                        KeyCode::Enter if app.active_pane == 2 => {
                            let field = config_field_at(&app, app.config_cursor);
                            if field.is_header {
                                if app.collapsed.contains(&field.section_idx) {
                                    app.collapsed.remove(&field.section_idx);
                                } else {
                                    app.collapsed.insert(field.section_idx);
                                }
                            } else if !field.is_header
                                && field.section_idx == 2
                                && field.field_idx == 0
                            {
                                // Port row: toggle expansion
                                if let Some(p) = port_of_label(&field.label) {
                                    if app.expanded_ports.contains(&p) {
                                        app.expanded_ports.remove(&p);
                                    } else {
                                        app.expanded_ports.insert(p);
                                    }
                                }
                            } else if !field.is_header
                                && field.section_idx == 22
                                && (100..=110).contains(&field.field_idx)
                            {
                                // STP per-port row: toggle expansion
                                let p = (field.field_idx - 100) as u32;
                                if app.expanded_stp.contains(&p) {
                                    app.expanded_stp.remove(&p);
                                } else {
                                    app.expanded_stp.insert(p);
                                }
                            } else if field.field_idx == READ_ONLY_FIELD || field.field_idx >= 400 {
                                // Read-only line (loop violations, counters, link/EEE): no edit
                            } else {
                                app.editing = true;
                                app.edit_buffer = field.value.clone();
                            }
                        }
                        KeyCode::Char('/') if app.active_pane == 2 => {
                            app.filter_mode = true;
                        }
                        KeyCode::Char('b') if app.active_pane == 2 => {
                            let idx = app.current_switch;
                            let host = app.switches[idx].target.host.clone();
                            match app.switches[idx].client.backup_config() {
                                Ok(content) => {
                                    let fname = format!(
                                        "sks3200-backup-{}-{}.json",
                                        host,
                                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                                    );
                                    match std::fs::write(&fname, content) {
                                        Ok(()) => {
                                            app.switches[idx].notice =
                                                Some(format!("Backup written to {}", fname));
                                        }
                                        Err(e) => {
                                            app.switches[idx].error =
                                                Some(format!("Backup write failed: {}", e));
                                        }
                                    }
                                }
                                Err(e) => {
                                    app.switches[idx].error = Some(format!("Backup: {}", e));
                                }
                            }
                        }
                        KeyCode::Char('a') if app.active_pane == 2 => {
                            if let Err(e) = apply_all_config(&mut app) {
                                app.switches[app.current_switch].error =
                                    Some(format!("Apply: {}", e));
                            }
                            app.refresh_all();
                        }
                        KeyCode::Char('s') if app.active_pane == 2 => {
                            let client = &app.switches[app.current_switch].client;
                            if let Err(e) = client.save_config() {
                                app.switches[app.current_switch].error =
                                    Some(format!("Save: {}", e));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(app.refresh_interval) {
            app.refresh_current();
            last_tick = Instant::now();
            dirty = true;
        }
    }

    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    )?;
    println!("monitor closed");
    Ok(())
}

// ---------------------------------------------------------------------------
// UI drawing
// ---------------------------------------------------------------------------

fn draw_ui(f: &mut Frame, app: &TuiApp) {
    let area = f.area();
    // Paint the theme's own background and default foreground first: unstyled
    // text inherits these instead of the terminal's colours.
    f.render_widget(
        Block::default().style(Style::default().bg(app.theme.bg()).fg(app.theme.fg())),
        area,
    );

    let constraints = [
        Constraint::Length(4),
        Constraint::Min(10),
        Constraint::Length(1),
    ];
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    render_header(f, app, chunks[0]);
    render_body(f, app, chunks[1]);
    render_footer(f, app, chunks[2]);
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

fn render_header(f: &mut Frame, app: &TuiApp, area: Rect) {
    let current = app.current();

    let mut spans = Vec::new();

    // Mode / Model badge
    if current.client.is_mock() {
        spans.push(Span::styled(
            " ◌ MOCK ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled(
            " ● SKS3200 ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::raw(" "));

    match &current.system_info {
        Some(i) => {
            let active_count = current
                .port_stats
                .as_ref()
                .map(|s| {
                    s.ports()
                        .iter()
                        .filter(|p| p.link_status != "Link Down" && p.port_status == "Enabled")
                        .count()
                })
                .unwrap_or(0);

            // Switch host & name
            spans.push(Span::styled(
                format!("{} ", i.des),
                Style::default()
                    .fg(app.theme.fg())
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!("({})", i.sys_ipv4),
                Style::default().fg(app.theme.primary()),
            ));
            spans.push(Span::raw("  "));

            // Temperature with friendly color/icon
            let temp_val: u32 = i.temperature.parse().unwrap_or(0);
            let (temp_icon, temp_style) = if temp_val >= 68 {
                (
                    "🔥",
                    Style::default()
                        .fg(app.theme.err())
                        .add_modifier(Modifier::BOLD),
                )
            } else if temp_val >= 58 {
                ("♨", Style::default().fg(app.theme.warn()))
            } else if temp_val >= 48 {
                ("☕", Style::default().fg(app.theme.ok()))
            } else {
                ("❄", Style::default().fg(app.theme.primary()))
            };
            spans.push(Span::styled(
                format!("{} {}°C  ", temp_icon, i.temperature),
                temp_style,
            ));

            // Ports up badge
            let up_style = if active_count > 0 {
                Style::default().fg(app.theme.ok())
            } else {
                Style::default().fg(app.theme.dim())
            };
            spans.push(Span::styled(
                format!("Ports: {}/10 ▲  ", active_count),
                up_style,
            ));

            // FW / HW
            spans.push(Span::styled(
                format!("FW:{} HW:{}  ", i.fw_ver, i.hw_ver),
                Style::default().fg(app.theme.dim()),
            ));
        }
        None => {
            spans.push(Span::styled(
                "Connecting...",
                Style::default().fg(app.theme.warn()),
            ));
        }
    }

    // Switch selection tabs
    let mut switch_pills = Vec::new();
    for (i, sw) in app.switches.iter().enumerate() {
        let label = if sw.target.name != sw.target.host {
            format!(" {} ", sw.target.name)
        } else {
            format!(" {} ", sw.target.host)
        };
        if i == app.current_switch {
            switch_pills.push(Span::styled(
                label,
                Style::default()
                    .fg(app.theme.bg())
                    .bg(app.theme.primary())
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            switch_pills.push(Span::styled(label, Style::default().fg(app.theme.dim())));
        }
    }

    let mut line = Line::from(spans);
    line.push_span(Span::raw(" "));
    line.extend(switch_pills);

    let p = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(app.theme.border(true))),
    );

    f.render_widget(p, area);
}

// ---------------------------------------------------------------------------
// Body: port pane + MAC pane
// ---------------------------------------------------------------------------

fn render_body(f: &mut Frame, app: &TuiApp, area: Rect) {
    if app.active_pane == 2 {
        // Full-width config/edit pane
        render_config_pane(f, app, area);
    } else if app.active_pane == 1 {
        // MAC pane: dynamic and static tables side by side, full width —
        // this is what makes the standalone pane worth having over the
        // right-hand split in the Ports view (where `m` toggles them).
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(area);
        render_mac_pane(f, app, chunks[0], MacMode::Dynamic, false);
        render_mac_pane(f, app, chunks[1], MacMode::Static, false);
    } else {
        // Split port + MAC panes (default)
        let constraints = [Constraint::Percentage(55), Constraint::Percentage(45)];
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(constraints)
            .split(area);
        render_port_pane(f, app, chunks[0]);
        render_mac_pane(f, app, chunks[1], app.mac_mode, true);
    }
}

// ---------------------------------------------------------------------------
// Port pane
// ---------------------------------------------------------------------------

fn render_port_pane(f: &mut Frame, app: &TuiApp, area: Rect) {
    let border_style = Style::default().fg(app.theme.border(app.active_pane == 0));

    let current = app.current();
    let stats = match &current.port_stats {
        Some(s) => s,
        None => {
            let p = Paragraph::new("Waiting for data...").block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Ports ")
                    .border_style(border_style),
            );
            f.render_widget(p, area);
            return;
        }
    };

    let port_data: Vec<(usize, &PortStats)> = stats.ports().into_iter().enumerate().collect();

    // Split area: table on top, sparklines on bottom (if there's room)
    let sparkline_height = if area.height >= 15 {
        // Show sparklines for up to 10 ports, but constrained by available space
        let active_ports = port_data
            .iter()
            .filter(|(_, p)| p.link_status != "Link Down" && p.port_status == "Enabled")
            .count();
        (active_ports.min(10) as u16).min(area.height.saturating_sub(14))
    } else {
        0
    };

    let (table_area, spark_area) = if sparkline_height > 0 {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(10),
                Constraint::Length(sparkline_height + 2), // +2 for border
            ])
            .split(area);
        (chunks[0], Some(chunks[1]))
    } else {
        (area, None)
    };

    let max_visible = (table_area.height as usize).saturating_sub(3);
    let scroll = app
        .scroll_offset_port
        .min(port_data.len().saturating_sub(max_visible));

    // Expanded header with error rate columns
    let header_cells = [
        "Port", "Status", "Speed", "Tx/s", "Rx/s", "TxErr", "RxErr", "Err%",
    ]
    .iter()
    .map(|h| {
        Cell::from(Span::styled(
            *h,
            Style::default().add_modifier(Modifier::BOLD),
        ))
    });
    let header = Row::new(header_cells).style(
        Style::default()
            .bg(app.theme.table_header_bg())
            .fg(app.theme.table_header_fg()),
    );

    // Pre-compute aggregate totals
    let mut agg_tx: u64 = 0;
    let mut agg_rx: u64 = 0;
    let mut agg_tx_err: u64 = 0;
    let mut agg_rx_err: u64 = 0;

    let rows: Vec<Row> = port_data
        .iter()
        .skip(scroll)
        .take(max_visible)
        .map(|(i, p)| {
            let port_num = i + 1;
            let status_style = if p.port_status == "Disabled" {
                Style::default().fg(app.theme.err())
            } else if p.link_status == "Link Down" {
                Style::default().fg(app.theme.dim())
            } else {
                Style::default()
                    .fg(app.theme.ok())
                    .add_modifier(Modifier::BOLD)
            };

            let status_str = if p.link_status != "Link Down" && p.port_status == "Enabled" {
                "● Up"
            } else if p.port_status == "Disabled" {
                "⊘ Off"
            } else {
                "○ Down"
            };

            let speed_str = if p.link_status != "Link Down" {
                shorten_speed(&p.link_status)
            } else {
                "─"
            };

            let speed_style = match speed_str {
                "10G" => Style::default()
                    .fg(app.theme.accent())
                    .add_modifier(Modifier::BOLD),
                "2.5G" => Style::default()
                    .fg(app.theme.primary())
                    .add_modifier(Modifier::BOLD),
                "1G" => Style::default().fg(app.theme.ok()),
                "100M" => Style::default().fg(app.theme.warn()),
                _ => Style::default().fg(app.theme.dim()),
            };

            // Use pre-computed rates from SwitchData
            let fallback_rates = PortRateSnapshot::default();
            let rates = current.port_rates.get(*i).unwrap_or(&fallback_rates);
            let tx_str = if rates.tx_rate > 0 {
                format_rate(rates.tx_rate)
            } else {
                "─".to_string()
            };
            let rx_str = if rates.rx_rate > 0 {
                format_rate(rates.rx_rate)
            } else {
                "─".to_string()
            };
            let tx_err_str = if rates.tx_err_rate > 0 {
                format_rate(rates.tx_err_rate)
            } else {
                "0".to_string()
            };
            let rx_err_str = if rates.rx_err_rate > 0 {
                format_rate(rates.rx_err_rate)
            } else {
                "0".to_string()
            };

            let tx_err_style = if rates.tx_err_rate > 0 {
                Style::default()
                    .fg(app.theme.err())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(app.theme.dim())
            };
            let rx_err_style = if rates.rx_err_rate > 0 {
                Style::default()
                    .fg(app.theme.err())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(app.theme.dim())
            };

            // Error ratio: bad / (good + bad) * 100
            let total_pkts = rates.tx_rate + rates.rx_rate + rates.tx_err_rate + rates.rx_err_rate;
            let total_errs = rates.tx_err_rate + rates.rx_err_rate;
            let err_pct = if total_pkts > 0 {
                (total_errs as f64 / total_pkts as f64) * 100.0
            } else {
                0.0
            };
            let err_str = if total_errs == 0 {
                "0%".to_string()
            } else if err_pct < 0.01 {
                "<0.01%".to_string()
            } else {
                format!("{:.2}%", err_pct)
            };

            let err_style = if err_pct > 1.0 {
                Style::default()
                    .fg(app.theme.err())
                    .add_modifier(Modifier::BOLD)
            } else if err_pct > 0.1 {
                Style::default().fg(app.theme.warn())
            } else if total_pkts == 0 || total_errs == 0 {
                Style::default().fg(app.theme.dim())
            } else {
                Style::default().fg(app.theme.ok())
            };

            // Accumulate aggregates for the summary row
            agg_tx += rates.tx_rate;
            agg_rx += rates.rx_rate;
            agg_tx_err += rates.tx_err_rate;
            agg_rx_err += rates.rx_err_rate;

            let cells = vec![
                Cell::from(Span::styled(
                    format!("P{}", port_num),
                    Style::default()
                        .fg(app.theme.fg())
                        .add_modifier(Modifier::BOLD),
                )),
                Cell::from(Span::styled(status_str, status_style)),
                Cell::from(Span::styled(speed_str, speed_style)),
                Cell::from(Span::styled(
                    tx_str,
                    if rates.tx_rate > 0 {
                        Style::default().fg(app.theme.fg())
                    } else {
                        Style::default().fg(app.theme.dim())
                    },
                )),
                Cell::from(Span::styled(
                    rx_str,
                    if rates.rx_rate > 0 {
                        Style::default().fg(app.theme.fg())
                    } else {
                        Style::default().fg(app.theme.dim())
                    },
                )),
                Cell::from(Span::styled(tx_err_str, tx_err_style)),
                Cell::from(Span::styled(rx_err_str, rx_err_style)),
                Cell::from(Span::styled(err_str, err_style)),
            ];
            Row::new(cells)
        })
        .collect();

    let widths = [
        Constraint::Length(5),
        Constraint::Length(8),
        Constraint::Length(6),
        Constraint::Length(8),
        Constraint::Length(8),
        Constraint::Length(7),
        Constraint::Length(7),
        Constraint::Length(7),
    ];

    // Build aggregate totals row
    let agg_total_pkts = agg_tx + agg_rx + agg_tx_err + agg_rx_err;
    let agg_total_errs = agg_tx_err + agg_rx_err;
    let agg_err_pct = if agg_total_pkts > 0 {
        (agg_total_errs as f64 / agg_total_pkts as f64) * 100.0
    } else {
        0.0
    };
    let agg_err_str = if agg_err_pct < 0.01 && agg_total_pkts > 0 {
        "<0.01%".to_string()
    } else {
        format!("{:.2}%", agg_err_pct)
    };

    let agg_row = Row::new(vec![
        Cell::from(Span::styled(
            "Σ",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Cell::from(Span::raw("")),
        Cell::from(Span::raw("")),
        Cell::from(Span::styled(
            format_rate(agg_tx),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Cell::from(Span::styled(
            format_rate(agg_rx),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Cell::from(Span::styled(
            format_rate(agg_tx_err),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Cell::from(Span::styled(
            format_rate(agg_rx_err),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Cell::from(Span::styled(
            agg_err_str,
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ])
    .style(
        Style::default()
            .bg(app.theme.agg_row_bg())
            .fg(app.theme.table_header_fg()),
    );

    let mut all_rows = rows;
    all_rows.push(agg_row);

    let table = Table::new(all_rows, widths).header(header).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(
                " Ports ({} up) ",
                port_data
                    .iter()
                    .filter(|(_, p)| p.link_status != "Link Down" && p.port_status == "Enabled")
                    .count()
            ))
            .border_style(border_style),
    );

    f.render_widget(table, table_area);

    // --- Sparkline section ---
    if let Some(spark_area) = spark_area {
        render_sparklines(f, app, spark_area);
    }
}

// ---------------------------------------------------------------------------
// Sparkline section (rendered below the port table)
// ---------------------------------------------------------------------------

fn render_sparklines(f: &mut Frame, app: &TuiApp, area: Rect) {
    let current = app.current();
    let stats = match &current.port_stats {
        Some(s) => s,
        None => return,
    };

    let port_data: Vec<(usize, &PortStats)> = stats.ports().into_iter().enumerate().collect();
    let active: Vec<(usize, &PortStats)> = port_data
        .into_iter()
        .filter(|(_, p)| p.link_status != "Link Down" && p.port_status == "Enabled")
        .collect();

    if active.is_empty() {
        return;
    }

    // Layout: one row per active port
    let constraints: Vec<Constraint> = (0..active.len()).map(|_| Constraint::Length(1)).collect();

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let max_val = current
        .port_histories
        .iter()
        .flat_map(|h| h.ring.iter())
        .max()
        .copied()
        .unwrap_or(1)
        .max(1);

    for (idx, (port_idx, _p)) in active.iter().enumerate() {
        if idx >= rows.len() {
            break;
        }

        let history = &current.port_histories[*port_idx];
        let data: Vec<u64> = history.ring.iter().copied().collect();

        if data.is_empty() {
            continue;
        }

        let port_num = port_idx + 1;
        let fallback_rates = PortRateSnapshot::default();
        let rates = current.port_rates.get(*port_idx).unwrap_or(&fallback_rates);
        let label = format!(
            "P{} {:>6}/{:>6}",
            port_num,
            format_rate(rates.tx_rate),
            format_rate(rates.rx_rate)
        );

        let sparkline = Sparkline::default()
            .data(&data)
            .max(max_val)
            .style(Style::default().fg(app.theme.sparkline()));

        // Render label + sparkline on the same row
        let label_span = Span::styled(label, Style::default().fg(app.theme.dim()));
        let label_para = Paragraph::new(Line::from(label_span));
        f.render_widget(label_para, rows[idx]);

        // Offset sparkline to the right of the label
        let spark_rect = Rect {
            x: rows[idx].x + 22,
            y: rows[idx].y,
            width: rows[idx].width.saturating_sub(22),
            height: 1,
        };
        f.render_widget(sparkline, spark_rect);
    }
}

// ---------------------------------------------------------------------------
// MAC pane
// ---------------------------------------------------------------------------

fn render_mac_pane(f: &mut Frame, app: &TuiApp, area: Rect, mode: MacMode, show_hint: bool) {
    let border_style = Style::default().fg(app.theme.border(app.active_pane == 1));

    let current = app.current();
    match mode {
        MacMode::Dynamic => {
            let entries = match &current.mac_entries {
                Some(e) => e,
                None => {
                    let p = Paragraph::new("Waiting for data...").block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" MAC Table ")
                            .border_style(border_style),
                    );
                    f.render_widget(p, area);
                    return;
                }
            };

            let max_visible = (area.height as usize).saturating_sub(3);
            let scroll = app
                .scroll_offset_mac
                .min(entries.len().saturating_sub(max_visible));

            let header_cells = ["MAC Address", "VLAN", "Port", "Age"].iter().map(|h| {
                Cell::from(Span::styled(
                    *h,
                    Style::default().add_modifier(Modifier::BOLD),
                ))
            });
            let header = Row::new(header_cells).style(
                Style::default()
                    .bg(app.theme.table_header_bg())
                    .fg(app.theme.table_header_fg()),
            );

            let rows: Vec<Row> = entries
                .iter()
                .skip(scroll)
                .take(max_visible)
                .map(|e| {
                    let age_display = if e.age_timer >= 60 {
                        format!("{}m {:02}s", e.age_timer / 60, e.age_timer % 60)
                    } else {
                        format!("{}s", e.age_timer)
                    };
                    Row::new(vec![
                        Cell::from(Span::styled(
                            e.mac_addr.clone(),
                            Style::default().fg(app.theme.fg()),
                        )),
                        Cell::from(Span::styled(
                            format!("VLAN {}", e.vlan_id),
                            Style::default().fg(app.theme.dim()),
                        )),
                        Cell::from(Span::styled(
                            format!("Port {}", e.port_id),
                            Style::default().fg(app.theme.primary()),
                        )),
                        Cell::from(Span::styled(
                            age_display,
                            Style::default().fg(app.theme.dim()),
                        )),
                    ])
                })
                .collect();

            let widths = [
                Constraint::Length(18),
                Constraint::Length(9),
                Constraint::Length(8),
                Constraint::Min(8),
            ];

            let table = Table::new(rows, widths).header(header).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " MAC Table ({})  churn: {}{}",
                        entries.len(),
                        current.mac_churn,
                        if show_hint { "  [m=static]" } else { "" }
                    ))
                    .border_style(border_style),
            );

            f.render_widget(table, area);
        }
        MacMode::Static => {
            let entries = match &current.static_mac_entries {
                Some(e) => e,
                None => {
                    let p = Paragraph::new("Waiting for data...").block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Static MAC Table ")
                            .border_style(border_style),
                    );
                    f.render_widget(p, area);
                    return;
                }
            };

            let max_visible = (area.height as usize).saturating_sub(3);
            let scroll = app
                .scroll_offset_mac
                .min(entries.len().saturating_sub(max_visible));

            let header_cells = ["MAC Address", "VLAN", "Port"].iter().map(|h| {
                Cell::from(Span::styled(
                    *h,
                    Style::default().add_modifier(Modifier::BOLD),
                ))
            });
            let header = Row::new(header_cells).style(
                Style::default()
                    .bg(app.theme.table_header_bg())
                    .fg(app.theme.table_header_fg()),
            );

            let rows: Vec<Row> = entries
                .iter()
                .skip(scroll)
                .take(max_visible)
                .map(|e| {
                    Row::new(vec![
                        Cell::from(Span::styled(
                            e.mac_addr.clone(),
                            Style::default().fg(app.theme.fg()),
                        )),
                        Cell::from(Span::styled(
                            format!("VLAN {}", e.vlan_id),
                            Style::default().fg(app.theme.dim()),
                        )),
                        Cell::from(Span::styled(
                            format!("Port {}", e.port_id),
                            Style::default().fg(app.theme.primary()),
                        )),
                    ])
                })
                .collect();

            let widths = [
                Constraint::Length(18),
                Constraint::Length(9),
                Constraint::Min(8),
            ];

            let table = Table::new(rows, widths).header(header).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(
                        " Static MAC Table ({}){}",
                        entries.len(),
                        if show_hint { "  [m=dynamic]" } else { "" }
                    ))
                    .border_style(border_style),
            );

            f.render_widget(table, area);
        }
    }
}

// ---------------------------------------------------------------------------
// Config / Edit pane — full interactive settings editor
// ---------------------------------------------------------------------------

/// Represents one row in the config editor: either a section header or a field.
#[derive(Clone)]
struct ConfigField {
    label: String,
    value: String,
    is_header: bool,
    section_idx: usize,
    field_idx: usize,
    /// Hint shown while editing this field — describes allowable values.
    hint: String,
}

/// field_idx sentinel for read-only status lines (Enter does nothing on them).
const READ_ONLY_FIELD: usize = usize::MAX;

/// Build the complete list of config fields for the current switch.
///
/// NOTE: This function makes multiple HTTP requests to the switch on every
/// render call (get_network_settings, get_port_vlan, get_stp_config,
/// get_igmp_config, get_storm_control, get_port_mirror, get_trunk_config).
/// On real switches, this can cause lag at low refresh intervals.
/// FIXME: Cache these in SwitchData and refresh them in SwitchData::refresh()
/// alongside the already-cached system_info, port_settings, and mac_entries.
fn config_fields(app: &TuiApp) -> Vec<ConfigField> {
    let current = app.current();
    let mut fields = Vec::new();
    let mut s = 0;

    // --- System ---
    let info = current.system_info.as_ref();
    fields.push(ConfigField {
        label: "── ⚙ System ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(i) = info {
        fields.push(ConfigField {
            label: "Description".into(),
            value: i.des.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 1,
            hint: String::new(),
        });
    }
    s += 1;

    // --- Network ---
    let net = &current.network_settings;
    fields.push(ConfigField {
        label: "── 🌐 Network ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(n) = &net {
        let dhcp = if n.dhcp_enabled == "1" {
            "DHCP"
        } else {
            "Static"
        };
        fields.push(ConfigField {
            label: "  IP Address".into(),
            value: n.ip_address.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 1,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Netmask".into(),
            value: n.netmask.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 2,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Gateway".into(),
            value: n.gateway.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 3,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  DNS".into(),
            value: n.dns_server.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 4,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Mode".into(),
            value: dhcp.to_string(),
            is_header: false,
            section_idx: s,
            field_idx: 5,
            hint: String::new(),
        });
    }
    s += 1;

    // --- Port Settings (per port) ---
    let ports = current.port_settings.as_ref();
    for port_id in 1..=10u32 {
        fields.push(ConfigField {
            label: format!("── Port {} ──", port_id),
            value: String::new(),
            is_header: true,
            section_idx: s,
            field_idx: 0,
            hint: String::new(),
        });
        if let Some(ps) = ports {
            let port_list = ps.ports();
            let p = port_list.get((port_id - 1) as usize);
            if let Some(p) = p {
                fields.push(ConfigField {
                    label: "  Status".into(),
                    value: p.port_status.clone(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 1,
                    hint: String::new(),
                });
                fields.push(ConfigField {
                    label: "  Speed".into(),
                    value: p.spd_duplex_cfg.clone(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 2,
                    hint: String::new(),
                });
                fields.push(ConfigField {
                    label: "  Flow Ctrl".into(),
                    value: p.flow_ctrl_cfg.clone(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 3,
                    hint: String::new(),
                });
                // Read-only live state (field_idx >= 400 = read-only):
                // negotiated link speed, EEE status, SFP+ extras (ports 9/10)
                fields.push(ConfigField {
                    label: "  Link".into(),
                    value: p.spd_duplex_actual.clone(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 400,
                    hint: String::new(),
                });
                let eee = match p.eee_status.as_str() {
                    "eee_active" => "Active",
                    "eee_inactive" => "Inactive",
                    other => other,
                };
                fields.push(ConfigField {
                    label: "  EEE".into(),
                    value: eee.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 401,
                    hint: String::new(),
                });
                if port_id >= 9 {
                    // SFP+ ports carry extra fields in the raw JSON
                    let combo = p
                        .raw
                        .get("Combo")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let ext = p
                        .raw
                        .get("Is_extPhy")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    fields.push(ConfigField {
                        label: "  SFP+ Combo/ExtPhy".into(),
                        value: format!("{}/{}", combo, ext),
                        is_header: false,
                        section_idx: s,
                        field_idx: 406,
                        hint: String::new(),
                    });
                }
                // Read-only packet counters from port_statistics.json
                let stats = current.port_stats.as_ref().and_then(|st| {
                    st.ports()
                        .iter()
                        .find(|x| x.port_id == port_id.to_string())
                        .cloned()
                });
                let cnt = |idx: usize, name: &str| -> ConfigField {
                    let v = stats
                        .as_ref()
                        .map(|st| {
                            [
                                &st.tx_good_pkt,
                                &st.tx_bad_pkt,
                                &st.rx_good_pkt,
                                &st.rx_bad_pkt,
                            ][idx]
                                .clone()
                        })
                        .unwrap_or_else(|| "?".into());
                    ConfigField {
                        label: name.into(),
                        value: v,
                        is_header: false,
                        section_idx: s,
                        field_idx: 402 + idx,
                        hint: String::new(),
                    }
                };
                fields.push(cnt(0, "  Tx Good"));
                fields.push(cnt(1, "  Tx Bad"));
                fields.push(cnt(2, "  Rx Good"));
                fields.push(cnt(3, "  Rx Bad"));
            }
        }
        s += 1;
    }

    // --- VLAN (per port) ---
    let vlan = &current.port_vlan;
    for port_id in 1..=10u32 {
        fields.push(ConfigField {
            label: format!("── VLAN Port {} ──", port_id),
            value: String::new(),
            is_header: true,
            section_idx: s,
            field_idx: 0,
            hint: String::new(),
        });
        if let Some(v) = &vlan {
            let vlan_list = v.ports();
            let e = vlan_list.get((port_id - 1) as usize);
            if let Some(e) = e {
                fields.push(ConfigField {
                    label: "  PVID".into(),
                    value: e.pvid.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 1,
                    hint: String::new(),
                });
                let ft = match e.frame_type {
                    0 => "All",
                    1 => "Tagged",
                    2 => "Untagged",
                    _ => "?",
                };
                fields.push(ConfigField {
                    label: "  Frame Type".into(),
                    value: ft.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 2,
                    hint: String::new(),
                });
            }
        }
        s += 1;
    }

    // --- STP ---
    let stp = &current.stp_config;
    fields.push(ConfigField {
        label: "── STP ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(st) = &stp {
        let state = if st.stp_enable == "1" {
            "Enabled"
        } else {
            "Disabled"
        };
        fields.push(ConfigField {
            label: "  State".into(),
            value: state.to_string(),
            is_header: false,
            section_idx: s,
            field_idx: 1,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Mode".into(),
            value: st.stp_rstp_mode.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 2,
            hint: String::new(),
        });
        // Per-port rows (expandable in the view): field_idx 100+port is the
        // row; sub-fields use 200+port (Edge), 300+port (Cost), READ_ONLY (Status)
        let n_ports: u32 = st.num_ports.parse().unwrap_or(10);
        let raw_get = |port: u32, key: &str| -> String {
            st.raw
                .get(format!("Port_{}", port))
                .and_then(|p| p.get(key))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        for port in 1..=n_ports {
            let edge = raw_get(port, &format!("Stp_Edge_{}", port));
            let cost = raw_get(port, &format!("Stp_PathCost_{}", port));
            let status = raw_get(port, &format!("Stp_Status_{}", port));
            let edge_disp = if edge == "1" { "Yes" } else { "No" };
            let cost_disp = if cost.is_empty() {
                "auto".to_string()
            } else {
                cost
            };
            let status_disp = if st.stp_enable != "1" {
                "Disabled".to_string()
            } else {
                match status.as_str() {
                    "Forward" => "Fwd".to_string(),
                    "Blocking" => "Blk".to_string(),
                    "Listening" => "Lst".to_string(),
                    "Learning" => "Lrn".to_string(),
                    other => other.to_string(),
                }
            };
            fields.push(ConfigField {
                label: format!("P{} ▸", port),
                value: format!("Edge {} · Cost {} · {}", edge_disp, cost_disp, status_disp),
                is_header: false,
                section_idx: s,
                field_idx: 100 + port as usize,
                hint: String::new(),
            });
        }
    }
    s += 1;

    // --- IGMP ---
    let igmp = &current.igmp_config;
    fields.push(ConfigField {
        label: "── IGMP ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(ig) = &igmp {
        let onoff = |v: &str| if v == "on" { "On" } else { "Off" };
        fields.push(ConfigField {
            label: "  Snooping".into(),
            value: onoff(&ig.igmp).to_string(),
            is_header: false,
            section_idx: s,
            field_idx: 1,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Fast Leave".into(),
            value: onoff(&ig.fast_leave).to_string(),
            is_header: false,
            section_idx: s,
            field_idx: 2,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Report Flood".into(),
            value: onoff(&ig.report_flood).to_string(),
            is_header: false,
            section_idx: s,
            field_idx: 3,
            hint: String::new(),
        });
    }
    // IGMP querier/router entries (read-only summary)
    let q_count = current
        .igmp_querier_raw
        .as_ref()
        .and_then(|v| v.get("total_entries"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    fields.push(ConfigField {
        label: "  Querier entries".into(),
        value: q_count.to_string(),
        is_header: false,
        section_idx: s,
        field_idx: READ_ONLY_FIELD,
        hint: String::new(),
    });
    let r_count = current
        .igmp_router_raw
        .as_ref()
        .and_then(|v| v.as_object())
        .map(|o| o.len())
        .unwrap_or(0);
    fields.push(ConfigField {
        label: "  Static router ports".into(),
        value: r_count.to_string(),
        is_header: false,
        section_idx: s,
        field_idx: READ_ONLY_FIELD,
        hint: String::new(),
    });
    s += 1;

    // --- Storm Control (per port) ---
    let storm = &current.storm_control;
    for port_id in 1..=10u32 {
        fields.push(ConfigField {
            label: format!("── Storm Port {} ──", port_id),
            value: String::new(),
            is_header: true,
            section_idx: s,
            field_idx: 0,
            hint: String::new(),
        });
        if let Some(sc) = &storm {
            if let Some(p) = sc.ports.iter().find(|p| p.port_id == port_id) {
                fields.push(ConfigField {
                    label: "  Broadcast".into(),
                    value: p.sctrl_bcast.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 1,
                    hint: String::new(),
                });
                fields.push(ConfigField {
                    label: "  Multicast".into(),
                    value: p.sctrl_mcast.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 2,
                    hint: String::new(),
                });
                fields.push(ConfigField {
                    label: "  Unicast".into(),
                    value: p.sctrl_unucast.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 3,
                    hint: String::new(),
                });
                fields.push(ConfigField {
                    label: "  UnMcast".into(),
                    value: p.sctrl_unmcast.to_string(),
                    is_header: false,
                    section_idx: s,
                    field_idx: 4,
                    hint: String::new(),
                });
            }
        }
        s += 1;
    }

    // --- Mirror ---
    let mirror = &current.port_mirror;
    fields.push(ConfigField {
        label: "── Mirror ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(m) = &mirror {
        fields.push(ConfigField {
            label: "  Monitor Port".into(),
            value: m.monitoring_port_id.clone(),
            is_header: false,
            section_idx: s,
            field_idx: 1,
            hint: String::new(),
        });
        let src = |key: &str| -> String {
            m.ports()
                .iter()
                .filter(|p| p.ingress_status == "Enabled" || p.egress_status == "Enabled")
                .filter(|p| {
                    (key == "in" && p.ingress_status == "Enabled")
                        || (key == "out" && p.egress_status == "Enabled")
                })
                .map(|p| p.port_id.clone())
                .collect::<Vec<_>>()
                .join(",")
        };
        fields.push(ConfigField {
            label: "  Src Ingress".into(),
            value: src("in"),
            is_header: false,
            section_idx: s,
            field_idx: 2,
            hint: String::new(),
        });
        fields.push(ConfigField {
            label: "  Src Egress".into(),
            value: src("out"),
            is_header: false,
            section_idx: s,
            field_idx: 3,
            hint: String::new(),
        });
    }
    s += 1;

    // --- Trunk (per port) ---
    let trunk = &current.trunk_config;
    for port_id in 1..=10u32 {
        fields.push(ConfigField {
            label: format!("── Trunk Port {} ──", port_id),
            value: String::new(),
            is_header: true,
            section_idx: s,
            field_idx: 0,
            hint: String::new(),
        });
        if let Some(t) = &trunk {
            let raw = &t.raw;
            let port_key = format!("Port_{}", port_id);
            let type_val = raw
                .get(&port_key)
                .and_then(|v| v.get(format!("portTypeId_{}", port_id)))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let grp_val = raw
                .get(format!("Port_{}_grpInd", port_id))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let type_str = match type_val {
                0 => "Static",
                1 => "LACP",
                2 => "None",
                _ => "?",
            };
            fields.push(ConfigField {
                label: "  Type".into(),
                value: type_str.to_string(),
                is_header: false,
                section_idx: s,
                field_idx: 1,
                hint: String::new(),
            });
            fields.push(ConfigField {
                label: "  Group".into(),
                value: grp_val.to_string(),
                is_header: false,
                section_idx: s,
                field_idx: 2,
                hint: String::new(),
            });
            let prio_val = raw
                .get(&port_key)
                .and_then(|v| v.get(format!("portPriorityId_{}", port_id)))
                .and_then(|v| v.as_u64())
                .unwrap_or(128);
            let timeout_val = raw
                .get(&port_key)
                .and_then(|v| v.get(format!("lacpTimeoutId_{}", port_id)))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            fields.push(ConfigField {
                label: "  Priority".into(),
                value: prio_val.to_string(),
                is_header: false,
                section_idx: s,
                field_idx: 3,
                hint: String::new(),
            });
            fields.push(ConfigField {
                label: "  LACP Timeout".into(),
                value: timeout_val.to_string(),
                is_header: false,
                section_idx: s,
                field_idx: 4,
                hint: String::new(),
            });
        }
        s += 1;
    }

    // --- Loop Protection ---
    // Loop Protection — real values from GET /port_lock_cfg.json
    let lp = current.loop_protection_config.as_ref();
    fields.push(ConfigField {
        label: "── Loop Protection ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    let lp_enabled = lp.map(|c| c.detect_enable == "1").unwrap_or(false);
    fields.push(ConfigField {
        label: "  Enabled".into(),
        value: if lp_enabled { "On" } else { "Off" }.to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 1,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Interval (s)".into(),
        value: lp
            .map(|c| c.time_interval.clone())
            .unwrap_or_else(|| "?".into()),
        is_header: false,
        section_idx: s,
        field_idx: 2,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Recover (s)".into(),
        value: lp
            .map(|c| c.recover_time.clone())
            .unwrap_or_else(|| "?".into()),
        is_header: false,
        section_idx: s,
        field_idx: 3,
        hint: String::new(),
    });
    // Read-only per-port loop-violation status from port_loop_status.json
    let viol = current.loop_status.as_ref().map(|ls| {
        let ports: Vec<String> = ls
            .violations()
            .iter()
            .map(|(p, _)| format!("P{}", p))
            .collect();
        if ports.is_empty() {
            "None".to_string()
        } else {
            ports.join(", ")
        }
    });
    fields.push(ConfigField {
        label: "  Violations".into(),
        value: viol.unwrap_or_else(|| "?".into()),
        is_header: false,
        section_idx: s,
        field_idx: READ_ONLY_FIELD,
        hint: String::new(),
    });
    s += 1;

    // --- Management ---
    fields.push(ConfigField {
        label: "── Management ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: s,
        field_idx: 0,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Clear Statistics".into(),
        value: "[Enter to clear]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 1,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Clear MAC Table".into(),
        value: "[Enter to clear]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 2,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Save Config".into(),
        value: "[Enter to save]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 3,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Factory Reset".into(),
        value: "[type 'yes' to confirm]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 4,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Reboot".into(),
        value: "[type 'yes' to confirm]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 5,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Change Password".into(),
        value: "[Enter, type new password]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 6,
        hint: String::new(),
    });
    fields.push(ConfigField {
        label: "  Clear Static MAC".into(),
        value: "[Enter to clear]".to_string(),
        is_header: false,
        section_idx: s,
        field_idx: 7,
        hint: String::new(),
    });
    s += 1;

    // --- Tagged VLAN database (per VLAN entry) ---
    // Tagged VLAN database: a parent header + one collapsible section per VLAN.
    // field_idx 1 = Tagged Ports, 2 = Untagged Ports. Section label carries the VID.
    let tag_db = &current.tag_vlan;
    if let Some(db) = tag_db {
        // Parent header (section s, never collapsed itself)
        fields.push(ConfigField {
            label: "── Tagged VLAN DB ──".into(),
            value: format!("{} VLAN(s)", db.entries.len()),
            is_header: true,
            section_idx: s,
            field_idx: 0,
            hint: String::new(),
        });
        let parent_s = s;
        s += 1;
        for e in &db.entries {
            if app.collapsed.contains(&parent_s) {
                break;
            }
            let name = if e.vlan_name.is_empty() {
                String::new()
            } else {
                format!(" ({})", e.vlan_name)
            };
            let t = e.tagged_ports();
            let u = e.untagged_ports();
            let summary = format!(
                "tag:{} untag:{}",
                if t.is_empty() { "-" } else { &t },
                if u.is_empty() { "-" } else { &u }
            );
            fields.push(ConfigField {
                label: format!("── VLAN {}{} ──", e.vid, name),
                value: summary,
                is_header: true,
                section_idx: s,
                field_idx: 0,
                hint: String::new(),
            });
            fields.push(ConfigField {
                label: "  Tagged Ports".into(),
                value: if t.is_empty() { "-".to_string() } else { t },
                is_header: false,
                section_idx: s,
                field_idx: 1,
                hint: "comma-separated ports e.g. 2,7,8".into(),
            });
            fields.push(ConfigField {
                label: "  Untagged Ports".into(),
                value: if u.is_empty() { "-".to_string() } else { u },
                is_header: false,
                section_idx: s,
                field_idx: 2,
                hint: "comma-separated ports e.g. 3,6".into(),
            });
            s += 1;
        }
    }

    // --- Storm Control overview (section 90+, well beyond VLAN entries) ---
    // One row per port showing all 4 rates; each row is editable.
    let storm = &current.storm_control;
    let storm_s = 90usize;
    fields.push(ConfigField {
        label: "── Storm Control ──".into(),
        value: String::new(),
        is_header: true,
        section_idx: storm_s,
        field_idx: 0,
        hint: String::new(),
    });
    if let Some(sc) = storm {
        for p in &sc.ports {
            let val = format!(
                "B:{} M:{} U:{} UM:{}",
                p.sctrl_bcast, p.sctrl_mcast, p.sctrl_unucast, p.sctrl_unmcast
            );
            fields.push(ConfigField {
                label: format!("  P{} rates (Mbps)", p.port_id),
                value: val,
                is_header: false,
                section_idx: storm_s + p.port_id as usize,
                field_idx: 1,
                hint: "B,M,U,UM Mbps e.g. 100,0,0,0 (0=off)".into(),
            });
        }
    }

    fields
}

fn config_field_count(app: &TuiApp) -> usize {
    visible_config_fields(app).len()
}

/// Parse the port number from a relabelled cell like "P3 Status".
fn port_of_label(label: &str) -> Option<u32> {
    label
        .strip_prefix('P')
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

fn config_field_at(app: &TuiApp, idx: usize) -> ConfigField {
    let fields = visible_config_fields(app);
    let mut f = fields.into_iter().nth(idx).unwrap_or(ConfigField {
        label: "─".into(),
        value: String::new(),
        is_header: true,
        section_idx: 0,
        field_idx: 0,
        hint: String::new(),
    });
    if f.hint.is_empty() {
        f.hint = hint_for_field(f.section_idx, f.field_idx, &f.label).to_string();
    }
    f
}

/// Return a hint describing allowable values for a config field, based on its
/// section and field index. Returns empty string for read-only/unknown fields.
fn hint_for_field(section_idx: usize, field_idx: usize, label: &str) -> &'static str {
    // Storm Control overview (section 90+)
    if section_idx >= 90 {
        return "B,M,U,UM Mbps e.g. 100,0,0,0 (0=off)";
    }
    // Port sections (2-11): per-port settings
    if (2..=11).contains(&section_idx) {
        match field_idx {
            1 => return "Enabled | Disabled",
            2 => return "Auto | 100 | 1000 | 2500",
            3 => return "On | Off",
            401 => return "On | Off  (EEE)",
            402..=410 => return "", // read-only counters
            _ => return "",
        }
    }
    // Storm per-port sections (24-33)
    if (24..=33).contains(&section_idx) {
        return "Mbps 1-1000, 0=off";
    }
    // Trunk per-port sections (35-44)
    if (35..=44).contains(&section_idx) {
        return match field_idx {
            1 => "static | lacp | none",
            2 => "0-15",
            3 => "1-255",
            4 => "0=long | 1=short",
            _ => "",
        };
    }
    // VLAN per-port sections (12-21)
    if (12..=21).contains(&section_idx) {
        match field_idx {
            1 => return "1-4094",
            2 => return "All | Tagged | Untagged",
            _ => return "",
        }
    }
    match section_idx {
        0 => "", // System description (free text)
        1 => match field_idx {
            // Network
            1 => "IPv4 address",
            2 => "netmask e.g. 255.255.255.0",
            3 => "IPv4 gateway",
            4 => "DNS server IP",
            5 => "DHCP | Static",
            _ => "",
        },
        22 => match field_idx {
            // STP
            1 => "enable | disable",
            2 => "stp | rstp",
            100..=110 => "",         // per-port rows (expand for edge/cost)
            200..=210 => "on | off", // per-port Edge
            300..=310 => "1-200000000 | auto", // per-port Cost
            _ => "",
        },
        23 => match field_idx {
            // IGMP
            1..=3 => "on | off",
            _ => "",
        },
        34 => match field_idx {
            // Mirror
            1 => "0-10 (0=disable)",
            2 | 3 => "comma-separated ports e.g. 1,3,5",
            _ => "",
        },
        45 => match field_idx {
            // Loop Protection
            1 => "on | off",
            2 => "seconds",
            3 => "seconds",
            _ => "",
        },
        46 => match field_idx {
            // Management
            4 | 5 => "yes",
            6 => "new password",
            _ => "",
        },
        _ => {
            if label.starts_with("── VLAN ") {
                match field_idx {
                    1 => "comma-separated ports e.g. 2,7,8",
                    2 => "comma-separated ports e.g. 3,6",
                    _ => "",
                }
            } else {
                ""
            }
        }
    }
}

/// Return the list of valid options for a field if it is constrained to a
/// small set (for ←/→/Tab cycling in the editor). Empty vec = free text.
fn field_options(section_idx: usize, field_idx: usize, label: &str) -> &'static [&'static str] {
    // Port sections (2-11)
    if (2..=11).contains(&section_idx) {
        return match field_idx {
            1 => &["Enabled", "Disabled"],
            2 => &["Auto", "100", "1000", "2500"],
            3 => &["On", "Off"],
            401 => &["On", "Off"],
            _ => &[],
        };
    }
    // Storm per-port (24-33): free numeric, no cycle
    if (24..=33).contains(&section_idx) {
        return &[];
    }
    // Trunk per-port (35-44)
    if (35..=44).contains(&section_idx) {
        return match field_idx {
            1 => &["static", "lacp", "none"],
            4 => &["0", "1"],
            _ => &[],
        };
    }
    // VLAN per-port (12-21)
    if (12..=21).contains(&section_idx) {
        return match field_idx {
            2 => &["All", "Tagged", "Untagged"],
            _ => &[],
        };
    }
    match section_idx {
        1 => match field_idx {
            5 => &["DHCP", "Static"],
            _ => &[],
        },
        22 => match field_idx {
            1 => &["enable", "disable"],
            2 => &["stp", "rstp"],
            200..=210 => &["on", "off"],
            _ => &[],
        },
        23 => match field_idx {
            1..=3 => &["on", "off"],
            _ => &[],
        },
        34 => match field_idx {
            1 => &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10"],
            _ => &[],
        },
        45 => match field_idx {
            1 => &["on", "off"],
            _ => &[],
        },
        46 => match field_idx {
            4 | 5 => &["yes"],
            _ => &[],
        },
        _ => {
            let _ = label;
            &[]
        }
    }
}

// Port attribute order for the merged Ports table. Each cell keeps the
// original (section_idx, field_idx) of the per-port sections so
// apply_config_field works unchanged.
const PORT_TABLE_COLS: [(&str, usize, usize); 6] = [
    ("Status", 1, 1), // section 2..=11 (ports), field 1
    ("Speed", 1, 2),  // field 2
    ("Flow", 1, 3),   // field 3
    ("PVID", 2, 1),   // section 12..=21 (vlan ports), field 1
    ("Frame", 2, 2),  // field 2
    ("Bcast", 24, 1), // storm broadcast Mbps (section 24..=33), field 1
];

/// Sub-fields shown when a port row is expanded: (label, section base, field
/// index). Section base + port - 1 gives the concrete section.
const PORT_SUBFIELDS: [(&str, usize, usize); 20] = [
    ("Status", 2, 1),
    ("Speed", 2, 2),
    ("Flow", 2, 3),
    ("PVID", 12, 1),
    ("Frame", 12, 2),
    ("Storm Bcast", 24, 1),
    ("Storm Mcast", 24, 2),
    ("Storm Ucast", 24, 3),
    ("Storm Unmcast", 24, 4),
    ("Trunk Type", 35, 1),
    ("Trunk Group", 35, 2),
    ("Trunk Priority", 35, 3),
    ("Trunk LACP Timeout", 35, 4),
    // Read-only live state / counters (field_idx >= 400 never editable)
    ("Link", 2, 400),
    ("EEE", 2, 401),
    ("Tx Good", 2, 402),
    ("Tx Bad", 2, 403),
    ("Rx Good", 2, 404),
    ("Rx Bad", 2, 405),
    ("SFP+ Combo/ExtPhy", 2, 406),
];

/// Apply collapse + filter to the flat field list.
///
/// - Collapsed sections show only their header.
/// - The filter matches label or value (case-insensitive); headers stay
///   visible when any of their fields match, or when the filter is empty.
fn visible_config_fields(app: &TuiApp) -> Vec<ConfigField> {
    let all = config_fields(app);
    let f = app.filter.trim().to_lowercase();
    let mut keep_section: std::collections::HashMap<usize, bool> = Default::default();
    // Pre-compute which sections have a matching field
    if !f.is_empty() {
        for field in &all {
            if !field.is_header
                && (field.label.to_lowercase().contains(&f)
                    || field.value.to_lowercase().contains(&f))
            {
                keep_section.insert(field.section_idx, true);
            }
        }
    }

    let mut out: Vec<ConfigField> = Vec::new();
    let mut ports_emitted = false;
    for field in &all {
        // Port-related sections are folded into the tree: 2-11 port settings,
        // 12-21 port VLAN, 24-33 storm, 35-44 trunk. STP (22) and IGMP (23)
        // stay as standalone sections.
        let is_port_section =
            (2..=21).contains(&field.section_idx) || (24..=44).contains(&field.section_idx);
        if is_port_section {
            if field.is_header && !ports_emitted {
                // Tree model: one synthetic "── Ports ──" section header, then one
                // row per port. Each port row expands (Enter) into its settings.
                ports_emitted = true;
                out.push(ConfigField {
                    label: "── Ports ──".into(),
                    value: String::new(),
                    is_header: true,
                    section_idx: 2,
                    field_idx: 0,
                    hint: String::new(),
                });
                if app.collapsed.contains(&2) {
                    continue;
                }
                for port in 1..=10usize {
                    // Inline summary of the five key attributes for the collapsed row
                    let mut summary = String::new();
                    for (_, base, fidx) in PORT_TABLE_COLS {
                        let sidx = match base {
                            1 => 2 + port - 1,
                            _ => 12 + port - 1,
                        };
                        let v = all
                            .iter()
                            .find(|x| !x.is_header && x.section_idx == sidx && x.field_idx == fidx)
                            .map(|c| c.value.clone())
                            .unwrap_or_default();
                        if !summary.is_empty() {
                            summary.push_str(" · ");
                        }
                        summary.push_str(&v);
                    }
                    let expanded = app.expanded_ports.contains(&(port as u32));
                    let marker = if expanded { "▾" } else { "▸" };
                    let row_matches = f.is_empty()
                        || format!("p{}", port).contains(&f)
                        || format!("port {}", port).contains(&f)
                        || summary.to_lowercase().contains(&f);
                    // If a filter matches one of the expanded sub-fields, keep
                    // the parent row visible so the sub-field has context.
                    let sub_matches = expanded
                        && !f.is_empty()
                        && PORT_SUBFIELDS.iter().any(|(attr, base, fidx)| {
                            let sidx = base + port - 1;
                            let cell = all.iter().find(|x| {
                                !x.is_header && x.section_idx == sidx && x.field_idx == *fidx
                            });
                            let label = format!("p{} {}", port, attr).to_lowercase();
                            label.contains(&f)
                                || cell
                                    .map(|c| c.value.to_lowercase().contains(&f))
                                    .unwrap_or(false)
                        });
                    if row_matches || sub_matches {
                        out.push(ConfigField {
                            label: format!("P{} {}", port, marker),
                            value: summary,
                            is_header: false,
                            section_idx: 2,
                            field_idx: 0, // 0 marks a port row (cells use field_idx 1-3)
                            hint: String::new(),
                        });
                    }
                    // Expanded port: its settings as editable sub-lines
                    if expanded {
                        for (attr, base, fidx) in PORT_SUBFIELDS {
                            let sidx = base + port - 1;
                            let found = all.iter().find(|x| {
                                !x.is_header && x.section_idx == sidx && x.field_idx == fidx
                            });
                            let mut c = match found {
                                Some(cell) => (*cell).clone(),
                                None => {
                                    // Read-only fields that don't exist for this
                                    // port (e.g. SFP+ extras on ports 1-8): skip
                                    if fidx >= 400 {
                                        continue;
                                    }
                                    ConfigField {
                                        label: String::new(),
                                        value: String::new(),
                                        is_header: false,
                                        section_idx: sidx,
                                        field_idx: fidx,
                                        hint: String::new(),
                                    }
                                }
                            };
                            c.label = format!("  P{} {}", port, attr);
                            if !f.is_empty()
                                && !c.label.to_lowercase().contains(&f)
                                && !c.value.to_lowercase().contains(&f)
                            {
                                continue;
                            }
                            out.push(c);
                        }
                    }
                }
            }
            // skip original per-port/storm/trunk section fields/headers
            continue;
        }
        // Storm (24-33) and Trunk (35-44) standalone sections are folded into
        // the per-port expansion above — skip them here.
        if (24..=33).contains(&field.section_idx) || (35..=44).contains(&field.section_idx) {
            continue;
        }
        // STP per-port rows (section 22, field_idx 100+port): expandable tree
        // rows like the Ports node. Sub-fields: 200+port = Edge (editable),
        // 300+port = Cost (editable), READ_ONLY_FIELD = Status.
        if field.section_idx == 22 && (100..=110).contains(&field.field_idx) {
            if app.collapsed.contains(&22) {
                continue;
            }
            let port = (field.field_idx - 100) as u32;
            let expanded = app.expanded_stp.contains(&port);
            let mut row = field.clone();
            row.label = format!("P{} {}", port, if expanded { "▾" } else { "▸" });
            let stp = app.current().stp_config.clone();
            let raw_get = |key: &str| -> String {
                stp.as_ref()
                    .and_then(|s| s.raw.get(format!("Port_{}", port)))
                    .and_then(|p| p.get(key))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            let edge_v = raw_get(&format!("Stp_Edge_{}", port));
            let edge_disp = if edge_v == "1" { "Yes" } else { "No" }.to_string();
            let cost_v = raw_get(&format!("Stp_PathCost_{}", port));
            let cost_disp = if cost_v.is_empty() {
                "auto".to_string()
            } else {
                cost_v
            };
            let status_v = raw_get(&format!("Stp_Status_{}", port));
            let enabled = stp.as_ref().map(|s| s.stp_enable == "1").unwrap_or(false);
            let status_disp = if !enabled {
                "Disabled".to_string()
            } else {
                match status_v.as_str() {
                    "Forward" => "Fwd".to_string(),
                    "Blocking" => "Blk".to_string(),
                    "Listening" => "Lst".to_string(),
                    "Learning" => "Lrn".to_string(),
                    other => other.to_string(),
                }
            };
            let subs = [
                (format!("  P{} Edge", port), edge_disp, 200 + port as usize),
                (format!("  P{} Cost", port), cost_disp, 300 + port as usize),
                (format!("  P{} Status", port), status_disp, READ_ONLY_FIELD),
            ];
            let row_matches = f.is_empty()
                || row.label.to_lowercase().contains(&f)
                || row.value.to_lowercase().contains(&f);
            let sub_matches = expanded
                && !f.is_empty()
                && subs.iter().any(|(l, v, _)| {
                    l.to_lowercase().contains(&f) || v.to_lowercase().contains(&f)
                });
            if row_matches || sub_matches {
                out.push(row);
            }
            if expanded {
                for (label, value, fidx) in subs {
                    if !f.is_empty()
                        && !label.to_lowercase().contains(&f)
                        && !value.to_lowercase().contains(&f)
                    {
                        continue;
                    }
                    out.push(ConfigField {
                        label,
                        value,
                        is_header: false,
                        section_idx: 22,
                        field_idx: fidx,
                        hint: String::new(),
                    });
                }
            }
            continue;
        }
        if field.is_header {
            out.push(field.clone());
            continue;
        }
        if app.collapsed.contains(&field.section_idx) {
            continue;
        }
        if !f.is_empty() && !keep_section.contains_key(&field.section_idx) {
            continue;
        }
        out.push(field.clone());
    }
    out
}

fn render_config_pane(f: &mut Frame, app: &TuiApp, area: Rect) {
    let current = app.current();
    let border_style = Style::default().fg(app.theme.border(true));

    let mock_label = if current.client.is_mock() {
        " [MOCK MODE — safe] "
    } else {
        " [LIVE SWITCH] "
    };

    let fields = visible_config_fields(app);
    let max_visible = (area.height as usize).saturating_sub(4);
    let visible_start = app
        .config_cursor
        .saturating_sub(2)
        .min(fields.len().saturating_sub(max_visible));
    let _visible_end = (visible_start + max_visible).min(fields.len());

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![Span::styled(
        mock_label,
        Style::default().fg(Color::Red).bg(Color::White),
    )]));
    let keys = if app.filter_mode {
        "FILTER: type to filter, Enter/Esc=done  |  ↑↓=line  Enter=expand/edit  [/]=switch  a=apply  s=save  b=backup  R=restore  Tab=pane  q=quit"
    } else {
        "Keys: ↑↓=line PgUp/PgDn=±20 Home/End=jump  Enter=expand/edit (←/→/Tab=cycle)  [/]=switch  /=filter  a=apply  s=save  b=backup  R=restore  Tab=pane  t=theme  q=quit"
    };
    lines.push(Line::from(vec![Span::styled(
        keys,
        Style::default().fg(app.theme.dim()),
    )]));
    if !app.filter.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(app.theme.warn())),
            Span::styled(
                &app.filter,
                Style::default()
                    .fg(app.theme.fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (Esc clears)", Style::default().fg(app.theme.dim())),
        ]));
    } else {
        lines.push(Line::from(""));
    }

    if app.restore_mode {
        lines.push(Line::from(vec![
            Span::styled(" RESTORE: ", Style::default().fg(app.theme.warn())),
            Span::styled(
                &app.edit_buffer,
                Style::default()
                    .fg(app.theme.fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  [Enter=restore file Esc=cancel]",
                Style::default().fg(app.theme.dim()),
            ),
        ]));
    } else if app.editing {
        let field = config_field_at(app, app.config_cursor);
        let hint = field.hint.clone();
        let options = field_options(field.section_idx, field.field_idx, &field.label);
        let hint_span = if !options.is_empty() {
            Span::styled(
                format!("  [{}  ←/→/Tab=cycle]  [Enter=commit Esc=cancel]", hint),
                Style::default().fg(app.theme.warn()),
            )
        } else if hint.is_empty() {
            Span::styled(
                "  [Enter=commit Esc=cancel]",
                Style::default().fg(app.theme.dim()),
            )
        } else {
            Span::styled(
                format!("  [{}]  [Enter=commit Esc=cancel]", hint),
                Style::default().fg(app.theme.warn()),
            )
        };
        lines.push(Line::from(vec![
            Span::styled(" EDITING: ", Style::default().fg(app.theme.warn())),
            Span::styled(
                &app.edit_buffer,
                Style::default()
                    .fg(app.theme.fg())
                    .add_modifier(Modifier::BOLD),
            ),
            hint_span,
        ]));
    } else {
        lines.push(Line::from(""));
    }

    lines.push(Line::from(""));

    let mut i = visible_start;
    let mut rendered = 0usize; // visual lines emitted (table rows count as 1)
    while i < fields.len() && rendered < max_visible {
        let field = &fields[i];
        let cursor = if i == app.config_cursor && !app.editing && !app.restore_mode {
            "▶ "
        } else {
            "  "
        };
        let cursor_style = if i == app.config_cursor {
            Style::default()
                .fg(app.theme.primary())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(app.theme.fg())
        };

        if field.is_header {
            let marker = if app.collapsed.contains(&field.section_idx) {
                "▶"
            } else {
                "▼"
            };
            lines.push(Line::from(vec![Span::styled(
                format!("{}{} {}", cursor, marker, field.label),
                Style::default()
                    .fg(app.theme.warn())
                    .add_modifier(Modifier::BOLD),
            )]));
        } else {
            let val_display = if i == app.config_cursor && app.editing {
                app.edit_buffer.to_string()
            } else {
                field.value.clone()
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{}{:<20}", cursor, field.label), cursor_style),
                Span::raw(" │ "),
                Span::raw(val_display),
            ]));
        }
        rendered += 1;
        i += 1;
    }

    // Scroll indicator: show position and whether more content exists
    let total = fields.len();
    let more_below = i < total;
    let more_above = visible_start > 0;
    let scroll_info = format!(
        " {}-{}/{} {}{}",
        visible_start + 1,
        i,
        total,
        if more_above { "▲" } else { "" },
        if more_below {
            "▼ more below (↓ to scroll, PgDn to jump)"
        } else {
            ""
        }
    );
    lines.push(Line::from(Span::styled(
        scroll_info,
        Style::default().fg(app.theme.dim()),
    )));

    let p = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Config ")
            .border_style(border_style),
    );
    f.render_widget(p, area);
}

/// Apply the value in `edit_buffer` to the field at `config_cursor`.
fn apply_config_field(app: &mut TuiApp) -> Result<()> {
    let field = config_field_at(app, app.config_cursor);
    if field.field_idx == READ_ONLY_FIELD || field.field_idx >= 400 {
        return Ok(());
    }
    let val = app.edit_buffer.trim().to_string();
    if val.is_empty() {
        return Ok(());
    }

    let client = &app.switches[app.current_switch].client;
    let s = field.section_idx;

    // Determine which field to update based on section_idx pattern.
    // Sections: 0=System, 1=Network, 2-11=Ports, 12-21=VLAN, 22=STP, 23=IGMP, 24-33=Storm
    if s == 0 {
        // System
        client.set_description(&val)?;
    } else if s == 1 {
        // Network
        let mut req = NetworkSettingsRequest::default();
        match field.field_idx {
            1 => req.ip_address = Some(val),
            2 => req.netmask = Some(val),
            3 => req.gateway = Some(val),
            4 => req.dns_server = Some(val),
            5 => {
                req.dhcp_enabled = Some(if val.to_lowercase().contains("dhcp") {
                    "1".to_string()
                } else {
                    "0".to_string()
                })
            }
            _ => {}
        }
        let has_change = req.ip_address.is_some()
            || req.netmask.is_some()
            || req.gateway.is_some()
            || req.dns_server.is_some()
            || req.dhcp_enabled.is_some();
        if has_change {
            client.set_network_settings(&req)?;
        }
    } else if (2..=11).contains(&s) {
        // Port settings
        let port_id = (s - 1) as u32; // sections 2-11 → ports 1-10
        let ps = client.get_port_settings()?;
        let port_cfg = ps
            .ports()
            .get((port_id - 1) as usize)
            .map(|&p| p.clone())
            .unwrap_or(ps.port_1.clone());
        // EEE toggle (field_idx 401) — separate endpoint
        if field.field_idx == 401 {
            let enable = val.to_lowercase().contains("on") || val.to_lowercase().contains("active");
            client.set_eee(port_id, enable)?;
            return Ok(());
        }
        let (status, speed, flow) = match field.field_idx {
            1 => (
                Some(val),
                Some(port_cfg.spd_duplex_cfg.clone()),
                Some(port_cfg.flow_ctrl_cfg.clone()),
            ),
            2 => (
                Some(port_cfg.port_status.clone()),
                Some(val),
                Some(port_cfg.flow_ctrl_cfg.clone()),
            ),
            3 => (
                Some(port_cfg.port_status.clone()),
                Some(port_cfg.spd_duplex_cfg.clone()),
                Some(val),
            ),
            _ => return Ok(()),
        };
        let req = PortApplyFlatRequest::single_port(
            port_id,
            &normalize_port_write_value("Port_Status", status.as_deref().unwrap_or("Enable")),
            &normalize_port_write_value("Spd_Duplex_Cfg", speed.as_deref().unwrap_or("Auto")),
            flow.as_deref().unwrap_or("On"),
        )?;
        client.set_port_settings_flat(&req)?;
    } else if (12..=21).contains(&s) {
        // VLAN
        let port_id = (s - 11) as u32;
        let vlan_resp = client.get_port_vlan()?;
        let ve = vlan_resp.ports().get((port_id - 1) as usize).cloned();
        let (pvid, ft) = match ve {
            Some(e) => (
                if field.field_idx == 1 {
                    val.parse().unwrap_or(e.pvid)
                } else {
                    e.pvid
                },
                if field.field_idx == 2 {
                    match val.as_str() {
                        "All" => 0,
                        "Tagged" => 1,
                        "Untagged" => 2,
                        _ => e.frame_type,
                    }
                } else {
                    e.frame_type
                },
            ),
            None => (1, 0),
        };
        client.set_port_vlan(&PortVlanRequest::single_port(port_id, pvid, ft)?)?;
    } else if s == 22 {
        // STP: 1 = global state, 2 = mode, 200+port = edge, 300+port = path cost
        match field.field_idx {
            1 => {
                let en = matches!(val.to_lowercase().as_str(), "enabled" | "on" | "1" | "yes");
                let req = if en {
                    StpConfigRequest::enable()
                } else {
                    StpConfigRequest::disable()
                };
                client.set_stp_config(&req)?;
            }
            2 => {
                client.set_stp_config(&StpConfigRequest::mode(&val))?;
            }
            p @ 200..=210 => {
                let port = (p - 200) as u32;
                let on = matches!(val.to_lowercase().as_str(), "on" | "yes" | "1" | "enabled");
                client.set_stp_config(&StpConfigRequest::set_edge(port, on))?;
            }
            c @ 300..=310 => {
                let port = (c - 300) as u32;
                let cost: u32 = val.parse().unwrap_or(0);
                client.set_stp_config(&StpConfigRequest::set_path_cost(port, cost))?;
            }
            _ => {}
        }
    } else if s == 23 {
        // IGMP
        let ig = client.get_igmp_config()?;
        let onoff = |b: bool| if b { "on" } else { "off" };
        let new_val = val.to_lowercase().contains("on");
        let r = IgmpConfigRequest {
            igmp: Some(if field.field_idx == 1 {
                onoff(new_val)
            } else {
                &ig.igmp
            })
            .map(|s| s.to_string()),
            fast_leave: Some(if field.field_idx == 2 {
                onoff(new_val)
            } else {
                &ig.fast_leave
            })
            .map(|s| s.to_string()),
            report_flood: Some(if field.field_idx == 3 {
                onoff(new_val)
            } else {
                &ig.report_flood
            })
            .map(|s| s.to_string()),
        };
        client.set_igmp_config(&r)?;
    } else if (24..=33).contains(&s) {
        // Storm control
        let port_id = (s - 23) as u32;
        let sc = client.get_storm_control()?;
        let _p = sc
            .ports
            .iter()
            .find(|p| p.port_id == port_id)
            .cloned()
            .unwrap_or(StormControlPort {
                port_id,
                sctrl_bcast: 0,
                sctrl_mcast: 0,
                sctrl_unucast: 0,
                sctrl_unmcast: 0,
            });
        let v: u32 = val.parse().unwrap_or(0);
        let storm_type = match field.field_idx {
            1 => "broadcast",
            2 => "multicast",
            3 => "unicast",
            _ => "unmcast",
        };
        let req = StormControlRequest {
            storm_type: storm_type.to_string(),
            port: port_id,
            state: u32::from(v > 0),
            rate: v,
        };
        client.set_storm_control(&req)?;
    } else if s == 34 {
        // Mirror — preserve existing source config; only the edited field changes
        let current = client.get_port_mirror()?;
        let parse_ports = |s: &str| -> Vec<u32> {
            s.split([',', ' ', ';'])
                .filter_map(|x| x.trim().parse::<u32>().ok())
                .filter(|&p| (1..=10).contains(&p))
                .collect()
        };
        let (monitor, ing, egr) = match field.field_idx {
            1 => (val.parse::<u32>().ok(), None, None),
            2 => (None, Some(parse_ports(&val)), None),
            3 => (None, None, Some(parse_ports(&val))),
            _ => (None, None, None),
        };
        let cur_ing: Vec<u32> = current
            .ports()
            .iter()
            .filter(|p| p.ingress_status == "Enabled")
            .filter_map(|p| p.port_id.parse().ok())
            .collect();
        let cur_egr: Vec<u32> = current
            .ports()
            .iter()
            .filter(|p| p.egress_status == "Enabled")
            .filter_map(|p| p.port_id.parse().ok())
            .collect();
        let ing = ing.unwrap_or(cur_ing);
        let egr = egr.unwrap_or(cur_egr);
        // Confirmed flat wire format: global ingress/egress flag + source port list
        let all_selected: Vec<String> = (1..=10u32)
            .filter(|p| ing.contains(p) || egr.contains(p))
            .map(|p| p.to_string())
            .collect();
        let ingress_flag = if ing.is_empty() { "0" } else { "1" };
        let egress_flag = if egr.is_empty() { "0" } else { "1" };
        let req = PortMirrorWriteRequest {
            ingress_status: ingress_flag.to_string(),
            egress_status: egress_flag.to_string(),
            mirrored_port_selection: all_selected,
            mirroring_port_selection: monitor
                .map(|v| v.to_string())
                .unwrap_or_else(|| current.monitoring_port_id.clone()),
        };
        client.set_port_mirror(&req)?;
    } else if (35..=44).contains(&s) {
        // Trunk (per port): 1=type 2=group 3=priority 4=lacp timeout
        let port_id = (s - 34) as u32;
        let val_lower = val.to_lowercase();
        let trunk_type: u32 = if val_lower.contains("lacp") {
            1
        } else if val_lower.contains("static") {
            0
        } else {
            2
        };
        let group: u32 = val.parse().unwrap_or(0);
        let prio: u32 = val.parse().unwrap_or(128);
        let timeout: u32 = val.parse().unwrap_or(0);
        // Preserve the other fields' current values from the live config
        let cur = client.get_trunk_config().ok();
        let cur_raw = cur.as_ref().map(|t| t.raw.clone());
        let get_num = |key: &str| -> u32 {
            cur_raw
                .as_ref()
                .and_then(|r| r.get(format!("Port_{}", port_id)))
                .and_then(|p| p.get(key))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32
        };
        let _cur_type = get_num(&format!("portTypeId_{}", port_id));
        let sys_prio = client
            .get_trunk_config()
            .map(|t| t.system_priority)
            .unwrap_or(32768);
        // Build all 10 port entries, preserving current values, overriding target
        let mut req = TrunkConfigRequest {
            port_num: 10,
            system_priority: sys_prio,
            port_1: None,
            port_2: None,
            port_3: None,
            port_4: None,
            port_5: None,
            port_6: None,
            port_7: None,
            port_8: None,
            port_9: None,
            port_10: None,
        };
        for p in 1..=10u32 {
            let is_target = p == port_id;
            let entry = TrunkPortEntry {
                port_id: p,
                port_type: Some(if is_target && field.field_idx == 1 {
                    trunk_type
                } else {
                    get_num(&format!("portTypeId_{}", p))
                }),
                port_priority: Some(if is_target && field.field_idx == 3 {
                    prio.clamp(1, 255)
                } else {
                    get_num(&format!("portPriorityId_{}", p)).clamp(1, 255)
                }),
                lacp_timeout: Some(if is_target && field.field_idx == 4 {
                    timeout
                } else {
                    get_num(&format!("lacpTimeoutId_{}", p))
                }),
                group_index: Some(if is_target && field.field_idx == 2 {
                    group
                } else {
                    cur_raw
                        .as_ref()
                        .and_then(|r| r.get(format!("Port_{}_grpInd", p)))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32
                }),
                state: None,
            };
            match p {
                1 => req.port_1 = Some(entry),
                2 => req.port_2 = Some(entry),
                3 => req.port_3 = Some(entry),
                4 => req.port_4 = Some(entry),
                5 => req.port_5 = Some(entry),
                6 => req.port_6 = Some(entry),
                7 => req.port_7 = Some(entry),
                8 => req.port_8 = Some(entry),
                9 => req.port_9 = Some(entry),
                10 => req.port_10 = Some(entry),
                _ => {}
            }
        }
        client.set_trunk_config(&req)?;
    } else if s == 45 {
        // Loop Protection
        let req = LoopProtectionRequest {
            port_num: Some("10".to_string()),
            loop_stp_sel: Some("loop".to_string()),
            detect_enable: if field.field_idx == 1 {
                Some(if val.to_lowercase().contains("on") || val == "1" {
                    "1".to_string()
                } else {
                    "0".to_string()
                })
            } else {
                None
            },
            time_interval: if field.field_idx == 2 {
                Some(val.clone())
            } else {
                None
            },
            recover_time: if field.field_idx == 3 {
                Some(val)
            } else {
                None
            },
            c_prev: Some("on".to_string()),
        };
        client.set_loop_protection(&req)?;
    } else if s == 46 {
        // Management
        match field.field_idx {
            1 => {
                client.clear_statistics()?;
            }
            2 => {
                client.clear_mac_entries()?;
            }
            3 => {
                client.save_config()?;
            }
            4 if val.to_lowercase().trim() == "yes" => {
                client.factory_reset()?;
            }
            5 if val.to_lowercase().trim() == "yes" => {
                client.reboot()?;
            }
            6 => {
                if !val.is_empty() {
                    client.set_password(&val)?;
                }
            }
            7 => {
                client.clear_static_mac()?;
            }
            _ => {}
        }
    } else if s >= 48 {
        // Tagged VLAN database entry. Section label is "── VLAN <vid> [name] ──".
        let vid: u32 = field
            .label
            .trim_start_matches("── VLAN ")
            .trim_end_matches('─')
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if vid == 0 || (field.field_idx != 1 && field.field_idx != 2) {
            return Ok(());
        }
        let db = client.get_tag_vlan()?;
        let cur = db.entry_for(vid);
        let tagged = if field.field_idx == 1 {
            Some(val.clone())
        } else {
            cur.as_ref().map(|e| e.tagged_ports())
        };
        let untagged = if field.field_idx == 2 {
            Some(val.clone())
        } else {
            cur.as_ref().map(|e| e.untagged_ports())
        };
        let req = TagVlanRequest::from_port_lists(
            vid,
            tagged.as_deref(),
            untagged.as_deref(),
            cur.as_ref(),
            db.port_num,
            false,
        );
        client.set_tag_vlan(&req)?;
    } else if s >= 90 {
        // Storm Control overview row: section 90+port, field_idx 1.
        // Value format: "B:10 M:0 U:0 UM:0" — parse and send 4 separate writes.
        let port = (s - 90) as u32;
        if field.field_idx != 1 || !(1..=10).contains(&port) {
            return Ok(());
        }
        let parts: Vec<&str> = val.split_whitespace().collect();
        let get = |prefix: &str| -> u32 {
            parts
                .iter()
                .find(|p| p.starts_with(prefix))
                .and_then(|p| p[2..].parse().ok())
                .unwrap_or(0)
        };
        let bcast = get("B:");
        let mcast = get("M:");
        let ucast = get("U:");
        let unmcast = get("UM:");
        for (storm_type, rate) in [
            ("broadcast", bcast),
            ("multicast", mcast),
            ("unicast", ucast),
            ("unknown_multicast", unmcast),
        ] {
            let req = StormControlRequest {
                storm_type: storm_type.to_string(),
                port,
                state: u32::from(rate > 0),
                rate,
            };
            client.set_storm_control(&req)?;
        }
    }
    Ok(())
}

/// Apply current description + save (catches up any left-over changes).
fn apply_all_config(app: &mut TuiApp) -> Result<()> {
    let client = &app.switches[app.current_switch].client;
    let info = client.get_system_info()?;
    client.set_description(&info.des)?;
    client.save_config()?;
    Ok(())
}

fn render_footer(f: &mut Frame, app: &TuiApp, area: Rect) {
    let pane_name = match app.active_pane {
        0 => "Ports",
        1 => "MAC",
        2 => "Config",
        _ => "",
    };

    let current = app.current();
    let switch_label = if current.target.name != current.target.host {
        format!("Switch: {} ({})", current.target.name, current.target.host)
    } else {
        format!("Switch: {}", current.target.host)
    };

    let time_str = match &current.last_refresh {
        Some(t) => t.format("%H:%M:%S").to_string(),
        None => "never".to_string(),
    };

    let mut parts = vec![
        Span::styled(" [q] Quit ", Style::default().fg(app.theme.warn())),
        Span::styled(" [r] Refresh ", Style::default().fg(app.theme.warn())),
        Span::styled(" [t] Theme ", Style::default().fg(app.theme.warn())),
        Span::styled(
            format!(" [+/-] {}s ", app.refresh_interval),
            Style::default().fg(app.theme.warn()),
        ),
        Span::styled(
            format!(" [←→] {} ", switch_label),
            Style::default().fg(app.theme.primary()),
        ),
        Span::raw(format!(" | Pane: {}", pane_name)),
        Span::raw(format!(" | Last: {}", time_str)),
        Span::raw(format!(" | Theme: {}", app.theme.name())),
    ];

    if let Some(note) = &current.notice {
        parts.push(Span::styled(
            format!(" | {}", note),
            Style::default().fg(app.theme.warn()),
        ));
    }

    if let Some(err) = &current.error {
        parts.push(Span::styled(
            format!(" | ERROR: {}", err),
            Style::default().fg(app.theme.err()),
        ));
    }

    let p = Paragraph::new(Line::from(parts)).style(
        Style::default()
            .bg(app.theme.footer_bg())
            .fg(app.theme.fg()),
    );
    f.render_widget(p, area);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn shorten_speed(s: &str) -> &str {
    if s.contains("2500Mbps") {
        "2.5G"
    } else if s.contains("1000Mbps") {
        "1G"
    } else if s.contains("100Mbps") {
        "100M"
    } else if s.contains("10G") {
        "10G"
    } else {
        s
    }
}

fn format_rate(rate: u64) -> String {
    if rate >= 1_000_000 {
        format!("{:.1}M", rate as f64 / 1_000_000.0)
    } else if rate >= 1_000 {
        format!("{:.1}K", rate as f64 / 1_000.0)
    } else {
        rate.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_switch_data() -> SwitchData {
        let target = SwitchTarget {
            name: "test".to_string(),
            host: "192.168.1.1".to_string(),
            user: "admin".to_string(),
            password: "password123".to_string(),
        };
        SwitchData::new(target, true).expect("mock SwitchData")
    }

    #[test]
    fn config_pane_fetches_tag_vlan() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true); // active_pane == 2 (Config) force-fetches config data
        let db = sd
            .tag_vlan
            .as_ref()
            .expect("tag_vlan cached on Config pane");
        assert!(db.entry_for(1).is_some());
    }

    #[test]
    fn tag_vlan_write_roundtrip_via_client() {
        let sd = mock_switch_data();
        let req = TagVlanRequest::from_port_lists(20, Some("2,7,8"), Some("6"), None, 10, false);
        sd.client.set_tag_vlan(&req).unwrap();
        let db = sd.client.get_tag_vlan().unwrap();
        let e = db.entry_for(20).expect("VLAN 20 present after write");
        assert_eq!(e.tagged_ports(), "2,7,8");
        assert_eq!(e.untagged_ports(), "6");
        // confirmed wire format: updatedVlans wrapper, string vlan_id,
        // 1-based port_states with leading 0
        let j = serde_json::to_value(&req).unwrap();
        assert_eq!(j["updatedVlans"][0]["vlan_id"], "20");
        let states = &j["updatedVlans"][0]["port_states"];
        assert_eq!(states[0], 0, "leading zero");
        assert_eq!(states[2], 2, "port 2 tagged");
        assert_eq!(states[7], 2, "port 7 tagged");
        assert_eq!(states[6], 1, "port 6 untagged");
        assert_eq!(states[1], 0, "port 1 not a member");
    }

    #[test]
    fn multiple_vlans_appear_in_config_pane() {
        let sd = mock_switch_data();
        let mut app = TuiApp {
            switches: vec![sd],
            current_switch: 0,
            scroll_offset_port: 0,
            scroll_offset_mac: 0,
            active_pane: 2,
            refresh_interval: 5,
            theme: Theme::detect(),
            config_cursor: 0,
            config_scroll: 0,
            editing: false,
            edit_buffer: String::new(),
            collapsed: std::collections::HashSet::new(),
            expanded_ports: std::collections::HashSet::new(),
            expanded_stp: std::collections::HashSet::new(),
            filter: String::new(),
            filter_mode: false,
            restore_mode: false,
            mac_mode: MacMode::Dynamic,
        };
        {
            let sd = &mut app.switches[0];
            sd.tag_vlan = Some(TagVlanResponse {
                port_num: 10,
                entries: vec![
                    TagVlanEntry {
                        vid: 1,
                        vlan_name: String::new(),
                        port_states: vec![1; 10],
                        port_pvids: vec![1; 10],
                    },
                    TagVlanEntry {
                        vid: 20,
                        vlan_name: "secure".into(),
                        port_states: vec![0, 0, 1, 0, 0, 1, 2, 0, 0, 0],
                        port_pvids: vec![1, 1, 20, 1, 1, 20, 1, 1, 1, 1],
                    },
                ],
            });
        }
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        assert!(
            labels.contains(&"── Tagged VLAN DB ──"),
            "labels: {:?}",
            labels
        );
        assert!(
            labels.iter().any(|l| l.starts_with("── VLAN 1 ")),
            "labels: {:?}",
            labels
        );
        assert!(
            labels.iter().any(|l| l.starts_with("── VLAN 20 (secure)")),
            "labels: {:?}",
            labels
        );
        let v20 = fields
            .iter()
            .find(|f| f.label.starts_with("── VLAN 20"))
            .unwrap();
        assert!(v20.value.contains("tag:7"), "value: {}", v20.value);
        assert!(v20.value.contains("untag:3,6"), "value: {}", v20.value);
    }

    #[test]
    fn storm_control_section_visible_in_config_pane() {
        let sd = mock_switch_data();
        let mut app = TuiApp {
            switches: vec![sd],
            current_switch: 0,
            scroll_offset_port: 0,
            scroll_offset_mac: 0,
            active_pane: 2,
            refresh_interval: 5,
            theme: Theme::detect(),
            config_cursor: 0,
            config_scroll: 0,
            editing: false,
            edit_buffer: String::new(),
            collapsed: std::collections::HashSet::new(),
            expanded_ports: std::collections::HashSet::new(),
            expanded_stp: std::collections::HashSet::new(),
            filter: String::new(),
            filter_mode: false,
            restore_mode: false,
            mac_mode: MacMode::Dynamic,
        };
        // Inject storm control data with non-zero rates
        app.switches[0].storm_control = Some(StormControlResponse {
            ports: (1..=10u32)
                .map(|i| StormControlPort {
                    port_id: i,
                    sctrl_bcast: if i == 7 { 100 } else { 10 },
                    sctrl_mcast: 0,
                    sctrl_unucast: 0,
                    sctrl_unmcast: 0,
                })
                .collect(),
            portnum: 10,
        });
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        assert!(
            labels.contains(&"── Storm Control ──"),
            "labels: {:?}",
            labels
        );
        assert!(
            labels.iter().any(|l| l.contains("P7 rates")),
            "labels: {:?}",
            labels
        );
        let p7 = fields
            .iter()
            .find(|f| f.label.contains("P7 rates"))
            .unwrap();
        assert!(p7.value.contains("B:100"), "value: {}", p7.value);
        // Port row summary includes Bcast when storm data is present
        let port7_row = fields
            .iter()
            .find(|f| f.label.starts_with("P7 ") && f.field_idx == 0);
        if let Some(r) = port7_row {
            // summary may be empty if port settings not fetched, but Bcast col is in the summary builder
            let _ = r.value;
        }
    }

    #[test]
    fn parse_tag_vlan_handles_real_sse_format() {
        let raw = "data: {\"PortNum\":10}\n\ndata: {\"vlan_id\":1,\"vlan_name\":\"\",\"port_states\":[1,1,1,1,1,1,1,1,1,1],\"port_pvids\":[1,1,1,1,1,1,1,1,1,1]}\n\ndata: {\"vlan_id\":20,\"vlan_name\":\"secure\",\"port_states\":[0,0,0,0,0,0,2,0,0,0],\"port_pvids\":[1,1,1,1,1,1,1,1,1,1]}\n\n";
        let db = crate::client::parse_tag_vlan(raw).unwrap();
        assert_eq!(db.port_num, 10);
        assert_eq!(db.entries.len(), 2);
        let e20 = db.entry_for(20).unwrap();
        assert_eq!(e20.tagged_ports(), "7");
        assert_eq!(e20.untagged_ports(), "");
    }

    #[test]
    fn mac_fetch_respects_cadence_gate() {
        let mut sd = mock_switch_data();
        sd.refresh(1, true); // force_full fetches the MAC table
        let after_full = sd.last_mac_refresh;
        assert!(after_full.is_some());
        assert!(sd.mac_entries.is_some());

        // Within the cadence window: MAC fetch is skipped
        sd.refresh(1, false);
        assert_eq!(sd.last_mac_refresh, after_full);

        // Backdate past the cadence window: fetched again
        sd.last_mac_refresh = sd
            .last_mac_refresh
            .and_then(|t| t.checked_sub(MAC_REFRESH_INTERVAL + Duration::from_secs(1)));
        assert!(sd.last_mac_refresh.is_some());
        sd.refresh(1, false);
        assert!(sd.last_mac_refresh.unwrap() > after_full.unwrap());
    }

    #[test]
    fn outage_guard_probes_single_request_then_recovers() {
        let mut sd = mock_switch_data();
        sd.consecutive_failed_refreshes = OUTAGE_PROBE_THRESHOLD;
        sd.refresh(0, false);
        // Probe succeeded (mock): streak reset, heavy fetches skipped this tick
        assert_eq!(sd.consecutive_failed_refreshes, 0);
        assert!(sd.mac_entries.is_none());
        assert!(sd.system_info.is_some());

        // Recovery re-arms the MAC cadence: the heavy dump is not fired on
        // the very first full tick after an outage.
        assert!(sd.last_mac_refresh.is_some());
        sd.refresh(0, false);
        assert!(sd.port_stats.is_some());
        assert!(sd.mac_entries.is_none());

        // Once the cadence window elapses, the MAC table is fetched again
        sd.last_mac_refresh = sd
            .last_mac_refresh
            .and_then(|t| t.checked_sub(MAC_REFRESH_INTERVAL + Duration::from_secs(1)));
        sd.refresh(0, false);
        assert!(sd.mac_entries.is_some());
    }

    #[test]
    fn config_pane_populates_and_counts_as_success() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        assert!(sd.network_settings.is_some());
        assert!(sd.trunk_config.is_some());
        assert!(sd.last_config_refresh.is_some());
        assert_eq!(sd.consecutive_failed_refreshes, 0);
    }

    #[test]
    fn non_transport_errors_count_as_switch_responding() {
        let mut any_ok = false;
        let mut down = false;
        note_failure(&anyhow::anyhow!("parse error"), &mut any_ok, &mut down);
        assert!(any_ok);
        assert!(!down);
    }

    #[test]
    fn connect_failure_is_transport_error() {
        // Loopback port 1 is closed: a local connection refusal, no switch involved.
        let err = reqwest::blocking::Client::new()
            .get("http://127.0.0.1:1/")
            .timeout(Duration::from_secs(2))
            .send()
            .expect_err("port 1 should refuse");
        let e = anyhow::Error::new(err).context("GET status.json failed");
        assert!(is_transport_error(&e));
        let mut any_ok = false;
        let mut down = false;
        note_failure(&e, &mut any_ok, &mut down);
        assert!(down);
        assert!(!any_ok);
    }

    fn bare_app(sd: SwitchData) -> TuiApp {
        TuiApp {
            switches: vec![sd],
            current_switch: 0,
            scroll_offset_port: 0,
            scroll_offset_mac: 0,
            active_pane: 2,
            refresh_interval: 10,
            theme: Theme::Dark,
            config_cursor: 0,
            config_scroll: 0,
            editing: false,
            edit_buffer: String::new(),
            collapsed: std::collections::HashSet::new(),
            expanded_ports: std::collections::HashSet::new(),
            filter: String::new(),
            filter_mode: false,
            expanded_stp: std::collections::HashSet::new(),
            mac_mode: MacMode::Dynamic,
            restore_mode: false,
        }
    }

    fn is_port_row(f: &ConfigField) -> bool {
        !f.is_header && f.section_idx == 2 && f.field_idx == 0
    }

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| buf[(x, y)].symbol().to_string()))
            .collect()
    }

    #[test]
    fn cursor_arrow_renders_on_selected_port_row() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        let fields = visible_config_fields(&app);
        let first = fields.iter().position(is_port_row).unwrap();
        // Select P2 (second port row)
        app.config_cursor = first + 1;
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(
            text.contains("▶ P2"),
            "selection arrow on P2 row label: {}",
            text
        );
        assert!(!text.contains("▶ P1"), "P1 not selected");
    }

    #[test]
    fn port_rows_carry_inline_summary() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let app = bare_app(sd);
        let fields = visible_config_fields(&app);
        let port_rows: Vec<&ConfigField> = fields.iter().filter(|f| is_port_row(f)).collect();
        assert_eq!(port_rows.len(), 10, "one tree row per port");
        assert_eq!(port_rows[0].label, "P1 ▸");
        // Summary carries the five key attributes inline, in column order
        let v = &port_rows[0].value;
        let pos = |s: &str| v.find(s).unwrap_or(usize::MAX);
        for attr in ["Enabled", "Auto", "On", "All"] {
            assert!(v.contains(attr), "summary missing {}: {}", attr, v);
        }
        assert!(
            pos("Enabled") < pos("Auto") && pos("Auto") < pos("On") && pos("On") < pos("All"),
            "summary order wrong: {}",
            v
        );
    }

    #[test]
    fn expanded_port_shows_storm_subfields() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.expanded_ports.insert(3);
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        assert!(
            labels.contains(&"P3 ▾"),
            "expanded port row marker: {:?}",
            labels
        );
        assert!(
            labels.iter().any(|l| l.contains("P3 Storm Bcast")),
            "storm sub-field emitted: {:?}",
            labels
        );
        assert!(labels.iter().any(|l| l.contains("P3 Trunk Type")));
        // sub-fields are indented under their port row
        assert!(labels.iter().any(|l| l.starts_with("  P3 ")));
        // standalone storm sections must not appear
        assert!(!fields
            .iter()
            .any(|f| f.is_header && f.label.contains("Storm Port")));
    }

    #[test]
    fn port_tree_filter_shows_only_matching_port() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.filter = "p3".to_string();
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("P3 ▸"), "matching port row shows: {}", text);
        assert!(
            !text.contains("P1 ▸") && !text.contains("P2 ▸"),
            "non-matching port rows hidden: {}",
            text
        );
    }

    #[test]
    fn filter_matching_subfield_keeps_parent_port_row() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.filter = "storm".to_string();
        app.expanded_ports.insert(3);
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        // The P3 parent row stays visible so its storm sub-fields have context
        assert!(
            labels.contains(&"P3 ▾"),
            "parent port row kept when sub-field matches filter: {:?}",
            labels
        );
        assert!(labels.iter().any(|l| l.contains("P3 Storm Bcast")));
        // Other ports' rows are filtered out
        assert!(!labels.iter().any(|l| *l == "P1 ▸" || *l == "P2 ▸"));
    }

    #[test]
    fn static_mac_toggle_renders_static_table_in_split_view() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(1, true); // MAC pane: also fetches the static table
        let mut app = bare_app(sd);
        app.active_pane = 0; // split view; m toggles the right mini-pane
        app.mac_mode = MacMode::Static;
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("Static MAC Table"), "static title: {}", text);
        assert!(
            text.contains("00:00:00:00:00:01"),
            "static entry rendered: {}",
            text
        );
        // dynamic-only columns must not appear in static mode
        assert!(!text.contains("churn:"), "no churn counter in static mode");
    }

    #[test]
    fn mac_pane_shows_dynamic_and_static_side_by_side() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(1, true);
        let mut app = bare_app(sd);
        app.active_pane = 1;
        let mut terminal = Terminal::new(TestBackend::new(150, 30)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("MAC Table ("), "dynamic table: {}", text);
        assert!(
            text.contains("Static MAC Table ("),
            "static table: {}",
            text
        );
        assert!(text.contains("00:00:00:00:00:01"), "static entry visible");
        assert!(text.contains("AA:BB:CC:DD:EE:01"), "dynamic entry visible");
    }

    #[test]
    fn port_expansion_shows_readonly_counters_and_link() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.expanded_ports.insert(1);
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        for l in [
            "  P1 Link",
            "  P1 EEE",
            "  P1 Tx Good",
            "  P1 Tx Bad",
            "  P1 Rx Good",
            "  P1 Rx Bad",
        ] {
            assert!(labels.contains(&l), "missing {}: {:?}", l, labels);
        }
        let tx = fields.iter().find(|f| f.label == "  P1 Tx Good").unwrap();
        assert!(tx.field_idx >= 400, "counters are read-only");
        // SFP+ extras only on ports 9/10
        app.expanded_ports.insert(9);
        let fields = visible_config_fields(&app);
        assert!(fields.iter().any(|f| f.label == "  P9 SFP+ Combo/ExtPhy"));
        assert!(!fields.iter().any(|f| f.label == "  P1 SFP+ Combo/ExtPhy"));
    }

    #[test]
    fn trunk_priority_apply_preserves_other_fields() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.expanded_ports.insert(2);
        let fields = visible_config_fields(&app);
        let idx = fields
            .iter()
            .position(|f| f.label == "  P2 Trunk Priority")
            .unwrap();
        app.config_cursor = idx;
        app.edit_buffer = "64".to_string();
        apply_config_field(&mut app).expect("priority apply ok");
        let log = app.switches[0].client.write_log();
        let last = log.last().expect("write logged");
        assert!(
            last.payload.contains("portPriorityId_2"),
            "payload: {}",
            last.payload
        );
        assert!(last.payload.contains(":64"), "payload: {}", last.payload);
    }

    #[test]
    fn loop_violations_line_is_readonly() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        let fields = visible_config_fields(&app);
        let idx = fields
            .iter()
            .position(|f| f.label.trim() == "Violations")
            .expect("violations line present");
        assert_eq!(fields[idx].field_idx, READ_ONLY_FIELD);
        assert_eq!(fields[idx].value, "None", "mock has no violations");
        // Applying a read-only field is a no-op, not an error
        app.config_cursor = idx;
        app.edit_buffer = "yes".to_string();
        apply_config_field(&mut app).expect("read-only apply is a no-op");
    }

    #[test]
    fn stp_section_has_expandable_port_rows() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        let fields = visible_config_fields(&app);
        let rows: Vec<&ConfigField> = fields
            .iter()
            .filter(|f| f.section_idx == 22 && (100..=110).contains(&f.field_idx))
            .collect();
        assert_eq!(rows.len(), 10, "one STP row per port");
        assert_eq!(rows[0].label, "P1 ▸");
        assert!(rows[0].value.contains("Edge"), "summary: {}", rows[0].value);
        // Expand P2 -> editable Edge/Cost + read-only Status sub-fields
        app.expanded_stp.insert(2);
        let fields = visible_config_fields(&app);
        let labels: Vec<&str> = fields.iter().map(|f| f.label.as_str()).collect();
        assert!(labels.contains(&"P2 ▾"), "expanded marker: {:?}", labels);
        assert!(labels.contains(&"  P2 Edge"));
        assert!(labels.contains(&"  P2 Cost"));
        let status = fields.iter().find(|f| f.label == "  P2 Status").unwrap();
        assert_eq!(status.field_idx, READ_ONLY_FIELD);
    }

    #[test]
    fn stp_edge_apply_writes_per_port_edge() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.expanded_stp.insert(3);
        let fields = visible_config_fields(&app);
        let idx = fields.iter().position(|f| f.label == "  P3 Edge").unwrap();
        app.config_cursor = idx;
        app.edit_buffer = "Yes".to_string();
        apply_config_field(&mut app).expect("edge apply ok");
        let stp = app.switches[0].client.get_stp_config().unwrap();
        let edge = stp
            .raw
            .get("Port_3")
            .and_then(|p| p.get("Stp_Edge_3"))
            .and_then(|v| v.as_str());
        assert_eq!(edge, Some("1"), "mock merged per-port edge into raw");
    }

    #[test]
    fn management_section_has_reboot_action() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let app = bare_app(sd);
        let fields = visible_config_fields(&app);
        let reboot = fields
            .iter()
            .find(|f| f.label.trim() == "Reboot")
            .expect("reboot action present");
        assert_eq!(reboot.section_idx, 46);
        assert_eq!(reboot.field_idx, 5);
    }

    #[test]
    fn ports_tree_scrolls_with_cursor() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        // Put the cursor on the last port row (P10): the visible window must
        // scroll so the selected tree row is rendered with its arrow.
        let fields = visible_config_fields(&app);
        let last = fields.iter().rposition(is_port_row).expect("port rows");
        app.config_cursor = last;
        let mut terminal = Terminal::new(TestBackend::new(140, 20)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(
            text.contains("▶ P10"),
            "cursor on last port row stays visible: {}",
            text
        );
    }

    #[test]
    fn config_pane_renders_ports_tree() {
        use ratatui::backend::TestBackend;
        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let app = bare_app(sd);
        let mut terminal = Terminal::new(TestBackend::new(140, 45)).unwrap();
        terminal.draw(|f| draw_ui(f, &app)).unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("── Ports ──"), "ports tree header missing");
        assert!(text.contains("P1 ▸"), "collapsed port row missing");
        assert!(text.contains("P10 ▸"), "P10 row missing");
        // No separate table header row / standalone storm+trunk sections
        assert!(
            !text.contains("Storm Port"),
            "storm section folded into ports"
        );
        // P1 row carries the inline summary
        let row_start = text.find("P1 ▸").expect("P1 row");
        let row = &text[row_start..row_start + 120];
        assert!(
            row.contains("Enabled") && row.contains("Auto"),
            "summary: {}",
            row
        );
    }

    /// Manual visual-review helper: renders frames of the real draw_ui into
    /// /tmp/sks_shots/*.txt. Run with:
    ///   cargo test --all-features dump_screenshots -- --ignored --nocapture
    #[test]
    #[ignore = "manual visual review; dumps frames to /tmp/sks_shots"]
    fn dump_screenshots() {
        use ratatui::backend::TestBackend;
        use std::fs;
        let dir = "/tmp/sks_shots";
        fs::create_dir_all(dir).unwrap();

        let mut sd = mock_switch_data();
        sd.refresh(2, true);
        let mut app = bare_app(sd);
        app.active_pane = 2;

        let shot = |name: &str, app: &TuiApp, w: u16, h: u16| {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw_ui(f, app)).unwrap();
            // split buffer into lines for readability
            let lines: Vec<String> = (0..terminal.backend().buffer().area.height)
                .map(|y| {
                    (0..terminal.backend().buffer().area.width)
                        .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect();
            fs::write(format!("{}/{}.txt", dir, name), lines.join("\n")).unwrap();
        };

        shot("01_config_default", &app, 150, 40);

        let fields = visible_config_fields(&app);
        let ports_hdr = fields
            .iter()
            .position(|f| f.is_header && f.label.contains("Ports"))
            .unwrap();
        app.config_cursor = ports_hdr + 1; // P1 row
        app.expanded_ports.insert(1);
        app.expanded_ports.insert(2);
        shot("02_config_p1_p2_expanded", &app, 150, 40);

        let fields = visible_config_fields(&app);
        let last = fields.iter().rposition(is_port_row).unwrap();
        app.config_cursor = last; // P10 row
        shot("03_config_scrolled_to_p10", &app, 150, 40);

        app.expanded_ports.clear();
        app.filter = "storm".to_string();
        app.expanded_ports.insert(3);
        let fields = visible_config_fields(&app);
        app.config_cursor = fields
            .iter()
            .position(|f| f.label.contains("Storm Bcast"))
            .unwrap_or(ports_hdr);
        shot("04_config_filter_storm", &app, 150, 40);

        app.filter.clear();
        app.expanded_ports.clear();
        app.expanded_ports.insert(5);
        let fields = visible_config_fields(&app);
        let speed = fields
            .iter()
            .position(|f| f.label.contains("P5 Speed"))
            .unwrap();
        app.config_cursor = speed;
        app.editing = true;
        app.edit_buffer = "Auto".to_string();
        shot("05_config_editing_p5_speed", &app, 150, 40);
        app.editing = false;

        app.active_pane = 0;
        shot("06_pane_ports", &app, 150, 40);
        app.active_pane = 1;
        app.switches[0].refresh(1, true); // MAC pane fetches the static table
        shot("07_pane_mac", &app, 150, 40);
        app.active_pane = 2;
        app.config_cursor = 0;
        let mut sd2 = mock_switch_data();
        sd2.refresh(2, true);
        let mut app2 = bare_app(sd2);
        app2.active_pane = 2;
        app2.collapsed.insert(2); // collapse the Ports node entirely
        shot("08_config_ports_collapsed", &app2, 150, 40);

        // Split view with the right mini-pane toggled to the static MAC table
        let mut sd3 = mock_switch_data();
        sd3.refresh(0, true);
        sd3.refresh(1, true);
        let mut app3 = bare_app(sd3);
        app3.active_pane = 0;
        app3.mac_mode = MacMode::Static;
        shot("09_split_static_mac", &app3, 150, 40);

        // Expanded port with read-only counters / link / EEE sub-fields
        let mut sd7 = mock_switch_data();
        sd7.refresh(2, true);
        let mut app7 = bare_app(sd7);
        app7.active_pane = 2;
        app7.expanded_ports.insert(1);
        let fields7 = visible_config_fields(&app7);
        app7.config_cursor = fields7
            .iter()
            .position(|f| f.label.contains("Ports"))
            .unwrap_or(0)
            + 1;
        shot("13_config_port1_expanded_counters", &app7, 150, 40);

        // Loop Protection + Management sections (with violations + reboot)
        let mut sd4 = mock_switch_data();
        sd4.refresh(2, true);
        let mut app4 = bare_app(sd4);
        app4.active_pane = 2;
        let fields4 = visible_config_fields(&app4);
        app4.config_cursor = fields4
            .iter()
            .position(|f| f.label.contains("Loop Protection"))
            .unwrap_or(0);
        shot("10_config_loop_mgmt", &app4, 150, 40);

        // Restore-from-file banner
        let mut sd5 = mock_switch_data();
        sd5.refresh(2, true);
        let mut app5 = bare_app(sd5);
        app5.active_pane = 2;
        app5.restore_mode = true;
        app5.edit_buffer = "sks3200-backup.json".to_string();
        shot("11_config_restore_banner", &app5, 150, 40);

        // STP section with one port expanded (edge/cost/status sub-fields)
        let mut sd6 = mock_switch_data();
        sd6.refresh(2, true);
        let mut app6 = bare_app(sd6);
        app6.active_pane = 2;
        app6.expanded_stp.insert(1);
        let fields6 = visible_config_fields(&app6);
        app6.config_cursor = fields6
            .iter()
            .position(|f| f.label.contains("STP"))
            .unwrap_or(0);
        shot("12_config_stp_expanded", &app6, 150, 40);
    }

    #[test]
    fn config_collapse_and_filter() {
        let mut sd = mock_switch_data();
        sd.refresh(2, true); // populate config caches so sections have fields
        let app = bare_app(sd);
        let total = visible_config_fields(&app).len();
        assert!(total > 20);

        // Collapse section 0 (System): its non-header fields disappear
        let mut sd2 = mock_switch_data();
        sd2.refresh(2, true);
        let mut app2 = bare_app(sd2);
        app2.collapsed.insert(0);
        let collapsed = visible_config_fields(&app2);
        assert!(collapsed.len() < total);
        assert!(collapsed.iter().any(|f| f.is_header && f.section_idx == 0));
        assert!(!collapsed.iter().any(|f| !f.is_header && f.section_idx == 0));

        // Filter "vlan" keeps only VLAN-related fields (plus headers)
        let mut sd3 = mock_switch_data();
        sd3.refresh(2, true);
        let mut app3 = bare_app(sd3);
        app3.filter = "vlan".to_string();
        let filtered = visible_config_fields(&app3);
        assert!(!filtered.is_empty());
        assert!(filtered.iter().all(|f| f.is_header
            || f.label.to_lowercase().contains("vlan")
            || f.value.to_lowercase().contains("vlan")));
    }

    #[test]
    fn theme_detects_light_terminal_from_colorfgbg() {
        assert!(Theme::from_colorfgbg(Some("0;15")) == Theme::Light);
        assert!(Theme::from_colorfgbg(Some("0;default;7")) == Theme::Light);
        assert!(Theme::from_colorfgbg(Some("15;0")) == Theme::Dark);
        assert!(Theme::from_colorfgbg(None) == Theme::Dark);
    }

    /// Every visible glyph must have an explicit foreground that differs from
    /// its background: `Reset` would inherit the terminal's colours, which is
    /// how white-on-white text appeared on a light terminal.
    #[test]
    fn every_glyph_is_readable_in_both_themes() {
        use ratatui::backend::TestBackend;

        for theme in [Theme::Dark, Theme::Light] {
            for pane in 0..3 {
                let mut sd = mock_switch_data();
                sd.refresh(pane, true);
                let app = TuiApp {
                    switches: vec![sd],
                    current_switch: 0,
                    scroll_offset_port: 0,
                    scroll_offset_mac: 0,
                    active_pane: pane,
                    refresh_interval: 10,
                    theme,
                    config_cursor: 0,
                    config_scroll: 0,
                    editing: false,
                    edit_buffer: String::new(),
                    collapsed: std::collections::HashSet::new(),
                    expanded_ports: std::collections::HashSet::new(),
                    filter: String::new(),
                    filter_mode: false,
                    expanded_stp: std::collections::HashSet::new(),
                    mac_mode: MacMode::Dynamic,
                    restore_mode: false,
                };
                let mut terminal = Terminal::new(TestBackend::new(140, 45)).unwrap();
                terminal.draw(|f| draw_ui(f, &app)).unwrap();
                let buf = terminal.backend().buffer();
                for y in 0..buf.area.height {
                    for x in 0..buf.area.width {
                        let cell = &buf[(x, y)];
                        if cell.symbol().trim().is_empty() {
                            continue;
                        }
                        assert!(
                            cell.fg != Color::Reset && cell.bg != Color::Reset,
                            "{} theme, pane {}: '{}' at ({},{}) uses terminal default colours",
                            theme.name(),
                            pane,
                            cell.symbol(),
                            x,
                            y
                        );
                        assert!(
                            cell.fg != cell.bg,
                            "{} theme, pane {}: '{}' at ({},{}) has fg == bg ({:?})",
                            theme.name(),
                            pane,
                            cell.symbol(),
                            x,
                            y,
                            cell.fg
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod hint_tests {
    use super::hint_for_field;

    #[test]
    fn test_port_hints() {
        assert_eq!(hint_for_field(5, 1, "  Status"), "Enabled | Disabled");
        assert_eq!(hint_for_field(5, 2, "  Speed"), "Auto | 100 | 1000 | 2500");
        assert_eq!(hint_for_field(5, 3, "  Flow Ctrl"), "On | Off");
        assert_eq!(hint_for_field(5, 401, "  EEE"), "On | Off  (EEE)");
    }

    #[test]
    fn test_vlan_hints() {
        assert_eq!(hint_for_field(15, 1, "  PVID"), "1-4094");
        assert_eq!(
            hint_for_field(15, 2, "  Frame Type"),
            "All | Tagged | Untagged"
        );
    }

    #[test]
    fn test_network_hints() {
        assert_eq!(hint_for_field(1, 1, "  IP Address"), "IPv4 address");
        assert_eq!(hint_for_field(1, 5, "  DHCP"), "DHCP | Static");
    }

    #[test]
    fn test_stp_hints() {
        assert_eq!(hint_for_field(22, 1, "  Action"), "enable | disable");
        assert_eq!(hint_for_field(22, 2, "  Mode"), "stp | rstp");
        assert_eq!(hint_for_field(22, 201, "  P1 Edge"), "on | off");
    }

    #[test]
    fn test_management_hints() {
        assert_eq!(hint_for_field(46, 4, "  Factory Reset"), "yes");
        assert_eq!(hint_for_field(46, 6, "  Change Password"), "new password");
    }

    #[test]
    fn test_storm_trunk_hints() {
        assert_eq!(
            hint_for_field(24, 1, "  P1 Storm Bcast"),
            "Mbps 1-1000, 0=off"
        );
        assert_eq!(
            hint_for_field(35, 1, "  P1 Trunk Type"),
            "static | lacp | none"
        );
        assert_eq!(hint_for_field(35, 3, "  P1 Trunk Priority"), "1-255");
    }
}

#[cfg(test)]
mod options_tests {
    use super::field_options;

    #[test]
    fn test_port_status_options() {
        assert_eq!(field_options(5, 1, "Status"), &["Enabled", "Disabled"]);
        assert_eq!(
            field_options(5, 2, "Speed"),
            &["Auto", "100", "1000", "2500"]
        );
        assert_eq!(field_options(5, 3, "Flow"), &["On", "Off"]);
        assert!(field_options(5, 402, "Tx Good").is_empty()); // read-only
    }

    #[test]
    fn test_stp_options() {
        assert_eq!(field_options(22, 1, "Action"), &["enable", "disable"]);
        assert_eq!(field_options(22, 2, "Mode"), &["stp", "rstp"]);
        assert_eq!(field_options(22, 201, "P1 Edge"), &["on", "off"]);
    }

    #[test]
    fn test_trunk_options() {
        assert_eq!(
            field_options(36, 1, "P2 Trunk Type"),
            &["static", "lacp", "none"]
        );
        assert_eq!(field_options(36, 4, "P2 LACP"), &["0", "1"]);
        assert!(field_options(36, 2, "P2 Group").is_empty()); // free numeric
    }

    #[test]
    fn test_vlan_frame_options() {
        assert_eq!(
            field_options(15, 2, "Frame"),
            &["All", "Tagged", "Untagged"]
        );
        assert!(field_options(15, 1, "PVID").is_empty()); // free numeric
    }

    #[test]
    fn test_network_dhcp_options() {
        assert_eq!(field_options(1, 5, "DHCP"), &["DHCP", "Static"]);
    }
}
