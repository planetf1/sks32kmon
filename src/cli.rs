use std::path::Path;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use colored::*;

use crate::api::ApiClient;
use crate::config::{self, SwitchTarget};

#[cfg(feature = "tui")]
use crate::tui;
use crate::write_models::*;

// ---------------------------------------------------------------------------
// CLI argument definition
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "sks3200",
    about = "Manage XikeStor SKS3200-8E2X switches",
    version,
    long_about = concat!(
        "Manage XikeStor SKS3200-8E2X switches (CLI + TUI).\n\n",
        "Switches can be pre-configured in ~/.config/sks3200/config.toml.\n",
        "When no --switch is given, ALL configured switches are queried.\n",
        "Use -s <name> to target specific switches by config name or IP.\n\n",
        "Examples:\n",
        "  sks3200 show all                          Full status of all switches\n",
        "  sks3200 -s office show ports              Ports on one switch\n",
        "  sks3200 -s office set port 6 --speed 2500 --flow on\n",
        "  sks3200 -s office set vlan 6 --pvid 20    Move port 6 to VLAN 20\n",
        "  sks3200 -s office set storm 7 --broadcast 100\n",
        "  sks3200 -s office set trunk 7 --trunk-type static --group 0\n",
        "  sks3200 --mock set port 1 --status disabled   Safe dry run (no switch touched)\n",
        "  sks3200 -s office set port 1 --status disabled --dry-run  Preview only\n",
        "  sks3200 monitor                           TUI dashboard\n\n",
        "Constrained options show [possible values: ...] in --help for each subcommand."
    )
)]
pub struct Args {
    /// Switch names or IPs (from config, or ad-hoc). Repeatable, comma-separated.
    /// Defaults to all configured switches if omitted.
    #[arg(
        short = 's',
        long = "switch",
        env = "SKS3200_HOST",
        value_delimiter = ','
    )]
    pub switches: Vec<String>,

    /// Path to config file (default: ~/.config/sks3200/config.toml)
    #[arg(short = 'c', long = "config")]
    pub config: Option<String>,

    /// Login username (fallback for ad-hoc switches not in config)
    #[arg(short = 'u', long = "user")]
    pub user: Option<String>,

    /// Login password (fallback for ad-hoc switches not in config)
    #[arg(short = 'p', long = "password", env = "SKS3200_PASSWORD")]
    pub password: Option<String>,

    /// Output raw JSON
    #[arg(short = 'j', long = "json", global = true)]
    pub json: bool,

    /// Preview write operations without applying (mock only, no real changes)
    #[arg(long = "dry-run", global = true)]
    pub dry_run: bool,

    /// Skip confirmation prompts for destructive operations
    #[arg(long = "yes", short = 'y', global = true)]
    pub yes: bool,

    /// Force mock mode for all commands (safe sandbox for testing)
    #[arg(long = "mock")]
    pub mock: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show switch state (read-only queries)
    #[command(subcommand)]
    Show(ShowCommand),

    /// Configure switch settings
    #[command(subcommand)]
    Set(SetCommand),

    /// Clear runtime state
    #[command(subcommand)]
    Clear(ClearCommand),

    /// Save running config to startup
    Save,

    /// Backup configuration to a file (or stdout)
    Backup {
        /// Output file path (defaults to stdout)
        #[arg(short = 'o', long = "output")]
        output: Option<String>,
    },

    /// Restore configuration from a backup file
    Restore {
        /// Path to backup JSON file
        file: String,
    },

    /// Reboot the switch (requires --yes)
    Reboot,

    /// Factory reset the switch (requires --yes, DESTRUCTIVE!)
    FactoryReset,

    /// Launch TUI dashboard (live monitoring)
    #[cfg(feature = "tui")]
    Monitor {
        /// Use mock mode instead of connecting to real switch
        #[arg(long)]
        mock: bool,

        /// Refresh interval in seconds (default: 10s, min: 3s)
        #[arg(short = 'i', long = "interval")]
        interval: Option<u64>,
    },

    /// Generate a sample config file template (prints to stdout)
    ConfigInit,
}

// ---------------------------------------------------------------------------
// Nested subcommand enums
// ---------------------------------------------------------------------------

/// Show switch state
#[derive(Subcommand, Debug)]
pub enum ShowCommand {
    /// System information (temperature, IP, MAC, firmware)
    Status,
    /// Port status and settings
    Ports,
    /// Port traffic statistics
    Statistics {
        /// Continuously refresh
        #[arg(short = 'w', long = "watch")]
        watch: bool,

        /// Refresh interval in seconds when watching (default: 5s, minimum 3s)
        #[arg(short = 'i', long = "interval")]
        interval: Option<u64>,
    },
    /// Dynamic MAC address table (optionally filtered by VLAN or MAC substring)
    Mac {
        /// Filter by VLAN ID
        #[arg(long)]
        vlan: Option<u32>,
        /// Filter by MAC address substring
        #[arg(long)]
        search: Option<String>,
    },
    /// Static MAC address table
    StaticMac,
    /// Show ports that are members of a VLAN (update_port_id_list.json)
    VlanPorts {
        /// VLAN ID
        #[arg(long)]
        vlan: u32,
    },
    /// Link aggregation / trunk status
    Trunk,
    /// VLAN configuration
    Vlan,
    /// Tagged VLAN database (tag_vlan.json)
    TagVlan,
    /// Spanning Tree Protocol status
    Stp,
    /// Loop protection status
    Loop,
    /// IGMP snooping configuration
    Igmp,
    /// Storm control configuration
    Storm,
    /// Port mirror configuration
    Mirror,
    /// Network settings (IP, gateway, DNS)
    Network,
    /// IGMP querier entries (igmp_query_config.json)
    IgmpQuerier,
    /// IGMP static router ports (igmp_rp_config.json)
    IgmpRouter,
    /// EEE (Energy Efficient Ethernet) per-port config
    Eee,
    /// VLAN id list (get_vlan_list.json)
    VlanList,
    /// Show all information at once
    All,
}

/// Configure switch settings
#[derive(Subcommand, Debug)]
pub enum SetCommand {
    /// Configure port (status, speed, flow control)
    Port {
        /// Port number (1-10)
        port: u32,
        /// Port admin status: enabled or disabled
        #[arg(long, value_parser = ["enabled", "disabled"])]
        status: Option<String>,
        /// Speed/duplex: auto, 10, 100, 1000, 2500, 10000
        #[arg(long, value_parser = ["auto", "10", "100", "1000", "2500", "10000"])]
        speed: Option<String>,
        /// Flow control: on or off
        #[arg(long, value_parser = ["on", "off"])]
        flow: Option<String>,
    },
    /// Set device description
    Description {
        /// New description text
        text: String,
    },
    /// Configure VLAN per-port (PVID, frame type)
    Vlan {
        /// Port number (1-10)
        port: u32,
        /// Port VLAN ID (1-4094)
        #[arg(long)]
        pvid: Option<u32>,
        /// Frame type: all, tagged, untagged
        #[arg(long, value_parser = ["all", "tagged", "untagged"])]
        frame_type: Option<String>,
    },
    /// Configure tagged VLAN database entry (tag_vlan.json)
    TagVlan {
        /// VLAN ID (1-4094)
        vid: u32,
        /// Comma-separated ports to carry tagged, e.g. 2,7,8
        #[arg(long)]
        tagged: Option<String>,
        /// Comma-separated ports to carry untagged (access)
        #[arg(long)]
        untagged: Option<String>,
        /// Delete this VLAN entry instead of updating
        #[arg(long)]
        delete: bool,
    },
    /// Configure IGMP snooping
    Igmp {
        /// IGMP snooping: on or off
        #[arg(long, value_parser = ["on", "off"])]
        snooping: Option<String>,
        /// Fast leave: on or off
        #[arg(long, value_parser = ["on", "off"])]
        fast_leave: Option<String>,
        /// Report flood: on or off
        #[arg(long, value_parser = ["on", "off"])]
        report_flood: Option<String>,
    },
    /// Update IPv4 network settings
    Network {
        /// IP address
        #[arg(long)]
        ip: Option<String>,
        /// Netmask
        #[arg(long)]
        mask: Option<String>,
        /// Gateway IP
        #[arg(long)]
        gateway: Option<String>,
        /// DNS server
        #[arg(long)]
        dns: Option<String>,
        /// Enable DHCP: on or off
        #[arg(long, value_parser = ["on", "off"])]
        dhcp: Option<String>,
        /// Auto DNS (from DHCP): on or off. Independent of --dhcp since 0.1.11;
        /// if omitted, follows --dhcp for backwards compatibility
        #[arg(long, value_parser = ["on", "off"])]
        auto_dns: Option<String>,
    },
    /// Configure storm control per port
    Storm {
        /// Port number (1-10)
        port: u32,
        /// Broadcast rate limit (Mbps, 1-1000, 0 to disable)
        #[arg(long, default_value_t = 0)]
        broadcast: u32,
        /// Multicast rate limit (Mbps)
        #[arg(long, default_value_t = 0)]
        multicast: u32,
        /// Unicast rate limit (Mbps)
        #[arg(long, default_value_t = 0)]
        unicast: u32,
        /// Unknown multicast rate limit (Mbps)
        #[arg(long, default_value_t = 0)]
        unmcast: u32,
    },
    /// Configure Spanning Tree Protocol
    Stp {
        /// Global action: enable or disable
        #[arg(long, value_parser = ["enable", "disable"])]
        action: Option<String>,
        /// STP mode: stp or rstp
        #[arg(long, value_parser = ["stp", "rstp"])]
        mode: Option<String>,
        /// Port number for per-port settings (1-10)
        #[arg(long)]
        port: Option<u32>,
        /// Per-port edge (PortFast) flag: on or off (needs --port)
        #[arg(long, value_parser = ["on", "off"])]
        edge: Option<String>,
        /// Per-port path cost (needs --port)
        #[arg(long)]
        cost: Option<u32>,
    },
    /// Configure port mirroring
    Mirror {
        /// Monitor port ID (0 to disable mirroring, 1-10 to set destination)
        #[arg(long)]
        monitor_port: Option<u32>,
        /// Ports with ingress mirroring enabled (comma-separated, e.g. "1,3,5")
        #[arg(long)]
        source_ingress: Option<String>,
        /// Ports with egress mirroring enabled (comma-separated)
        #[arg(long)]
        source_egress: Option<String>,
    },
    /// Configure trunk/LACP per-port
    Trunk {
        /// Port number (1-10)
        port: u32,
        /// Trunk type: static, lacp, or none
        #[arg(long = "trunk-type", value_parser = ["static", "lacp", "none"])]
        trunk_type: Option<String>,
        /// Aggregation group index (0-15)
        #[arg(long)]
        group: Option<u32>,
        /// Port priority (1-255, default 128)
        #[arg(long)]
        priority: Option<u32>,
        /// LACP timeout (0 = long, 1 = short)
        #[arg(long)]
        lacp_timeout: Option<u32>,
        /// LACP system priority (0-65535) — global setting
        #[arg(long)]
        system_priority: Option<u32>,
    },
    /// Configure loop protection
    LoopProtection {
        /// Enable loop detection
        #[arg(long, value_parser = ["true", "false", "on", "off", "1", "0"])]
        enable: Option<String>,
        /// Detection interval in seconds
        #[arg(long)]
        interval: Option<u32>,
        /// Recovery time in seconds
        #[arg(long)]
        recover: Option<u32>,
    },
    /// Manage IGMP querier entries
    IgmpQuerier {
        /// VLAN ID
        #[arg(long)]
        vlan: u32,
        /// IGMP version (2 or 3)
        #[arg(long, value_parser = ["2", "3"])]
        version: String,
        /// Protocol type (e.g. "igmp")
        #[arg(long, default_value = "igmp")]
        protocol: String,
        /// Query source IP address
        #[arg(long)]
        query_ip: String,
        /// Delete this querier entry instead of adding
        #[arg(long)]
        delete: bool,
    },
    /// Manage IGMP static router ports
    IgmpRouter {
        /// VLAN ID
        #[arg(long)]
        vlan: u32,
        /// Port number (1-10)
        #[arg(long)]
        port: u32,
        /// Delete this router port instead of adding
        #[arg(long)]
        delete: bool,
    },
    /// Toggle EEE (Energy Efficient Ethernet) on a port
    Eee {
        /// Port number (1-10)
        port: u32,
        /// EEE state: on or off
        #[arg(long, value_parser = ["on", "off"])]
        state: String,
    },
    /// Change the admin password
    Password {
        /// New password
        new_password: String,
    },
    /// Manage static MAC entries
    StaticMac {
        /// MAC address (e.g. aa:bb:cc:dd:ee:ff)
        #[arg(long)]
        mac: Option<String>,
        /// Port number (1-10)
        #[arg(long)]
        port: Option<u32>,
        /// VLAN ID
        #[arg(long)]
        vlan: Option<u32>,
        /// Delete this MAC entry (needs --mac and --vlan)
        #[arg(long)]
        delete: bool,
        /// Clear all static MAC entries
        #[arg(long)]
        clear: bool,
    },
}

/// Clear runtime state
#[derive(Subcommand, Debug)]
pub enum ClearCommand {
    /// Clear port statistics counters
    Statistics,
    /// Clear dynamic MAC address table
    Mac,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run(args: Args) -> Result<()> {
    // Config init doesn't need switch connections
    if let Command::ConfigInit = &args.command {
        print!("{}", config::generate_template());
        return Ok(());
    }

    // 1. Load config
    let config = match &args.config {
        Some(path) => {
            let p = Path::new(path);
            if p.exists() {
                Some(config::load_config_file(p)?)
            } else {
                eprintln!("Config file not found: {}", path);
                None
            }
        }
        None => config::load_default_config(),
    };

    // 2. Resolve switch targets
    let is_mock_run = args.mock
        || match &args.command {
            #[cfg(feature = "tui")]
            Command::Monitor { mock, .. } => *mock,
            #[allow(unreachable_patterns)]
            _ => false,
        };
    let targets = match config::resolve_switches(
        &args.switches,
        args.user.as_deref(),
        args.password.as_deref(),
        &config,
    ) {
        Ok(t) => t,
        Err(e) => {
            if is_mock_run {
                vec![SwitchTarget {
                    name: "mock-switch".to_string(),
                    host: "mock.local".to_string(),
                    user: "admin".to_string(),
                    password: "password".to_string(),
                }]
            } else {
                return Err(e);
            }
        }
    };

    // 3. Dispatch
    match &args.command {
        #[cfg(feature = "tui")]
        Command::Monitor { mock, interval } => {
            tui::run_tui(&targets, *mock, *interval)?;
        }
        cmd => {
            for (i, target) in targets.iter().enumerate() {
                if i > 0 {
                    println!();
                }
                // Client selection: real by default, --mock for sandbox, --dry-run for safe preview
                let use_mock = args.mock || (args.dry_run && is_write_command(cmd));

                let client = if use_mock {
                    if args.mock {
                        eprintln!("{} Mock mode — no real switch affected.", "◌".yellow());
                    } else if args.dry_run {
                        eprintln!(
                            "{} Dry run — showing what would be sent without applying.",
                            "◌".yellow()
                        );
                    }
                    ApiClient::connect_mock(&target.host, &target.user, &target.password)?
                } else {
                    ApiClient::connect_real(&target.host, &target.user, &target.password)?
                };
                run_command_on(cmd, &client, args.json, args.yes, target)?;
            }
        }
    }

    Ok(())
}

/// Determine if a command modifies switch state.
fn is_write_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Set { .. }
            | Command::Clear { .. }
            | Command::Save
            | Command::Restore { .. }
            | Command::Reboot
            | Command::FactoryReset
    )
}

/// Run a single command against one connected switch.
fn run_command_on(
    cmd: &Command,
    client: &ApiClient,
    json: bool,
    yes: bool,
    target: &SwitchTarget,
) -> Result<()> {
    if !json {
        // Print switch header when it has a friendly name or in multi-switch mode
        let label = if target.name != target.host {
            format!("{} ({})", target.name.cyan().bold(), target.host)
        } else {
            target.host.clone()
        };
        println!("═══ {} ═══", label);
    }

    match cmd {
        Command::Show(sc) => match sc {
            ShowCommand::Status => cmd_status(client, json),
            ShowCommand::Ports => cmd_ports(client, json),
            ShowCommand::Statistics { watch, interval } => {
                cmd_statistics(client, json, *watch, *interval)
            }
            ShowCommand::Mac { vlan, search } => cmd_mac(client, json, *vlan, search.as_deref()),
            ShowCommand::StaticMac => cmd_static_mac(client, json),
            ShowCommand::VlanPorts { vlan } => cmd_vlan_ports(client, json, *vlan),
            ShowCommand::Trunk => cmd_trunk(client, json),
            ShowCommand::Vlan => cmd_vlan(client, json),
            ShowCommand::TagVlan => cmd_tag_vlan(client, json),
            ShowCommand::Stp => cmd_stp(client, json),
            ShowCommand::Loop => cmd_loop(client, json),
            ShowCommand::Igmp => cmd_igmp(client, json),
            ShowCommand::Storm => cmd_storm(client, json),
            ShowCommand::Mirror => cmd_mirror(client, json),
            ShowCommand::Network => cmd_network(client, json),
            ShowCommand::IgmpQuerier => cmd_igmp_querier(client, json),
            ShowCommand::IgmpRouter => cmd_igmp_router(client, json),
            ShowCommand::Eee => cmd_eee(client, json),
            ShowCommand::VlanList => cmd_vlan_list(client, json),
            ShowCommand::All => cmd_all(client, json),
        },
        Command::Set(sc) => match sc {
            SetCommand::Port {
                port,
                status,
                speed,
                flow,
            } => cmd_port_set(
                client,
                json,
                *port,
                status.as_deref(),
                speed.as_deref(),
                flow.as_deref(),
            ),
            SetCommand::Description { text } => cmd_description_set(client, json, text),
            SetCommand::Vlan {
                port,
                pvid,
                frame_type,
            } => cmd_vlan_set(client, json, *port, *pvid, frame_type.as_deref()),
            SetCommand::TagVlan {
                vid,
                tagged,
                untagged,
                delete,
            } => cmd_tag_vlan_set(
                client,
                json,
                *vid,
                tagged.as_deref(),
                untagged.as_deref(),
                *delete,
            ),
            SetCommand::Igmp {
                snooping,
                fast_leave,
                report_flood,
            } => cmd_igmp_set(
                client,
                json,
                snooping.as_deref(),
                fast_leave.as_deref(),
                report_flood.as_deref(),
            ),
            SetCommand::Network {
                ip,
                mask,
                gateway,
                dns,
                dhcp,
                auto_dns,
            } => cmd_network_set(
                client,
                json,
                ip.as_deref(),
                mask.as_deref(),
                gateway.as_deref(),
                dns.as_deref(),
                dhcp.as_deref(),
                auto_dns.as_deref(),
            ),
            SetCommand::Storm {
                port,
                broadcast,
                multicast,
                unicast,
                unmcast,
            } => cmd_storm_set(
                client, json, *port, *broadcast, *multicast, *unicast, *unmcast,
            ),
            SetCommand::Stp {
                action,
                mode,
                port,
                edge,
                cost,
            } => cmd_stp_set(
                client,
                json,
                yes,
                action.as_deref(),
                mode.as_deref(),
                *port,
                edge.as_deref(),
                *cost,
            ),
            SetCommand::Mirror {
                monitor_port,
                source_ingress,
                source_egress,
            } => cmd_mirror_set(
                client,
                json,
                monitor_port,
                source_ingress.as_deref(),
                source_egress.as_deref(),
            ),
            SetCommand::Trunk {
                port,
                trunk_type,
                group,
                priority,
                lacp_timeout,
                system_priority,
            } => cmd_trunk_set(
                client,
                json,
                *port,
                trunk_type.as_deref(),
                *group,
                *priority,
                *lacp_timeout,
                *system_priority,
            ),
            SetCommand::LoopProtection {
                enable,
                interval,
                recover,
            } => cmd_loop_protection_set(client, json, enable.as_deref(), *interval, *recover),
            SetCommand::IgmpQuerier {
                vlan,
                version,
                protocol,
                query_ip,
                delete,
            } => cmd_igmp_querier_set(client, json, *vlan, version, protocol, query_ip, *delete),
            SetCommand::IgmpRouter { vlan, port, delete } => {
                cmd_igmp_router_set(client, json, *vlan, *port, *delete)
            }
            SetCommand::Eee { port, state } => cmd_eee_set(client, json, *port, state),
            SetCommand::Password { new_password } => cmd_password_set(client, json, new_password),
            SetCommand::StaticMac {
                mac,
                port,
                vlan,
                delete,
                clear,
            } => cmd_static_mac_set(client, json, mac.as_deref(), *port, *vlan, *delete, *clear),
        },
        Command::Clear(cc) => match cc {
            ClearCommand::Statistics => cmd_statistics_clear(client, json),
            ClearCommand::Mac => cmd_mac_clear(client, json),
        },
        Command::Save => cmd_config_save(client, json),
        Command::Backup { output } => cmd_backup(client, json, output.as_deref()),
        Command::Restore { file } => cmd_restore(client, json, file, yes),
        Command::Reboot => cmd_reboot(client, json, yes),
        Command::FactoryReset => cmd_factory_reset(client, json, yes),

        Command::ConfigInit => unreachable!(),
        #[cfg(feature = "tui")]
        Command::Monitor { .. } => unreachable!(),
    }
}

// ===========================================================================
// Command implementation functions (each takes one ApiClient)
// ===========================================================================

fn cmd_status(client: &ApiClient, json: bool) -> Result<()> {
    let info = client.get_system_info()?;
    let net = client.get_network_settings().ok();

    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }

    println!("{}", "╌".repeat(50));
    println!(" {}  {}", "SKS3200-8E2X".bold().white(), info.des.cyan());
    println!("{}", "╌".repeat(50));
    println!("  {:<18}  {}", "Firmware:", info.fw_ver);
    println!("  {:<18}  {}", "Hardware:", info.hw_ver);
    println!("  {:<18}  {}", "MAC Address:", info.sys_macaddr);
    println!("  {:<18}  {}", "IP Address:", info.sys_ipv4);
    let temp_val: u32 = info.temperature.parse().unwrap_or(0);
    let (temp_icon, temp_colored) = if temp_val >= 68 {
        ("🔥", info.temperature.red().bold())
    } else if temp_val >= 58 {
        ("♨", info.temperature.yellow())
    } else if temp_val >= 48 {
        ("☕", info.temperature.green())
    } else {
        ("❄", info.temperature.cyan())
    };
    println!("  {:<18}  {} {}°C", "Temperature:", temp_icon, temp_colored);

    if let Some(net) = net {
        println!("  {:<18}  {}", "Netmask:", net.netmask);
        println!("  {:<18}  {}", "Gateway:", net.gateway);
        println!("  {:<18}  {}", "DNS:", net.dns_server);
        println!(
            "  {:<18}  {}",
            "DHCP:",
            if net.dhcp_enabled == "1" {
                "Enabled"
            } else {
                "Static"
            }
        );
    }

    Ok(())
}

fn cmd_ports(client: &ApiClient, json: bool) -> Result<()> {
    let ports = client.get_port_settings()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&ports)?);
        return Ok(());
    }

    println!(
        " {}  Mode: {}  Active: {}/{}",
        "PORT SETTINGS".bold().white(),
        ports.port_mode,
        ports.active_port_count().to_string().green(),
        ports.port_num
    );
    println!("{}", "╌".repeat(90));
    println!(
        " {} {} {} {} {} {}",
        pad_str("Port", 7),
        pad_str("Status", 10),
        pad_str("Actual Speed", 20),
        pad_str("Config", 20),
        pad_str("Flow Ctrl", 12),
        pad_str("EEE", 10),
    );
    println!("{}", "─".repeat(90));

    for p in ports.ports() {
        let port_str = pad_str(format!("Port {}", p.port_id), 7).bold().to_string();
        let (status_bullet, status_str): (&str, String) = if p.port_status != "Enabled" {
            ("⊘", pad_str("Disabled", 9).red().to_string())
        } else if p.spd_duplex_actual == "Link Down" {
            ("○", pad_str("Down", 9).dimmed().to_string())
        } else {
            ("●", pad_str("Up", 9).green().bold().to_string())
        };
        let speed_str: String = if p.spd_duplex_actual == "Link Down" {
            pad_str(&p.spd_duplex_actual, 20).dimmed().to_string()
        } else if p.spd_duplex_actual.contains("10G") {
            pad_str(&p.spd_duplex_actual, 20)
                .magenta()
                .bold()
                .to_string()
        } else if p.spd_duplex_actual.contains("2500M") {
            pad_str(&p.spd_duplex_actual, 20).cyan().bold().to_string()
        } else {
            pad_str(&p.spd_duplex_actual, 20).green().to_string()
        };
        let config_str = pad_str(&p.spd_duplex_cfg, 20);
        let flow_str: String = if p.flow_ctrl_actual == "On" {
            pad_str("On", 12).green().to_string()
        } else {
            pad_str("Off", 12).yellow().to_string()
        };
        let eee_str: String = match p.eee_status.as_str() {
            "eee_active" => pad_str("Active", 10).green().to_string(),
            "eee_inactive" => pad_str("Inactive", 10).yellow().to_string(),
            _ => pad_str("N/A", 10).dimmed().to_string(),
        };

        println!(
            " {} {} {} {} {} {} {}",
            status_bullet, port_str, status_str, speed_str, config_str, flow_str, eee_str,
        );
    }

    Ok(())
}

// Default and floor chosen to be gentle on the embedded switch web server:
// 2s polling of port statistics has caused it to freeze on real hardware.
const WATCH_DEFAULT_INTERVAL_SECS: u64 = 5;
const WATCH_MIN_INTERVAL_SECS: u64 = 3;

/// Effective `show statistics --watch` interval in seconds.
pub fn watch_interval(requested: Option<u64>) -> u64 {
    requested
        .unwrap_or(WATCH_DEFAULT_INTERVAL_SECS)
        .max(WATCH_MIN_INTERVAL_SECS)
}

fn cmd_statistics(
    client: &ApiClient,
    json: bool,
    watch: bool,
    interval: Option<u64>,
) -> Result<()> {
    let poll_interval = watch_interval(interval);
    if interval.is_some_and(|i| i < WATCH_MIN_INTERVAL_SECS) {
        eprintln!(
            "Warning: interval clamped to {}s to prevent switch web server freeze.",
            WATCH_MIN_INTERVAL_SECS
        );
    }
    let mut prev_stats: Option<crate::models::PortStatisticsResponse> = None;
    let mut prev_time: Option<std::time::Instant> = None;

    loop {
        let stats = client.get_port_statistics()?;
        let now = std::time::Instant::now();

        if json {
            println!("{}", serde_json::to_string_pretty(&stats)?);
            if !watch {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(poll_interval));
            continue;
        }

        if watch {
            // Clear screen and move cursor to top left
            print!("\x1B[2J\x1B[1;1H");
        }

        if watch {
            println!(
                " {}  (refresh: {}s, press Ctrl+C to stop)",
                "PORT TRAFFIC & RATES".bold().white(),
                poll_interval
            );
            println!("{}", "╌".repeat(110));
            println!(
                " {} {} {} {} {} {} {} {}",
                pad_str("Port", 7),
                pad_str("Status", 10),
                pad_str("Tx/s", 12),
                pad_str("Rx/s", 12),
                pad_str("Tx Total", 16),
                pad_str("Rx Total", 16),
                pad_str("Tx Err", 12),
                pad_str("Rx Err", 12),
            );
            println!("{}", "─".repeat(110));

            let ports = stats.ports();
            let dt = prev_time
                .map(|t| now.duration_since(t).as_secs_f64())
                .unwrap_or(0.0);

            for (i, p) in ports.iter().enumerate() {
                let port_str = pad_str(format!("Port {}", p.port_id), 7).bold().to_string();
                let status_str: String = if p.link_status == "Link Down" {
                    pad_str("Down", 10).dimmed().to_string()
                } else {
                    pad_str("Up", 10).green().bold().to_string()
                };

                let (tx_rate_str, rx_rate_str) = if let (Some(prev), true) = (&prev_stats, dt > 0.0)
                {
                    let prev_ports = prev.ports();
                    if let Some(prev_p) = prev_ports.get(i) {
                        let curr_tx: u64 = p.tx_good_pkt.parse().unwrap_or(0);
                        let prev_tx: u64 = prev_p.tx_good_pkt.parse().unwrap_or(0);
                        let curr_rx: u64 = p.rx_good_pkt.parse().unwrap_or(0);
                        let prev_rx: u64 = prev_p.rx_good_pkt.parse().unwrap_or(0);

                        let tx_rate = (curr_tx.saturating_sub(prev_tx) as f64 / dt).round() as u64;
                        let rx_rate = (curr_rx.saturating_sub(prev_rx) as f64 / dt).round() as u64;

                        (
                            pad_str(format_rate_val(tx_rate), 12).cyan().to_string(),
                            pad_str(format_rate_val(rx_rate), 12).cyan().to_string(),
                        )
                    } else {
                        (
                            pad_str("─", 12).dimmed().to_string(),
                            pad_str("─", 12).dimmed().to_string(),
                        )
                    }
                } else {
                    (
                        pad_str("─", 12).dimmed().to_string(),
                        pad_str("─", 12).dimmed().to_string(),
                    )
                };

                let tx_good = pad_str(format_num(&p.tx_good_pkt), 16);
                let rx_good = pad_str(format_num(&p.rx_good_pkt), 16);
                let tx_bad = pad_str(format_num(&p.tx_bad_pkt), 12);
                let rx_bad = pad_str(format_num(&p.rx_bad_pkt), 12);

                println!(
                    " {} {} {} {} {} {} {} {}",
                    port_str,
                    status_str,
                    tx_rate_str,
                    rx_rate_str,
                    tx_good,
                    rx_good,
                    tx_bad,
                    rx_bad,
                );
            }

            prev_stats = Some(stats);
            prev_time = Some(now);
        } else {
            println!(" {}", "PORT STATISTICS".bold().white());
            println!("{}", "╌".repeat(100));
            println!(
                " {} {} {} {} {} {}",
                pad_str("Port", 7),
                pad_str("Status", 16),
                pad_str("Tx Good", 16),
                pad_str("Tx Bad", 16),
                pad_str("Rx Good", 16),
                pad_str("Rx Bad", 16),
            );
            println!("{}", "─".repeat(100));

            for p in stats.ports() {
                let port_str = pad_str(format!("Port {}", p.port_id), 7).bold().to_string();
                let status_str: String = if p.link_status == "Link Down" {
                    pad_str(&p.link_status, 16).dimmed().to_string()
                } else {
                    pad_str(&p.link_status, 16).green().bold().to_string()
                };
                let tx_good = pad_str(format_num(&p.tx_good_pkt), 16);
                let tx_bad = if p.tx_bad_pkt == "0" {
                    pad_str("0", 16).dimmed().to_string()
                } else {
                    pad_str(format_num(&p.tx_bad_pkt), 16).red().to_string()
                };
                let rx_good = pad_str(format_num(&p.rx_good_pkt), 16);
                let rx_bad = if p.rx_bad_pkt == "0" {
                    pad_str("0", 16).dimmed().to_string()
                } else {
                    pad_str(format_num(&p.rx_bad_pkt), 16).red().to_string()
                };

                println!(
                    " {} {} {} {} {} {}",
                    port_str, status_str, tx_good, tx_bad, rx_good, rx_bad,
                );
            }
        }

        if !watch {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(poll_interval));
    }

    Ok(())
}

fn cmd_mac(client: &ApiClient, json: bool, vlan: Option<u32>, search: Option<&str>) -> Result<()> {
    let entries = if vlan.is_some() || search.is_some() {
        client.search_mac_entries(search, vlan.as_ref().map(|v| v.to_string()).as_deref())?
    } else {
        client.get_dynamic_mac_entries()?
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }

    let filter_desc = match (vlan, search) {
        (Some(v), Some(s)) => format!(" (vlan={}, mac~{})", v, s),
        (Some(v), None) => format!(" (vlan={})", v),
        (None, Some(s)) => format!(" (mac~{})", s),
        (None, None) => String::new(),
    };
    println!(
        " {}  {} entries{}",
        "DYNAMIC MAC TABLE".bold().white(),
        entries.len().to_string().cyan(),
        filter_desc
    );
    println!("{}", "╌".repeat(90));
    println!(
        " {:<3} {:<22} {:<6} {:<6} {:<10}",
        "#", "MAC Address", "VLAN", "Port", "Age"
    );
    println!("{}", "─".repeat(90));

    for (i, e) in entries.iter().enumerate() {
        let age_display = if e.age_timer >= 60 {
            format!("{}m {:02}s", e.age_timer / 60, e.age_timer % 60)
        } else {
            format!("{}s", e.age_timer)
        };
        println!(
            " {:<3} {:<22} {:<6} {:<6} {:<10}",
            i + 1,
            e.mac_addr,
            e.vlan_id,
            e.port_id,
            age_display,
        );
    }

    Ok(())
}

fn cmd_static_mac(client: &ApiClient, json: bool) -> Result<()> {
    let entries = client.get_static_mac_entries()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }

    println!(
        " {}  {} entries",
        "STATIC MAC TABLE".bold().white(),
        entries.len().to_string().cyan()
    );
    println!("{}", "╌".repeat(60));
    println!(
        " {:<3} {:<22} {:<6} {:<6}",
        "#", "MAC Address", "VLAN", "Port"
    );
    println!("{}", "─".repeat(60));

    for (i, e) in entries.iter().enumerate() {
        println!(
            " {:<3} {:<22} {:<6} {:<6}",
            i + 1,
            e.mac_addr,
            e.vlan_id,
            e.port_id
        );
    }

    Ok(())
}

fn cmd_trunk(client: &ApiClient, json: bool) -> Result<()> {
    let trunk = client.get_trunk_config()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&trunk)?);
        return Ok(());
    }

    println!(
        " {}  System Priority: {}",
        "LINK AGGREGATION".bold().white(),
        trunk.system_priority
    );
    println!("{}", "╌".repeat(60));

    let raw = &trunk.raw;
    println!(
        " {} {} {} {} {} {}",
        pad_str("Port", 7),
        pad_str("Type", 12),
        pad_str("Group", 12),
        pad_str("Priority", 10),
        pad_str("LACP To", 10),
        pad_str("State", 8),
    );
    println!("{}", "─".repeat(70));

    for port_id in 1..=trunk.port_num {
        let type_key = format!("Port_{}", port_id);
        let grp_key = format!("Port_{}_grpInd", port_id);
        let state_key = format!("Port_{}_state", port_id);

        let ptype = raw
            .get(&type_key)
            .and_then(|v| v.get(format!("portTypeId_{}", port_id)))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let group = raw.get(&grp_key).and_then(|v| v.as_u64()).unwrap_or(0);
        let state = raw.get(&state_key).and_then(|v| v.as_u64()).unwrap_or(0);
        let prio = raw
            .get(&type_key)
            .and_then(|v| v.get(format!("portPriorityId_{}", port_id)))
            .and_then(|v| v.as_u64())
            .unwrap_or(128);
        let lto = raw
            .get(&type_key)
            .and_then(|v| v.get(format!("lacpTimeoutId_{}", port_id)))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let type_str = match ptype {
            0 => pad_str("Static", 12),
            1 => pad_str("LACP", 12),
            _ => pad_str("Other", 12),
        };

        let group_str: String = if group == 0 && state == 0 {
            pad_str("─", 12).dimmed().to_string()
        } else {
            pad_str(format!("Group {}", group), 12).green().to_string()
        };

        let state_str = if state == 1 {
            pad_str("Active", 8).green().to_string()
        } else {
            pad_str("─", 8).dimmed().to_string()
        };

        let port_str = pad_str(format!("Port {}", port_id), 7).bold().to_string();
        println!(
            " {} {} {} {} {} {}",
            port_str,
            type_str,
            group_str,
            pad_str(prio.to_string(), 10),
            pad_str(if lto == 1 { "short" } else { "long" }, 10),
            state_str,
        );
    }

    Ok(())
}

fn cmd_tag_vlan(client: &ApiClient, json: bool) -> Result<()> {
    let db = client.get_tag_vlan()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&db)?);
        return Ok(());
    }

    println!(" {}", "TAGGED VLAN DATABASE".bold().white());
    println!("{}", "╌".repeat(50));
    println!(
        " {} {} {} {}",
        pad_str("VLAN", 8),
        pad_str("VID", 8),
        pad_str("Tagged Ports", 16),
        pad_str("Untagged Ports", 16),
    );
    println!("{}", "─".repeat(50));
    if db.entries.is_empty() {
        println!("  (no entries)");
    }
    for e in &db.entries {
        let tagged = e.tagged_ports();
        let untagged = e.untagged_ports();
        println!(
            " {} {} {} {}",
            pad_str(format!("VLAN_{}", e.vid), 8),
            pad_str(e.vid, 8),
            pad_str(if tagged.is_empty() { "-" } else { &tagged }, 16),
            pad_str(if untagged.is_empty() { "-" } else { &untagged }, 16),
        );
    }
    println!();
    println!(" {} {}", "PortNum:".dimmed(), db.port_num);
    Ok(())
}

fn cmd_tag_vlan_set(
    client: &ApiClient,
    json: bool,
    vid: u32,
    tagged: Option<&str>,
    untagged: Option<&str>,
    delete: bool,
) -> Result<()> {
    if !(1..=4094).contains(&vid) {
        anyhow::bail!("Invalid VLAN ID: {}. Must be 1-4094.", vid);
    }
    let cur = client.get_tag_vlan().ok().and_then(|db| db.entry_for(vid));
    let port_num = client.get_tag_vlan().map(|d| d.port_num).unwrap_or(10);
    let request =
        TagVlanRequest::from_port_lists(vid, tagged, untagged, cur.as_ref(), port_num, delete);

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} VLAN {}: tagged={:?} untagged={:?} delete={}",
            "◌ MOCK".yellow(),
            vid,
            tagged,
            untagged,
            delete
        );
    }

    let resp = client.set_tag_vlan(&request)?;
    if resp.is_success() {
        if delete {
            println!("  {} VLAN {} deleted from tag database", "✓".green(), vid);
        } else {
            println!(
                "  {} VLAN {} updated (tagged={:?}, untagged={:?})",
                "✓".green(),
                vid,
                tagged,
                untagged
            );
        }
    } else {
        println!("  {} Failed to update VLAN {}", "✗".red(), vid);
    }
    Ok(())
}

fn cmd_vlan(client: &ApiClient, json: bool) -> Result<()> {
    let vlan = client.get_port_vlan()?;
    let pvids = client.get_all_port_pvids().ok();

    if json {
        println!("{}", serde_json::to_string_pretty(&vlan)?);
        return Ok(());
    }

    println!(" {}", "PORT VLAN CONFIGURATION".bold().white());
    println!("{}", "╌".repeat(50));
    println!(
        " {} {} {}",
        pad_str("Port", 7),
        pad_str("PVID", 8),
        pad_str("Frame Type", 12),
    );
    println!("{}", "─".repeat(50));

    for p in vlan.ports() {
        let frame_str = match p.frame_type {
            0 => "All",
            1 => "Tagged",
            2 => "Untagged",
            _ => "Unknown",
        };
        let port_str = pad_str(format!("Port {}", p.port_id), 7).bold().to_string();
        println!(
            " {} {} {}",
            port_str,
            pad_str(p.pvid, 8),
            pad_str(frame_str, 12)
        );
    }

    // Compact PVID array (all_port_pvid.json) omitted — the per-port table above
    // already shows PVID per port; the compact array has a leading 0 (CPU port)
    // which is confusing when displayed as P1=0.
    let _ = pvids;

    Ok(())
}

fn cmd_stp(client: &ApiClient, json: bool) -> Result<()> {
    let stp = client.get_stp_config()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&stp)?);
        return Ok(());
    }

    let enabled_str = if stp.stp_enable == "1" {
        "Enabled".green()
    } else {
        "Disabled".yellow()
    };

    if stp.stp_enable == "1" {
        println!(
            " {}  Mode: {}  ({})",
            "SPANNING TREE".bold().white(),
            stp.stp_rstp_mode,
            enabled_str
        );
    } else {
        println!(" {}  ({})", "SPANNING TREE".bold().white(), enabled_str);
    }
    println!("{}", "╌".repeat(60));
    println!(
        " {} {} {} {}",
        pad_str("Port", 7),
        pad_str("Status", 12),
        pad_str("Edge", 8),
        pad_str("Path", 8),
    );
    println!("{}", "─".repeat(60));

    let port_count: u32 = stp.num_ports.parse().unwrap_or(10);
    for port_id in 1..=port_count {
        let pfx = format!("Port_{}", port_id);
        // Extract per-port fields from the raw JSON flattened data
        let port_raw = stp.raw.get(pfx);
        let status = port_raw
            .and_then(|v| v.get(format!("Stp_Status_{port_id}")))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown");
        let edge = port_raw
            .and_then(|v| v.get(format!("Stp_Edge_{port_id}")))
            .and_then(|v| v.as_str())
            .unwrap_or("0");
        let path_cost = port_raw
            .and_then(|v| v.get(format!("Stp_PathCost_{port_id}")))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let status_str: String = if stp.stp_enable != "1" {
            pad_str("Disabled", 12).dimmed().to_string()
        } else {
            match status {
                "Forward" => pad_str(status, 12).green().to_string(),
                "Blocking" | "Listening" | "Learning" => pad_str(status, 12).yellow().to_string(),
                _ => pad_str(status, 12).red().to_string(),
            }
        };
        let edge_str: String = if edge == "1" {
            pad_str("Yes", 8).cyan().to_string()
        } else {
            pad_str("No", 8).dimmed().to_string()
        };
        let path_str = if path_cost.is_empty() {
            pad_str("─", 8).dimmed().to_string()
        } else {
            pad_str(path_cost, 8).to_string()
        };

        let port_str = pad_str(format!("Port {port_id}"), 7).bold().to_string();
        println!(" {} {} {} {}", port_str, status_str, edge_str, path_str);
    }

    Ok(())
}

fn cmd_loop(client: &ApiClient, json: bool) -> Result<()> {
    let loop_status = client.get_loop_status()?;
    let raw_cfg = client.get_loop_protection().ok();

    if json {
        let mut out = serde_json::json!({"status": loop_status});
        if let Some(cfg) = raw_cfg {
            out["config"] = cfg;
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    let violations = loop_status.violations();

    println!(" {}", "LOOP PROTECTION".bold().white());
    println!("{}", "╌".repeat(50));

    if let Some(cfg) = &raw_cfg {
        if let Some(det) = cfg.get("detect_enable").and_then(|v| v.as_str()) {
            let state = if det == "1" { "enabled" } else { "disabled" };
            println!("  Detection: {}", state);
        }
        if let Some(iv) = cfg.get("time_interval").and_then(|v| v.as_str()) {
            println!("  Interval:  {}s", iv);
        }
    }

    if violations.is_empty() {
        println!("  {} No loop violations detected", "✓".green());
    } else {
        for (port, status) in &violations {
            println!(
                "  {} Port {}: violation detected ({})",
                "✗".red(),
                port,
                status
            );
        }
    }

    Ok(())
}

fn cmd_igmp(client: &ApiClient, json: bool) -> Result<()> {
    let igmp = client.get_igmp_config()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&igmp)?);
        return Ok(());
    }

    println!(" {}", "IGMP SNOOPING".bold().white());
    println!("{}", "╌".repeat(50));

    let on_off = |v: &str| {
        if v == "on" {
            "On".green()
        } else {
            "Off".red()
        }
    };

    println!("  {:<20}  {}", "IGMP Snooping:", on_off(&igmp.igmp));
    println!("  {:<20}  {}", "Fast Leave:", on_off(&igmp.fast_leave));
    println!("  {:<20}  {}", "Report Flood:", on_off(&igmp.report_flood));

    Ok(())
}

fn cmd_storm(client: &ApiClient, json: bool) -> Result<()> {
    let storm = client.get_storm_control()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&storm)?);
        return Ok(());
    }

    println!(" {}", "STORM CONTROL".bold().white());
    println!("{}", "╌".repeat(70));

    let has_any = storm.ports.iter().any(|p| {
        p.sctrl_bcast > 0 || p.sctrl_mcast > 0 || p.sctrl_unucast > 0 || p.sctrl_unmcast > 0
    });

    if !has_any {
        println!("  {} All storm control disabled", "—".dimmed());
    } else {
        println!(
            " {} {} {} {} {}",
            pad_str("Port", 7),
            pad_str("Bcast Mbps", 12),
            pad_str("Mcast Mbps", 12),
            pad_str("Ucast Mbps", 12),
            pad_str("UnMcast Mbps", 12),
        );
        println!("{}", "─".repeat(70));
        for p in &storm.ports {
            let port_str = pad_str(format!("Port {}", p.port_id), 7).bold().to_string();
            let bcast: String = if p.sctrl_bcast > 0 {
                pad_str(p.sctrl_bcast, 12).yellow().to_string()
            } else {
                pad_str("0", 12).dimmed().to_string()
            };
            let mcast: String = if p.sctrl_mcast > 0 {
                pad_str(p.sctrl_mcast, 12).yellow().to_string()
            } else {
                pad_str("0", 12).dimmed().to_string()
            };
            let ucast: String = if p.sctrl_unucast > 0 {
                pad_str(p.sctrl_unucast, 12).yellow().to_string()
            } else {
                pad_str("0", 12).dimmed().to_string()
            };
            let unmcast: String = if p.sctrl_unmcast > 0 {
                pad_str(p.sctrl_unmcast, 12).yellow().to_string()
            } else {
                pad_str("0", 12).dimmed().to_string()
            };
            println!(" {} {} {} {} {}", port_str, bcast, mcast, ucast, unmcast,);
        }
    }

    Ok(())
}

fn cmd_mirror(client: &ApiClient, json: bool) -> Result<()> {
    let mirror = client.get_port_mirror()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&mirror)?);
        return Ok(());
    }

    println!(" {}", "PORT MIRRORING".bold().white());
    println!("{}", "╌".repeat(70));

    if mirror.monitoring_port_id == "0" {
        println!("  {} Mirroring disabled", "—".dimmed());
    } else {
        println!("  Monitoring Port: {}", mirror.monitoring_port_id);
        println!(
            " {} {} {}",
            pad_str("Port", 7),
            pad_str("Ingress", 14),
            pad_str("Egress", 14),
        );
        println!("{}", "─".repeat(70));

        let entries = vec![
            (&mirror.port_1, 1),
            (&mirror.port_2, 2),
            (&mirror.port_3, 3),
            (&mirror.port_4, 4),
            (&mirror.port_5, 5),
            (&mirror.port_6, 6),
            (&mirror.port_7, 7),
            (&mirror.port_8, 8),
            (&mirror.port_9, 9),
            (&mirror.port_10, 10),
        ];

        for (entry, id) in &entries {
            let port_str = pad_str(format!("Port {}", id), 7).bold().to_string();
            let in_str: String = if entry.ingress_status == "Enabled" {
                pad_str("Enabled", 14).green().to_string()
            } else {
                pad_str("Disabled", 14).dimmed().to_string()
            };
            let eg_str: String = if entry.egress_status == "Enabled" {
                pad_str("Enabled", 14).green().to_string()
            } else {
                pad_str("Disabled", 14).dimmed().to_string()
            };
            println!(" {} {} {}", port_str, in_str, eg_str);
        }
    }

    Ok(())
}

fn cmd_network(client: &ApiClient, json: bool) -> Result<()> {
    let net = client.get_network_settings()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&net)?);
        return Ok(());
    }

    println!(" {}", "NETWORK SETTINGS".bold().white());
    println!("{}", "╌".repeat(50));
    println!("  {:<18}  {}", "IP Address:", net.ip_address);
    println!("  {:<18}  {}", "Netmask:", net.netmask);
    println!("  {:<18}  {}", "Gateway:", net.gateway);
    println!("  {:<18}  {}", "DNS Server:", net.dns_server);
    println!(
        "  {:<18}  {}",
        "DHCP:",
        if net.dhcp_enabled == "1" {
            "Enabled".green()
        } else {
            "Static".blue()
        }
    );
    println!(
        "  {:<18}  {}",
        "Auto DNS:",
        if net.auto_dns_enabled == "1" {
            "Enabled".green()
        } else {
            "Disabled".yellow()
        }
    );

    Ok(())
}

fn cmd_all(client: &ApiClient, json: bool) -> Result<()> {
    cmd_status(client, json)?;
    println!();
    cmd_ports(client, json)?;
    println!();
    cmd_statistics(client, json, false, None)?;
    println!();
    cmd_mac(client, json, None, None)?;
    println!();
    cmd_static_mac(client, json)?;
    println!();
    cmd_vlan(client, json)?;
    println!();
    cmd_tag_vlan(client, json)?;
    println!();
    cmd_vlan_list(client, json)?;
    println!();
    cmd_network(client, json)?;
    println!();
    cmd_loop(client, json)?;
    println!();
    cmd_stp(client, json)?;
    println!();
    cmd_trunk(client, json)?;
    println!();
    cmd_igmp(client, json)?;
    println!();
    cmd_igmp_querier(client, json)?;
    println!();
    cmd_igmp_router(client, json)?;
    println!();
    cmd_eee(client, json)?;
    println!();
    cmd_storm(client, json)?;
    println!();
    cmd_mirror(client, json)?;
    Ok(())
}

// ===========================================================================
// Write command implementations
// ===========================================================================

fn cmd_port_set(
    client: &ApiClient,
    json: bool,
    port: u32,
    status: Option<&str>,
    speed: Option<&str>,
    flow: Option<&str>,
) -> Result<()> {
    // Wire values confirmed against the official web UI (FW 2.0.0.3):
    // status "Enable"/"Disable", speed "NNNMbps Full" (with a space), flow "On"/"Off".
    fn map_status(s: &str) -> Result<String> {
        Ok(match s {
            "enabled" => "Enable".to_string(),
            "disabled" => "Disable".to_string(),
            _ => anyhow::bail!("Invalid status: {}. Use 'enabled' or 'disabled'.", s),
        })
    }
    fn map_speed(s: &str) -> Result<String> {
        Ok(match s {
            "auto" => "Auto".to_string(),
            "10" => "10Mbps Full".to_string(),
            "100" => "100Mbps Full".to_string(),
            "1000" => "1000Mbps Full".to_string(),
            "2500" => "2500Mbps Full".to_string(),
            "10000" => "10Gbps Full".to_string(),
            _ => anyhow::bail!("Invalid speed: {}", s),
        })
    }
    fn map_flow(f: &str) -> Result<String> {
        Ok(match f {
            "on" => "On".to_string(),
            "off" => "Off".to_string(),
            _ => anyhow::bail!("Invalid flow control: {}", f),
        })
    }
    let status_val = status.map(map_status).transpose()?;
    let speed_val = speed.map(map_speed).transpose()?;
    let flow_val = flow.map(map_flow).transpose()?;

    // Normalize a GET-side value ("Enabled", "2500MbpsFull") to the write-side
    // spelling the web UI posts ("Enable", "2500Mbps Full").
    let to_write_val = |key: &str, v: &str| normalize_port_write_value(key, v);

    // SFP+ ports (9-10) use a different endpoint with flat array format
    if (9..=10).contains(&port) {
        let cur = client.get_port_settings().ok();
        let cur_port = cur
            .as_ref()
            .and_then(|ps| ps.ports().get((port - 1) as usize).cloned());
        let get_cfg = |key: &str| -> String {
            let v = cur_port.as_ref().map(|p| match key {
                "Port_Status" => p.port_status.as_str(),
                "Spd_Duplex_Cfg" => p.spd_duplex_cfg.as_str(),
                "Flow_Ctrl_Cfg" => p.flow_ctrl_cfg.as_str(),
                _ => "Auto",
            });
            to_write_val(key, v.unwrap_or("Auto"))
        };
        let ext_req = ExtPortSettingRequest::single_port(
            port,
            status_val.as_deref().unwrap_or(&get_cfg("Port_Status")),
            speed_val.as_deref().unwrap_or(&get_cfg("Spd_Duplex_Cfg")),
            flow_val.as_deref().unwrap_or(&get_cfg("Flow_Ctrl_Cfg")),
        )?;
        if json {
            println!("{}", serde_json::to_string_pretty(&ext_req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} SFP+ Port {}: applying {}",
                "◌ MOCK".yellow(),
                port.to_string().cyan(),
                describe_port_changes(status, speed, flow)
            );
        }
        let resp = client.set_ext_port_settings(&ext_req)?;
        if resp.is_success() {
            println!("  {} SFP+ Port {} settings updated", "✓".green(), port);
        } else {
            println!("  {} Failed to update SFP+ port settings", "✗".red());
        }
        return Ok(());
    }

    // Electrical ports 1-8: flat wire format confirmed from the official web UI
    // (FW 2.0.0.3). The per-port object shape is accepted with HTTP 200 but silently
    // ignored by the switch, so the flat format is required.
    let cur = client.get_port_settings().ok();
    let cur_port = cur
        .as_ref()
        .and_then(|ps| ps.ports().get((port - 1) as usize).cloned());
    let cur_cfg = |key: &str| -> String {
        let v = cur_port.as_ref().map(|p| match key {
            "Port_Status" => p.port_status.as_str(),
            "Spd_Duplex_Cfg" => p.spd_duplex_cfg.as_str(),
            "Flow_Ctrl_Cfg" => p.flow_ctrl_cfg.as_str(),
            _ => "Auto",
        });
        to_write_val(key, v.unwrap_or("Auto"))
    };
    let request = PortApplyFlatRequest::single_port(
        port,
        status_val.as_deref().unwrap_or(&cur_cfg("Port_Status")),
        speed_val.as_deref().unwrap_or(&cur_cfg("Spd_Duplex_Cfg")),
        flow_val.as_deref().unwrap_or(&cur_cfg("Flow_Ctrl_Cfg")),
    )
    .context("Failed to build port settings request")?;

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Port {}: applying {}",
            "◌ MOCK".yellow(),
            port.to_string().cyan(),
            describe_port_changes(status, speed, flow)
        );
    }

    let resp = client.set_port_settings_flat(&request)?;
    if resp.is_success() {
        println!("  {} Port {} settings updated", "✓".green(), port);
        if client.is_mock() {
            println!(
                "  {} Changes are in mock/dry-run mode. Remove --mock/--dry-run to write to real switch.",
                "ℹ".dimmed()
            );
        }
    } else {
        println!("  {} Failed to update port settings", "✗".red());
    }
    Ok(())
}

fn describe_port_changes(status: Option<&str>, speed: Option<&str>, flow: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(s) = status {
        parts.push(format!("status={}", s));
    }
    if let Some(s) = speed {
        parts.push(format!("speed={}", s));
    }
    if let Some(f) = flow {
        parts.push(format!("flow={}", f));
    }
    if parts.is_empty() {
        "no changes".to_string()
    } else {
        parts.join(", ")
    }
}

fn cmd_description_set(client: &ApiClient, json: bool, text: &str) -> Result<()> {
    if json {
        let request = SetDescriptionRequest {
            des: text.to_string(),
        };
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Description: '{}' → '{}'",
            "◌ MOCK".yellow(),
            client.get_system_info()?.des,
            text
        );
    }

    let resp = client.set_description(text)?;
    if resp.is_success() {
        println!("  {} Description updated to '{}'", "✓".green(), text);
    } else {
        println!("  {} Failed to update description", "✗".red());
    }
    Ok(())
}

fn cmd_vlan_set(
    client: &ApiClient,
    json: bool,
    port: u32,
    pvid: Option<u32>,
    frame_type: Option<&str>,
) -> Result<()> {
    let pvid = pvid.unwrap_or(1);
    let ft = match frame_type.unwrap_or("all") {
        "all" => 0u32,
        "tagged" => 1,
        "untagged" => 2,
        _ => anyhow::bail!("Invalid frame type. Use 'all', 'tagged', or 'untagged'."),
    };

    let request =
        PortVlanRequest::single_port(port, pvid, ft).context("Failed to build VLAN request")?;

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Port {}: PVID={}, FrameType={}",
            "◌ MOCK".yellow(),
            port,
            pvid,
            frame_type.unwrap_or("all")
        );
    }

    let resp = client.set_port_vlan(&request)?;
    if resp.is_success() {
        println!("  {} VLAN settings updated for Port {}", "✓".green(), port);
    } else {
        println!("  {} Failed to update VLAN", "✗".red());
    }
    Ok(())
}

fn cmd_igmp_set(
    client: &ApiClient,
    json: bool,
    snooping: Option<&str>,
    fast_leave: Option<&str>,
    report_flood: Option<&str>,
) -> Result<()> {
    let request = IgmpConfigRequest {
        igmp: snooping.map(|s| s.to_string()),
        fast_leave: fast_leave.map(|s| s.to_string()),
        report_flood: report_flood.map(|s| s.to_string()),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} IGMP: snooping={:?}, fast_leave={:?}, report_flood={:?}",
            "◌ MOCK".yellow(),
            snooping,
            fast_leave,
            report_flood
        );
    }

    let resp = client.set_igmp_config(&request)?;
    if resp.is_success() {
        println!("  {} IGMP config updated", "✓".green());
    } else {
        println!("  {} Failed to update IGMP config", "✗".red());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_network_set(
    client: &ApiClient,
    json: bool,
    ip: Option<&str>,
    mask: Option<&str>,
    gateway: Option<&str>,
    dns: Option<&str>,
    dhcp: Option<&str>,
    auto_dns: Option<&str>,
) -> Result<()> {
    let onoff = |s: &str| {
        if s == "on" {
            "1".to_string()
        } else {
            "0".to_string()
        }
    };
    let request = NetworkSettingsRequest {
        ip_address: ip.map(|s| s.to_string()),
        netmask: mask.map(|s| s.to_string()),
        gateway: gateway.map(|s| s.to_string()),
        dns_server: dns.map(|s| s.to_string()),
        dhcp_enabled: dhcp.map(onoff),
        // --auto-dns wins; otherwise follow --dhcp (backwards compatible)
        auto_dns_enabled: auto_dns.map(onoff).or_else(|| dhcp.map(onoff)),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Network: ip={:?}, mask={:?}, gateway={:?}, dns={:?}, dhcp={:?}",
            "◌ MOCK".yellow(),
            ip,
            mask,
            gateway,
            dns,
            dhcp
        );
    }

    let resp = client.set_network_settings(&request)?;
    if resp.is_success() {
        println!("  {} Network settings updated", "✓".green());
    } else {
        println!("  {} Failed to update network settings", "✗".red());
    }
    Ok(())
}

fn cmd_storm_set(
    client: &ApiClient,
    json: bool,
    port: u32,
    broadcast: u32,
    multicast: u32,
    unicast: u32,
    unmcast: u32,
) -> Result<()> {
    if !(1..=10).contains(&port) {
        anyhow::bail!("Invalid port number: {}. Must be 1–10.", port);
    }
    // Official UI posts one flat request per storm type (rate in Mbps, 1-1000).
    let types = [
        ("broadcast", broadcast),
        ("multicast", multicast),
        ("unicast", unicast),
        ("unmcast", unmcast),
    ];
    // Device 400s on rate=0/state=0, so only send types with a non-zero rate.
    let requests: Vec<StormControlRequest> = types
        .iter()
        .filter(|(_, rate)| *rate > 0)
        .map(|(t, rate)| StormControlRequest {
            storm_type: t.to_string(),
            port,
            state: 1,
            rate: *rate,
        })
        .collect();
    if requests.is_empty() {
        anyhow::bail!(
            "All rates are 0; the device rejects rate=0 (cannot disable via this endpoint)"
        );
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&requests)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Port {} storm control (Mbps): bcast={}, mcast={}, ucast={}, unmcast={}",
            "◌ MOCK".yellow(),
            port,
            broadcast,
            multicast,
            unicast,
            unmcast
        );
    }

    for req in &requests {
        let resp = client.set_storm_control(req)?;
        if !resp.is_success() {
            println!("  {} Failed to update storm control", "✗".red());
            return Ok(());
        }
    }
    println!("  {} Storm control updated for Port {}", "✓".green(), port);
    Ok(())
}

/// FW 2.0.0.3 wedges when STP is enabled: hardware ports stop forwarding user
/// traffic while the management CPU stays reachable, and the control plane
/// reports STP "Disabled" (observed 2027-01-01; recovery required a reboot).
/// Returns true when an STP enable must be refused unless `--yes` was passed.
/// Exact match on purpose: a prefix match would also catch e.g. "2.0.0.30".
pub fn stp_enable_needs_confirmation(fw_ver: &str, yes: bool) -> bool {
    fw_ver.trim() == "2.0.0.3" && !yes
}

#[allow(clippy::too_many_arguments)]
fn cmd_stp_set(
    client: &ApiClient,
    json: bool,
    yes: bool,
    action: Option<&str>,
    mode: Option<&str>,
    port: Option<u32>,
    edge: Option<&str>,
    cost: Option<u32>,
) -> Result<()> {
    let (request, desc) = if let Some(a) = action {
        match a {
            "enable" => (StpConfigRequest::enable(), "enable".to_string()),
            "disable" => (StpConfigRequest::disable(), "disable".to_string()),
            _ => anyhow::bail!("Invalid STP action: '{}'. Use 'enable' or 'disable'.", a),
        }
    } else if let Some(m) = mode {
        (
            StpConfigRequest::mode(m),
            format!("mode {}", m.to_uppercase()),
        )
    } else if let (Some(p), Some(e)) = (port, edge) {
        (
            StpConfigRequest::set_edge(p, e == "on"),
            format!("port {} edge {}", p, e),
        )
    } else if let (Some(p), Some(c)) = (port, cost) {
        (
            StpConfigRequest::set_path_cost(p, c),
            format!("port {} path cost {}", p, c),
        )
    } else {
        anyhow::bail!(
            "Nothing to do. Use --action enable|disable, --mode stp|rstp, \
             --port N --edge on|off, or --port N --cost <u32>."
        )
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    // Guard: FW 2.0.0.3 wedges on STP enable (see stp_enable_needs_confirmation).
    if client.is_real() && action == Some("enable") {
        let fw_ver = match client.get_system_info() {
            Ok(info) => info.fw_ver,
            Err(_) => String::new(),
        };
        if stp_enable_needs_confirmation(&fw_ver, yes) {
            anyhow::bail!(
                "Refusing to enable STP on firmware {}: on FW 2.0.0.3 enabling STP can \
                 wedge the switch (ports stop forwarding user traffic while management \
                 stays reachable; recovery requires a reboot). Re-run with --yes only if \
                 you accept that risk.",
                fw_ver
            );
        }
        if fw_ver.trim() == "2.0.0.3" {
            eprintln!(
                "{} WARNING: enabling STP on FW {} has wedged switches before — if the \
                 switch stops forwarding user traffic, reboot it to recover.",
                "⚠".yellow(),
                fw_ver
            );
        }
    }

    if client.is_mock() {
        println!(" {} STP: {}", "◌ MOCK".yellow(), desc);
    }

    let resp = client.set_stp_config(&request)?;
    if resp.is_success() {
        println!("  {} STP {}", "✓".green(), desc);
    } else {
        println!("  {} Failed to update STP config", "✗".red());
    }
    Ok(())
}

fn cmd_statistics_clear(client: &ApiClient, json: bool) -> Result<()> {
    if json {
        println!("{{\"command\":\"clear-statistics\"}}");
        return Ok(());
    }

    if client.is_mock() {
        println!(" {} Clearing port statistics", "◌ MOCK".yellow());
    }

    let resp = client.clear_statistics()?;
    if resp.is_success() {
        println!("  {} Port statistics cleared", "✓".green());
    } else {
        println!("  {} Failed to clear statistics", "✗".red());
    }
    Ok(())
}

fn cmd_mac_clear(client: &ApiClient, json: bool) -> Result<()> {
    if json {
        println!("{{\"command\":\"clear-mac\"}}");
        return Ok(());
    }

    if client.is_mock() {
        let count = client
            .get_dynamic_mac_entries()
            .map(|e| e.len())
            .unwrap_or(0);
        println!(
            " {} Clearing {} dynamic MAC entries",
            "◌ MOCK".yellow(),
            count
        );
    }

    let resp = client.clear_mac_entries()?;
    if resp.is_success() {
        println!("  {} MAC table cleared", "✓".green());
    } else {
        println!("  {} Failed to clear MAC table", "✗".red());
    }
    Ok(())
}

fn cmd_config_save(client: &ApiClient, json: bool) -> Result<()> {
    if json {
        println!("{{\"command\":\"save-config\"}}");
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Saving configuration (mock — no real switch affected)",
            "◌ MOCK".yellow()
        );
    }

    let resp = client.save_config()?;
    if resp.is_success() {
        println!("  {} Running config saved to startup", "✓".green());
    } else {
        println!("  {} Failed to save config", "✗".red());
    }
    Ok(())
}

fn cmd_backup(client: &ApiClient, json: bool, output: Option<&str>) -> Result<()> {
    let backup = client.backup_config()?;

    if json {
        // Already JSON, print as-is
        println!("{}", backup);
        return Ok(());
    }

    match output {
        Some(path) => {
            std::fs::write(path, &backup)
                .with_context(|| format!("Failed to write backup to {}", path))?;
            println!("  {} Config backup saved to {}", "✓".green(), path);
            println!("  {} File size: {} bytes", "ℹ".dimmed(), backup.len());
        }
        None => {
            println!("{}", backup);
            println!();
            println!(
                "  {} Use --output <file> to save backup to a file",
                "ℹ".dimmed()
            );
        }
    }
    Ok(())
}

fn cmd_restore(client: &ApiClient, json: bool, file: &str, yes: bool) -> Result<()> {
    // Read backup file
    let data = std::fs::read_to_string(file)
        .with_context(|| format!("Failed to read backup file: {}", file))?;

    // Validate it's parseable JSON
    let _snapshot: SwitchConfigSnapshot =
        serde_json::from_str(&data).context("Invalid backup file: not a valid config snapshot")?;

    if json {
        println!("{}", data);
        return Ok(());
    }

    // Confirm for real switches
    if client.is_real() && !yes {
        use std::io::{self, Write};
        eprintln!(
            "{} This will overwrite the switch configuration with the backup.",
            "⚠".yellow()
        );
        eprint!("Type 'yes' to continue: ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() != "yes" {
            println!("{} Restore cancelled", "✗".yellow());
            return Ok(());
        }
    }

    let resp = client.restore_config(&data)?;
    if resp.is_success() {
        println!("  {} Configuration restored from {}", "✓".green(), file);
        if client.is_mock() {
            println!("  {} Changes applied to mock only.", "ℹ".dimmed());
        }
    } else {
        println!("  {} Failed to restore configuration", "✗".red());
    }
    Ok(())
}

fn cmd_reboot(client: &ApiClient, json: bool, yes: bool) -> Result<()> {
    if json {
        println!("{{\"command\":\"reboot\"}}");
        return Ok(());
    }

    if client.is_real() && !yes {
        use std::io::{self, Write};
        eprintln!(
            "{} This will REBOOT the switch. It will be unreachable for ~30 seconds.",
            "⚠".yellow()
        );
        eprint!("Type 'yes' to continue: ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() != "yes" {
            println!("{} Reboot cancelled", "✗".yellow());
            return Ok(());
        }
    }

    if client.is_mock() {
        println!(
            " {} Mock reboot (no real switch affected)",
            "◌ MOCK".yellow()
        );
    }

    let resp = client.reboot()?;
    if resp.is_success() {
        println!("  {} Reboot initiated", "✓".green());
    } else {
        println!("  {} Failed to reboot", "✗".red());
    }
    Ok(())
}

fn cmd_factory_reset(client: &ApiClient, json: bool, yes: bool) -> Result<()> {
    if json {
        println!("{{\"command\":\"factory-reset\"}}");
        return Ok(());
    }

    if client.is_real() && !yes {
        use std::io::{self, Write};
        eprintln!(
            "{} FACTORY RESET will DESTROY ALL CONFIGURATION on the switch.",
            "⚠".red().bold()
        );
        eprint!("Type 'yes' to continue: ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if input.trim() != "yes" {
            println!("{} Factory reset cancelled", "✗".yellow());
            return Ok(());
        }
    }

    if client.is_mock() {
        println!(
            " {} Mock factory reset (no real switch affected)",
            "◌ MOCK".yellow()
        );
    }

    let resp = client.factory_reset()?;
    if resp.is_success() {
        println!("  {} Factory reset initiated", "✓".green());
    } else {
        println!("  {} Failed to factory reset", "✗".red());
    }
    Ok(())
}

fn cmd_mirror_set(
    client: &ApiClient,
    json: bool,
    monitor_port: &Option<u32>,
    source_ingress: Option<&str>,
    source_egress: Option<&str>,
) -> Result<()> {
    let monitor_port_id = monitor_port
        .map(|p| p.to_string())
        .unwrap_or_else(|| "0".to_string());

    let parse_ports = |s: &str| -> Result<Vec<String>> {
        s.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .map(|p| {
                p.parse::<u32>()
                    .context(format!("Invalid port number: {}", p))?;
                Ok(p)
            })
            .collect()
    };

    let ingress_ports: Vec<String> = match source_ingress {
        Some(s) => parse_ports(s)?,
        None => vec![],
    };
    let egress_ports: Vec<String> = match source_egress {
        Some(s) => parse_ports(s)?,
        None => vec![],
    };

    // Confirmed flat wire format from the official web UI (FW 2.0.0.3):
    // one global ingress/egress flag + array of source ports + destination port
    let mut selected: Vec<String> = Vec::new();
    for p in ingress_ports.iter().chain(egress_ports.iter()) {
        if !selected.contains(p) {
            selected.push(p.clone());
        }
    }
    let request = PortMirrorWriteRequest {
        ingress_status: if ingress_ports.is_empty() { "0" } else { "1" }.to_string(),
        egress_status: if egress_ports.is_empty() { "0" } else { "1" }.to_string(),
        mirrored_port_selection: selected,
        mirroring_port_selection: monitor_port_id.clone(),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Port mirror: monitor={}, ingress={:?}, egress={:?}",
            "◌ MOCK".yellow(),
            monitor_port_id,
            source_ingress,
            source_egress,
        );
    }

    let resp = client.set_port_mirror(&request)?;
    if resp.is_success() {
        println!("  {} Port mirror configuration updated", "✓".green());
    } else {
        println!("  {} Failed to update port mirror", "✗".red());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_trunk_set(
    client: &ApiClient,
    json: bool,
    port: u32,
    trunk_type: Option<&str>,
    group: Option<u32>,
    priority: Option<u32>,
    lacp_timeout: Option<u32>,
    system_priority: Option<u32>,
) -> Result<()> {
    let mapped_type = trunk_type.map(|t| match t {
        "static" => 0u32,
        "lacp" => 1u32,
        "none" => 2u32,
        _ => unreachable!(), // value_parser restricts to ["static", "lacp", "none"]
    });

    // Read live config to preserve all port values and system priority
    let cur = client.get_trunk_config().ok();
    let cur_sys_prio = cur.as_ref().map(|t| t.system_priority).unwrap_or(32768);
    let sys_prio = system_priority.unwrap_or(cur_sys_prio);

    let cur_get = |p: u32, key: &str| -> Option<u32> {
        cur.as_ref()
            .and_then(|t| t.raw.get(format!("Port_{}", p)))
            .and_then(|pt| pt.get(key))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
    };

    // Build entries for ALL 10 ports (the UI sends the full form), preserving
    // existing values and overriding only the target port
    let mut entries: Vec<TrunkPortEntry> = Vec::with_capacity(10);
    for p in 1..=10u32 {
        let is_target = p == port;
        entries.push(TrunkPortEntry {
            port_id: p,
            port_type: if is_target {
                mapped_type.or_else(|| cur_get(p, &format!("portTypeId_{}", p)))
            } else {
                cur_get(p, &format!("portTypeId_{}", p))
            },
            port_priority: Some(if is_target {
                priority
                    .or_else(|| cur_get(p, &format!("portPriorityId_{}", p)))
                    .unwrap_or(128)
            } else {
                cur_get(p, &format!("portPriorityId_{}", p)).unwrap_or(128)
            }),
            lacp_timeout: Some(if is_target {
                lacp_timeout
                    .or_else(|| cur_get(p, &format!("lacpTimeoutId_{}", p)))
                    .unwrap_or(0)
            } else {
                cur_get(p, &format!("lacpTimeoutId_{}", p)).unwrap_or(0)
            }),
            group_index: if is_target {
                group.or_else(|| cur_get(p, &format!("Port_{}_grpInd", p)))
            } else {
                cur_get(p, &format!("Port_{}_grpInd", p))
            },
            state: None, // not sent in POST (read-only field)
        });
    }

    let request = TrunkConfigRequest {
        port_num: 10,
        system_priority: sys_prio,
        port_1: Some(entries[0].clone()),
        port_2: Some(entries[1].clone()),
        port_3: Some(entries[2].clone()),
        port_4: Some(entries[3].clone()),
        port_5: Some(entries[4].clone()),
        port_6: Some(entries[5].clone()),
        port_7: Some(entries[6].clone()),
        port_8: Some(entries[7].clone()),
        port_9: Some(entries[8].clone()),
        port_10: Some(entries[9].clone()),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Trunk: port={}, type={:?}, group={:?}",
            "◌ MOCK".yellow(),
            port,
            trunk_type,
            group,
        );
    }

    let resp = client.set_trunk_config(&request)?;
    if resp.is_success() {
        println!("  {} Trunk config updated for Port {}", "✓".green(), port);
    } else {
        println!("  {} Failed to update trunk config", "✗".red());
    }
    Ok(())
}

fn cmd_loop_protection_set(
    client: &ApiClient,
    json: bool,
    enable: Option<&str>,
    interval: Option<u32>,
    recover: Option<u32>,
) -> Result<()> {
    let detect_enable = enable.map(|e| {
        if e == "true" || e == "1" {
            "1".to_string()
        } else {
            "0".to_string()
        }
    });
    let request = LoopProtectionRequest {
        port_num: Some("10".to_string()),
        loop_stp_sel: Some("loop".to_string()),
        detect_enable,
        time_interval: interval.map(|n| n.to_string()),
        recover_time: recover.map(|n| n.to_string()),
        c_prev: Some("on".to_string()),
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&request)?);
        return Ok(());
    }

    if client.is_mock() {
        println!(
            " {} Loop protection: enable={:?}, interval={:?}, recover={:?}",
            "◌ MOCK".yellow(),
            enable,
            interval,
            recover,
        );
    }

    let resp = client.set_loop_protection(&request)?;
    if resp.is_success() {
        println!("  {} Loop protection configuration updated", "✓".green());
    } else {
        println!("  {} Failed to update loop protection", "✗".red());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// New endpoint handlers (2026-12-14 UI parity)
// ---------------------------------------------------------------------------

fn cmd_igmp_querier(client: &ApiClient, json: bool) -> Result<()> {
    let val = client.get_igmp_querier()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&val)?);
    } else {
        println!(" {}", "IGMP Querier entries:".bold());
        println!("{}", serde_json::to_string_pretty(&val)?);
    }
    Ok(())
}

fn cmd_igmp_router(client: &ApiClient, json: bool) -> Result<()> {
    let val = client.get_igmp_routers()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&val)?);
    } else {
        println!(" {}", "IGMP Static Router ports:".bold());
        println!("{}", serde_json::to_string_pretty(&val)?);
    }
    Ok(())
}

fn cmd_eee(client: &ApiClient, json: bool) -> Result<()> {
    let val = client.get_eee()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&val)?);
        return Ok(());
    }
    println!(" {}", "EEE per-port config:".bold());
    if let Some(obj) = val.as_object() {
        let mut ports: Vec<_> = obj
            .iter()
            .filter(|(k, _)| k.starts_with("Idx_") && !k.starts_with("ext_"))
            .collect();
        ports.sort_by_key(|(k, _)| {
            k.strip_prefix("Idx_")
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0)
        });
        for (k, v) in ports {
            let port_num = k
                .strip_prefix("Idx_")
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| n + 1)
                .unwrap_or(0);
            let enable = v.get("eee_enable").and_then(|e| e.as_str()).unwrap_or("?");
            let active = v.get("eee_active").and_then(|e| e.as_str()).unwrap_or("?");
            println!(
                "  P{:<2}  enable: {:<4}  active: {}",
                port_num, enable, active
            );
        }
        // SFP+ extras (ports 9-10)
        for (k, v) in obj.iter().filter(|(k, _)| k.starts_with("ext_Idx_")) {
            let port_num = k
                .strip_prefix("ext_Idx_")
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| n + 9)
                .unwrap_or(0);
            let enable = v.get("eee_enable").and_then(|e| e.as_str()).unwrap_or("?");
            let active = v.get("eee_active").and_then(|e| e.as_str()).unwrap_or("?");
            println!(
                "  P{:<2}  enable: {:<4}  active: {}",
                port_num, enable, active
            );
        }
    }
    Ok(())
}

fn cmd_vlan_list(client: &ApiClient, json: bool) -> Result<()> {
    let val = client.get_vlan_list()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&val)?);
    } else {
        let ids = val
            .get("vlan_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| "(none)".to_string());
        println!(" {} {}", "VLAN IDs:".bold(), ids);
    }
    Ok(())
}

fn cmd_vlan_ports(client: &ApiClient, json: bool, vlan: u32) -> Result<()> {
    let ports = client.get_vlan_port_map(vlan)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"vlan": vlan, "ports": ports}))?
        );
    } else {
        let port_str = if ports.is_empty() {
            "(none)".to_string()
        } else {
            ports
                .iter()
                .map(|p| format!("P{}", p))
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!(" {} VLAN {} ports: {}", "VLAN PORTS".bold(), vlan, port_str);
    }
    Ok(())
}

fn cmd_igmp_querier_set(
    client: &ApiClient,
    json: bool,
    vlan: u32,
    version: &str,
    protocol: &str,
    query_ip: &str,
    delete: bool,
) -> Result<()> {
    if delete {
        let req = IgmpQueryDeleteRequest {
            vlan_id: vlan.to_string(),
            igmp_version: version.to_string(),
            query_ip: query_ip.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Delete IGMP querier vlan={} v={} ip={}",
                "◌ MOCK".yellow(),
                vlan,
                version,
                query_ip
            );
        }
        let resp = client.del_igmp_querier(&req)?;
        if resp.is_success() {
            println!("  {} IGMP querier deleted", "✓".green());
        } else {
            println!("  {} Failed to delete IGMP querier", "✗".red());
        }
    } else {
        let req = IgmpQueryRequest {
            vlan_id: vlan.to_string(),
            igmp_version: version.to_string(),
            protocol_type: protocol.to_string(),
            query_ip: query_ip.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Add IGMP querier vlan={} v={} ip={}",
                "◌ MOCK".yellow(),
                vlan,
                version,
                query_ip
            );
        }
        let resp = client.add_igmp_querier(&req)?;
        if resp.is_success() {
            println!("  {} IGMP querier added", "✓".green());
        } else {
            println!("  {} Failed to add IGMP querier", "✗".red());
        }
    }
    Ok(())
}

fn cmd_igmp_router_set(
    client: &ApiClient,
    json: bool,
    vlan: u32,
    port: u32,
    delete: bool,
) -> Result<()> {
    if delete {
        let req = IgmpRpDeleteRequest {
            vlan_id: vlan.to_string(),
            port_id: port.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Delete IGMP router port vlan={} port=P{}",
                "◌ MOCK".yellow(),
                vlan,
                port
            );
        }
        let resp = client.del_igmp_router(&req)?;
        if resp.is_success() {
            println!("  {} IGMP router port deleted", "✓".green());
        } else {
            println!("  {} Failed to delete IGMP router port", "✗".red());
        }
    } else {
        let req = IgmpRpRequest {
            vlan_id: vlan.to_string(),
            port_id: port.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Add IGMP router port vlan={} port=P{}",
                "◌ MOCK".yellow(),
                vlan,
                port
            );
        }
        let resp = client.add_igmp_router(&req)?;
        if resp.is_success() {
            println!("  {} IGMP router port added", "✓".green());
        } else {
            println!("  {} Failed to add IGMP router port", "✗".red());
        }
    }
    Ok(())
}

fn cmd_eee_set(client: &ApiClient, json: bool, port: u32, state: &str) -> Result<()> {
    let enable = state == "on";
    if json {
        println!("{}", serde_json::json!({"port": port, "eee_enable": state}));
        return Ok(());
    }
    if client.is_mock() {
        println!(" {} EEE port P{} = {}", "◌ MOCK".yellow(), port, state);
    }
    // FW 2.0.0.3 removed the EEE page from the web UI and POST /eee_config.json
    // rejects every known body shape ("Missing port enable array" / "Invalid
    // request body data"), so a live write cannot be issued reliably.
    if !client.is_mock() {
        anyhow::bail!(
            "EEE write is not supported on firmware 2.0.0.3: the web UI page is removed \
             and POST /eee_config.json rejects all known request formats. \
             'show eee' still reports the negotiated state."
        );
    }
    let resp = client.set_eee(port, enable)?;
    if resp.is_success() {
        println!("  {} EEE on port P{} set to {}", "✓".green(), port, state);
    } else {
        println!("  {} Failed to set EEE on port P{}", "✗".red(), port);
    }
    Ok(())
}

fn cmd_password_set(client: &ApiClient, json: bool, new_password: &str) -> Result<()> {
    if json {
        println!("{}", serde_json::json!({"operation": "set_password"}));
        return Ok(());
    }
    if client.is_mock() {
        println!(" {} Change admin password (mock)", "◌ MOCK".yellow());
    }
    let resp = client.set_password(new_password)?;
    if resp.is_success() {
        println!("  {} Password changed", "✓".green());
    } else {
        println!("  {} Failed to change password", "✗".red());
    }
    Ok(())
}

fn cmd_static_mac_set(
    client: &ApiClient,
    json: bool,
    mac: Option<&str>,
    port: Option<u32>,
    vlan: Option<u32>,
    delete: bool,
    clear: bool,
) -> Result<()> {
    if clear {
        if json {
            println!("{}", serde_json::json!({"operation": "clear_static_mac"}));
            return Ok(());
        }
        if client.is_mock() {
            println!(" {} Clear all static MAC entries (mock)", "◌ MOCK".yellow());
        }
        let resp = client.clear_static_mac()?;
        if resp.is_success() {
            println!("  {} All static MAC entries cleared", "✓".green());
        } else {
            println!("  {} Failed to clear static MAC entries", "✗".red());
        }
        return Ok(());
    }

    let mac = mac.ok_or_else(|| anyhow::anyhow!("--mac required (unless --clear)"))?;
    let vlan = vlan.ok_or_else(|| anyhow::anyhow!("--vlan required"))?;

    if delete {
        let req = StaticMacDeleteRequest {
            mac_addr_txt: mac.to_string(),
            vlan_text: vlan.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Delete static MAC {} vlan={}",
                "◌ MOCK".yellow(),
                mac,
                vlan
            );
        }
        let resp = client.del_static_mac(&req)?;
        if resp.is_success() {
            println!("  {} Static MAC {} deleted", "✓".green(), mac);
        } else {
            println!("  {} Failed to delete static MAC {}", "✗".red(), mac);
        }
    } else {
        let port = port.ok_or_else(|| anyhow::anyhow!("--port required when adding"))?;
        let req = StaticMacRequest {
            mac_txt: mac.to_string(),
            port_id_text: port.to_string(),
            fid_text: vlan.to_string(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&req)?);
            return Ok(());
        }
        if client.is_mock() {
            println!(
                " {} Add static MAC {} port=P{} vlan={}",
                "◌ MOCK".yellow(),
                mac,
                port,
                vlan
            );
        }
        let resp = client.add_static_mac(&req)?;
        if resp.is_success() {
            println!(
                "  {} Static MAC {} added (port P{}, vlan {})",
                "✓".green(),
                mac,
                port,
                vlan
            );
        } else {
            println!("  {} Failed to add static MAC {}", "✗".red(), mac);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn pad_str(text: impl std::fmt::Display, width: usize) -> String {
    format!("{:<width$}", text, width = width)
}

fn format_num(s: &str) -> String {
    let n: u64 = s.parse().unwrap_or(0);
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn format_rate_val(rate: u64) -> String {
    if rate >= 1_000_000 {
        format!("{:.1}M/s", rate as f64 / 1_000_000.0)
    } else if rate >= 1_000 {
        format!("{:.1}K/s", rate as f64 / 1_000.0)
    } else if rate > 0 {
        format!("{}/s", rate)
    } else {
        "0/s".to_string()
    }
}
