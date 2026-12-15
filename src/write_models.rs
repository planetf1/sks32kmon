//! Write request/response types for SKS3200 configuration changes.
//!
//! These are separate from the read response models in `models.rs`
//! because the switch API uses different shapes for GET vs POST.
//! Many POST body shapes are reverse-engineered from the web UI HTML
//! and are annotated with confidence levels.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::models::PortMirrorEntry;
use crate::models::TagVlanEntry;

// ---------------------------------------------------------------------------
// Common result wrapper — all write endpoints return this
// ---------------------------------------------------------------------------

/// Standard response from a write endpoint.
/// Real switch returns `{"result": "success"}` or `{"result": "failure"}`.
/// Mock always returns success.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct WriteResponse {
    pub result: Option<String>,
}

impl WriteResponse {
    pub fn is_success(&self) -> bool {
        self.result.as_deref() == Some("success")
    }
}

// ---------------------------------------------------------------------------
// Device description
// ---------------------------------------------------------------------------

/// Body for `POST /set_des.json`
/// **Confidence: certain** (captured from web UI)
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SetDescriptionRequest {
    pub des: String,
}

// ---------------------------------------------------------------------------
// Port settings
// ---------------------------------------------------------------------------

/// Body for `POST /apply_user_port_setting.json`
/// Send only the fields you want to change.
/// **Confidence: likely** (inferred from GET response shape)
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct PortSettingsRequest {
    /// Admin status: "Enabled" or "Disabled"
    #[serde(rename = "Port_Status")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_status: Option<String>,

    /// Speed/duplex config: "Auto", "100MbpsFull", "1000MbpsFull", "2500MbpsFull", "10GbpsFull"
    #[serde(rename = "Spd_Duplex_Cfg")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spd_duplex_cfg: Option<String>,

    /// Flow control: "On" or "Off"
    #[serde(rename = "Flow_Ctrl_Cfg")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_ctrl_cfg: Option<String>,
}

/// Apply port settings to one or more ports.
/// **Confidence: likely** (inferred from GET response shape)
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct PortSettingsApplyRequest {
    #[serde(rename = "PortNum")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_num: Option<String>,

    #[serde(rename = "PortMode")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_mode: Option<String>,

    #[serde(rename = "Port_1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_1: Option<PortSettingsRequest>,
    #[serde(rename = "Port_2")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_2: Option<PortSettingsRequest>,
    #[serde(rename = "Port_3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_3: Option<PortSettingsRequest>,
    #[serde(rename = "Port_4")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_4: Option<PortSettingsRequest>,
    #[serde(rename = "Port_5")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_5: Option<PortSettingsRequest>,
    #[serde(rename = "Port_6")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_6: Option<PortSettingsRequest>,
    #[serde(rename = "Port_7")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_7: Option<PortSettingsRequest>,
    #[serde(rename = "Port_8")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_8: Option<PortSettingsRequest>,
    #[serde(rename = "Port_9")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_9: Option<PortSettingsRequest>,
    #[serde(rename = "Port_10")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_10: Option<PortSettingsRequest>,
}

impl PortSettingsApplyRequest {
    /// Create a request targeting a single port.
    ///
    /// Returns an error if `port_id` is not in the valid range (1–10).
    pub fn single_port(port_id: u32, settings: PortSettingsRequest) -> Result<Self> {
        use anyhow::bail;

        if !(1..=10).contains(&port_id) {
            bail!("Invalid port number: {}. Must be 1–10.", port_id);
        }
        let port_num = Some("10".to_string());
        let port_mode = Some("PORT_MODE_8_PLUS_2".to_string());
        let mut req = Self {
            port_num,
            port_mode,
            ..Default::default()
        };
        match port_id {
            1 => req.port_1 = Some(settings),
            2 => req.port_2 = Some(settings),
            3 => req.port_3 = Some(settings),
            4 => req.port_4 = Some(settings),
            5 => req.port_5 = Some(settings),
            6 => req.port_6 = Some(settings),
            7 => req.port_7 = Some(settings),
            8 => req.port_8 = Some(settings),
            9 => req.port_9 = Some(settings),
            10 => req.port_10 = Some(settings),
            // port_id already validated to be 1-10 above
            _ => unreachable!(),
        }
        Ok(req)
    }
}

/// Flat body for `POST /apply_user_port_setting.json` (electrical ports 1-8).
/// Confirmed against official web UI (FW 2.0.0.3): scalar fields plus a
/// `port_list` of port-id strings; `port_num` is the number of selected ports.
/// Field values use the UI's exact spelling: "Enable"/"Disable",
/// "Auto", "10Mbps Half", "10Mbps Full", "100Mbps Half", "100Mbps Full",
/// "1000Mbps Full", "2500Mbps Full", "10Gbps Full" (note the space before
/// the duplex), and flow "On"/"Off".
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PortApplyFlatRequest {
    #[serde(rename = "port_sts")]
    pub port_sts: String,
    #[serde(rename = "port_spd_duplex")]
    pub port_spd_duplex: String,
    #[serde(rename = "flow_ctrl")]
    pub flow_ctrl: String,
    #[serde(rename = "port_num")]
    pub port_num: u32,
    #[serde(rename = "port_list")]
    pub port_list: Vec<String>,
}

impl PortApplyFlatRequest {
    /// Build a request for a single electrical port (1-8).
    pub fn single_port(
        port_id: u32,
        status: &str,
        speed: &str,
        flow: &str,
    ) -> Result<Self, anyhow::Error> {
        if !(1..=8).contains(&port_id) {
            anyhow::bail!("Flat port settings only apply to ports 1-8, got {}", port_id);
        }
        Ok(Self {
            port_sts: status.to_string(),
            port_spd_duplex: speed.to_string(),
            flow_ctrl: flow.to_string(),
            port_num: 1,
            port_list: vec![port_id.to_string()],
        })
    }
}

/// Normalize a GET-side port value ("Enabled", "2500MbpsFull") to the write-side
/// spelling the official web UI posts ("Enable", "2500Mbps Full").
pub fn normalize_port_write_value(key: &str, v: &str) -> String {
    match key {
        "Port_Status" => match v {
            "Enabled" => "Enable".to_string(),
            "Disabled" => "Disable".to_string(),
            other => other.to_string(),
        },
        "Spd_Duplex_Cfg" => match v {
            "10MbpsHalf" => "10Mbps Half".to_string(),
            "10MbpsFull" => "10Mbps Full".to_string(),
            "100MbpsHalf" => "100Mbps Half".to_string(),
            "100MbpsFull" => "100Mbps Full".to_string(),
            "1000MbpsFull" => "1000Mbps Full".to_string(),
            "2500MbpsFull" => "2500Mbps Full".to_string(),
            "10GbpsFull" => "10Gbps Full".to_string(),
            other => other.to_string(),
        },
        _ => v.to_string(),
    }
}

// ---------------------------------------------------------------------------
// SFP+ extended port settings (ports 9-10)
// ---------------------------------------------------------------------------

/// Body for `POST /apply_ext_port_setting.json` — optical/SFP+ ports.
/// Confirmed flat format from official web UI (FW 2.0.0.3):
/// arrays for each field, one entry per selected port.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ExtPortSettingRequest {
    #[serde(rename = "port_sts")]
    pub port_sts: Vec<String>,
    #[serde(rename = "port_spd_duplex")]
    pub port_spd_duplex: Vec<String>,
    #[serde(rename = "flow_ctrl")]
    pub flow_ctrl: Vec<String>,
    pub mode: Vec<u32>,
    #[serde(rename = "port_list")]
    pub port_list: Vec<String>,
}

impl ExtPortSettingRequest {
    /// Build a request for a single SFP+ port (9 or 10).
    pub fn single_port(
        port_id: u32,
        status: &str,
        speed: &str,
        flow: &str,
    ) -> Result<Self, anyhow::Error> {
        if !(9..=10).contains(&port_id) {
            anyhow::bail!(
                "Ext port settings only apply to SFP+ ports 9-10, got {}",
                port_id
            );
        }
        Ok(Self {
            port_sts: vec![status.to_string()],
            port_spd_duplex: vec![speed.to_string()],
            flow_ctrl: vec![flow.to_string()],
            mode: vec![0],
            port_list: vec![port_id.to_string()],
        })
    }
}

// ---------------------------------------------------------------------------
// Network settings
// ---------------------------------------------------------------------------

/// Body for `POST /network_settings_ipv4.json`
/// **Confidence: likely** (inferred from GET /network_settings.json)
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct NetworkSettingsRequest {
    #[serde(rename = "ipAddress")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub netmask: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,

    /// "0" = static, "1" = DHCP
    #[serde(rename = "dhcpEnabled")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dhcp_enabled: Option<String>,

    #[serde(rename = "dnsServer")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_server: Option<String>,

    /// "0" = manual, "1" = auto from DHCP
    #[serde(rename = "autoDnsEnabled")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_dns_enabled: Option<String>,
}

// ---------------------------------------------------------------------------
// VLAN
// ---------------------------------------------------------------------------

/// Body for `POST /port_vlan.json` — **confirmed against the web UI's own
/// JS** (`port_based_vlan.html`, fw 2.0.0.3). The write is batch-style: one
/// frame type + one PVID applied to a list of selected ports. Form-serialized
/// values are strings, so `vlan_id`/pvid/frame type go over the wire as
/// strings and the port list as an array of strings.
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct PortVlanRequest {
    #[serde(rename = "port_based_vlan_frame_type")]
    pub frame_type: String,
    #[serde(rename = "port_based_vlan_pvid_input")]
    pub pvid: String,
    #[serde(rename = "port_based_vlan_selection")]
    pub selection: Vec<String>,
}

impl PortVlanRequest {
    /// Apply one PVID/frame-type to a single port (CLI/TUI convenience).
    pub fn single_port(port: u32, pvid: u32, frame_type: u32) -> anyhow::Result<Self> {
        if !(1..=10).contains(&port) {
            anyhow::bail!("Invalid port: {}. Must be 1-10.", port);
        }
        Ok(Self {
            frame_type: frame_type.to_string(),
            pvid: pvid.to_string(),
            selection: vec![port.to_string()],
        })
    }
}

// ---------------------------------------------------------------------------
// IGMP
// ---------------------------------------------------------------------------

/// Body for `POST /igmp_config.json`
/// **Confidence: speculative** (inferred from GET response)
/// One entry of the `updatedVlans` array in a `POST /tag_vlan.json` body.
///
/// Confirmed against the web UI's own JS (tag_based_vlan.html, fw 2.0.0.3):
/// `vlan_id` must be a **string**, and `port_states` is **1-based with a
/// leading 0**: `port_states[0] = 0`, `port_states[i]` = state of port i
/// (0 = not a member, 1 = untagged, 2 = tagged). The switch stores it
/// 0-indexed on read.
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct TagVlanUpdate {
    pub port_states: Vec<u32>,
    #[serde(rename = "vlan_id")]
    pub vlan_id: String,
    #[serde(rename = "vlan_name", default)]
    pub vlan_name: String,
}

/// Body for `POST /tag_vlan.json` — confirmed format (see TagVlanUpdate):
/// `{"deletedVlans":[20],"updatedVlans":[{"port_states":[...],"vlan_id":"20","vlan_name":""}]}`
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct TagVlanRequest {
    #[serde(rename = "deletedVlans")]
    pub deleted_vlans: Vec<u32>,
    #[serde(rename = "updatedVlans")]
    pub updated_vlans: Vec<TagVlanUpdate>,
}

impl TagVlanRequest {
    /// Build a write from CLI-style comma-separated port lists, using the
    /// format the web UI itself posts (verified live on fw 2.0.0.3).
    pub fn from_port_lists(
        vid: u32,
        tagged: Option<&str>,
        untagged: Option<&str>,
        cur: Option<&TagVlanEntry>,
        port_num: u32,
        delete: bool,
    ) -> Self {
        let n = port_num.max(10);
        if delete {
            return Self {
                deleted_vlans: vec![vid],
                updated_vlans: vec![],
            };
        }
        let parse_list = |s: Option<&str>| -> Vec<u32> {
            s.map(|s| {
                s.split(',')
                    .filter_map(|p| p.trim().parse::<u32>().ok())
                    .filter(|p| *p >= 1 && *p <= n)
                    .collect()
            })
            .unwrap_or_default()
        };
        let tagged_ports = parse_list(tagged);
        let untagged_ports = parse_list(untagged);
        // 1-based array with leading 0, as the web UI posts it
        let mut states: Vec<u32> = vec![0; (n + 1) as usize];
        if let Some(e) = cur {
            // stored entries are 0-indexed: port p lives at index p-1
            for p in 1..=n {
                if let Some(v) = e.port_states.get((p - 1) as usize) {
                    states[p as usize] = *v;
                }
            }
        }
        for p in &tagged_ports {
            states[*p as usize] = crate::models::PORT_STATE_TAGGED;
        }
        for p in &untagged_ports {
            states[*p as usize] = crate::models::PORT_STATE_UNTAGGED;
        }
        Self {
            deleted_vlans: vec![],
            updated_vlans: vec![TagVlanUpdate {
                port_states: states,
                vlan_id: vid.to_string(),
                vlan_name: cur.map(|e| e.vlan_name.clone()).unwrap_or_default(),
            }],
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct IgmpConfigRequest {
    /// "on" or "off"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub igmp: Option<String>,
    /// "on" or "off"
    #[serde(rename = "fast_leave")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_leave: Option<String>,
    /// "on" or "off"
    #[serde(rename = "report_flood")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_flood: Option<String>,
}

// ---------------------------------------------------------------------------
// Storm control
// ---------------------------------------------------------------------------

/// Body for `POST /storm_ctrl_cfg.json`
/// Confirmed against the official web UI (storm_control.html): the form posts
/// flat fields, rate in **Mbps (1-1000)**, not the Kbps array shape the GET
/// response suggests.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct StormControlRequest {
    pub storm_type: String, // broadcast | multicast | unicast | unmcast
    pub port: u32,          // port number (web UI field name)
    pub state: u32,         // 1 = enabled, 0 = disabled
    pub rate: u32,          // Mbps, 1-1000
}

// ---------------------------------------------------------------------------
// Port mirror — write format (confirmed from official web UI, FW 2.0.0.3)
// ---------------------------------------------------------------------------

/// Body for `POST /port_mirror.json` — flat format confirmed from the UI's
/// axios POST. `Ingress_Status`/`Egress_Status` are single global values
/// ("0"/"1") applied to all selected source ports; `mirrored_port_selection`
/// is an array of source port IDs; `mirroring_port_selection` is the single
/// destination port ("0" = disable mirroring).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PortMirrorWriteRequest {
    #[serde(rename = "Ingress_Status")]
    pub ingress_status: String,
    #[serde(rename = "Egress_Status")]
    pub egress_status: String,
    #[serde(rename = "mirrored_port_selection")]
    pub mirrored_port_selection: Vec<String>,
    #[serde(rename = "mirroring_port_selection")]
    pub mirroring_port_selection: String,
}

// ---------------------------------------------------------------------------
// Port mirror (legacy per-port request — inferred from GET, NOT the real
// POST wire format; kept for backward compat)
// ---------------------------------------------------------------------------

/// Body for `POST /port_mirror.json` (legacy shape)
/// **Confidence: speculative** (inferred from GET response)
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PortMirrorRequest {
    #[serde(rename = "PortNum")]
    pub port_num: String,

    #[serde(rename = "MonitoringPortId")]
    pub monitoring_port_id: String,

    #[serde(rename = "Port_1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_1: Option<PortMirrorEntry>,
    #[serde(rename = "Port_2")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_2: Option<PortMirrorEntry>,
    #[serde(rename = "Port_3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_3: Option<PortMirrorEntry>,
    #[serde(rename = "Port_4")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_4: Option<PortMirrorEntry>,
    #[serde(rename = "Port_5")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_5: Option<PortMirrorEntry>,
    #[serde(rename = "Port_6")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_6: Option<PortMirrorEntry>,
    #[serde(rename = "Port_7")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_7: Option<PortMirrorEntry>,
    #[serde(rename = "Port_8")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_8: Option<PortMirrorEntry>,
    #[serde(rename = "Port_9")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_9: Option<PortMirrorEntry>,
    #[serde(rename = "Port_10")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_10: Option<PortMirrorEntry>,
}

// ---------------------------------------------------------------------------
// STP
// ---------------------------------------------------------------------------

/// Body for `POST /stp.json`
/// **Confidence: speculative** (inferred from GET response)
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct StpConfigRequest {
    /// "0" = disabled, "1" = enabled
    #[serde(rename = "stp_enable")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stp_enable: Option<String>,

    #[serde(rename = "stp_rstp_mode")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stp_rstp_mode: Option<String>,

    #[serde(rename = "num_ports")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_ports: Option<String>,

    /// Flattened per-port edge settings
    #[serde(flatten)]
    pub raw: serde_json::Value,
}

impl StpConfigRequest {
    pub fn enable() -> Self {
        Self {
            stp_enable: Some("1".to_string()),
            ..Default::default()
        }
    }

    pub fn disable() -> Self {
        Self {
            stp_enable: Some("0".to_string()),
            ..Default::default()
        }
    }

    /// Set the STP mode ("STP" or "RSTP"; case-insensitive input).
    pub fn mode(mode: &str) -> Self {
        Self {
            stp_rstp_mode: Some(mode.to_uppercase()),
            ..Default::default()
        }
    }

    /// Set one port's edge (PortFast) flag. Raw shape mirrors the GET
    /// response: `{"Port_<n>": {"Stp_Edge_<n>": "1"|"0"}}`.
    pub fn set_edge(port: u32, on: bool) -> Self {
        let mut inner = serde_json::Map::new();
        inner.insert(
            format!("Stp_Edge_{}", port),
            serde_json::Value::String(if on { "1" } else { "0" }.to_string()),
        );
        let mut outer = serde_json::Map::new();
        outer.insert(format!("Port_{}", port), serde_json::Value::Object(inner));
        Self {
            num_ports: Some("10".to_string()),
            raw: serde_json::Value::Object(outer),
            ..Default::default()
        }
    }

    /// Set one port's path cost. Raw shape: `{"Port_<n>": {"Stp_PathCost_<n>": "<cost>"}}`.
    pub fn set_path_cost(port: u32, cost: u32) -> Self {
        let mut inner = serde_json::Map::new();
        inner.insert(
            format!("Stp_PathCost_{}", port),
            serde_json::Value::String(cost.to_string()),
        );
        let mut outer = serde_json::Map::new();
        outer.insert(format!("Port_{}", port), serde_json::Value::Object(inner));
        Self {
            num_ports: Some("10".to_string()),
            raw: serde_json::Value::Object(outer),
            ..Default::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Trunk / LACP
// ---------------------------------------------------------------------------

/// Body for `POST /port_trunk_cfg.json`
/// **Confidence: speculative** (inferred from GET response)
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct TrunkConfigRequest {
    #[serde(rename = "PortNum")]
    pub port_num: u32,
    pub system_priority: u32,

    #[serde(rename = "Port_1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_1: Option<TrunkPortEntry>,
    #[serde(rename = "Port_2")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_2: Option<TrunkPortEntry>,
    #[serde(rename = "Port_3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_3: Option<TrunkPortEntry>,
    #[serde(rename = "Port_4")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_4: Option<TrunkPortEntry>,
    #[serde(rename = "Port_5")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_5: Option<TrunkPortEntry>,
    #[serde(rename = "Port_6")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_6: Option<TrunkPortEntry>,
    #[serde(rename = "Port_7")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_7: Option<TrunkPortEntry>,
    #[serde(rename = "Port_8")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_8: Option<TrunkPortEntry>,
    #[serde(rename = "Port_9")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_9: Option<TrunkPortEntry>,
    #[serde(rename = "Port_10")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_10: Option<TrunkPortEntry>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TrunkPortEntry {
    /// Which port this entry is for (1-10). Not part of the wire format; used
    /// to generate the correct `portTypeId_<n>` / `Port_<n>_grpInd` keys
    /// during serialization.
    #[serde(skip)]
    pub port_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_type: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_priority: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lacp_timeout: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<u32>,
}

impl Default for TrunkPortEntry {
    fn default() -> Self {
        Self {
            port_id: 1,
            port_type: None,
            port_priority: None,
            lacp_timeout: None,
            group_index: None,
            state: None,
        }
    }
}

/// Serialize with per-port key names (`portTypeId_<n>`, `Port_<n>_grpInd`)
/// so entries for ports 2-10 are not misparsed as port 1 by the switch.
impl Serialize for TrunkPortEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        // Only the fields the official web UI form submits — no state
        if let Some(v) = self.port_type {
            map.serialize_entry(&format!("portTypeId_{}", self.port_id), &v)?;
        }
        if let Some(v) = self.port_priority {
            map.serialize_entry(&format!("portPriorityId_{}", self.port_id), &v)?;
        }
        if let Some(v) = self.lacp_timeout {
            map.serialize_entry(&format!("lacpTimeoutId_{}", self.port_id), &v)?;
        }
        if let Some(v) = self.group_index {
            map.serialize_entry(&format!("Port_{}_grpInd", self.port_id), &v)?;
        }
        map.end()
    }
}

// ---------------------------------------------------------------------------
// Loop protection config
// ---------------------------------------------------------------------------

/// Body for `POST /port_lock_cfg.json` — loop protection.
/// All fields optional; the UI sends the full GET snapshot plus overrides.
/// Confirmed wire format (FW 2.0.0.3, 2026-12-14): loop_stp_sel, detect_enable,
/// time_interval, cPrev ride alongside the Port_N snapshot.
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct LoopProtectionRequest {
    #[serde(rename = "PortNum")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_num: Option<String>,

    /// "loop" — selects loop-protection mode (vs "stp")
    #[serde(rename = "loop_stp_sel")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_stp_sel: Option<String>,

    /// "1" = enabled, "0" = disabled
    #[serde(rename = "detect_enable")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detect_enable: Option<String>,

    /// Detection interval in seconds
    #[serde(rename = "time_interval")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_interval: Option<String>,

    /// Recovery time in seconds
    #[serde(rename = "recover_time")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recover_time: Option<String>,

    /// "on" — checkbox marker from the UI form
    #[serde(rename = "cPrev")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub c_prev: Option<String>,
}

// ---------------------------------------------------------------------------
// Backup/restore (full config snapshot)
// ---------------------------------------------------------------------------

/// Complete switch configuration snapshot for backup/restore.
/// Excludes dynamic data (MAC tables, port statistics, loop violation state).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SwitchConfigSnapshot {
    pub metadata: ConfigMetadata,
    pub system_info: crate::models::SystemInfo,
    pub network_settings: crate::models::NetworkSettings,
    pub port_settings: crate::models::PortSettingsResponse,
    pub port_vlan: crate::models::PortVlanResponse,
    #[serde(default)]
    pub tag_vlan: crate::models::TagVlanResponse,
    pub igmp_config: crate::models::IgmpConfig,
    pub storm_control: crate::models::StormControlResponse,
    pub port_mirror: crate::models::PortMirrorResponse,
    pub stp_config: crate::models::StpConfig,
    pub trunk_config: crate::models::TrunkConfigResponse,
    #[serde(default)]
    pub loop_protection_config: crate::models::LoopProtectionConfig,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ConfigMetadata {
    /// Tool version that created the backup
    pub tool_version: String,
    /// Switch host:port used at backup time
    pub switch_host: String,
    /// Config name from config file, or host
    pub switch_name: String,
    /// ISO 8601 timestamp
    pub timestamp: String,
}

// ---------------------------------------------------------------------------
// Extra endpoints confirmed from the official web UI (2026-12-14, FW 2.0.0.3)
// ---------------------------------------------------------------------------

/// `POST /igmp_query_config.json` — add an IGMP querier entry.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct IgmpQueryRequest {
    pub vlan_id: String,
    pub igmp_version: String,
    pub protocol_type: String,
    pub query_ip: String,
}

/// `POST /igmp_query_del_config.json`
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct IgmpQueryDeleteRequest {
    pub vlan_id: String,
    pub igmp_version: String,
    pub query_ip: String,
}

/// `POST /igmp_rp_config.json` — add a static router port.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct IgmpRpRequest {
    pub vlan_id: String,
    pub port_id: String,
}

/// `POST /igmp_rp_del_config.json`
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct IgmpRpDeleteRequest {
    pub vlan_id: String,
    pub port_id: String,
}

/// `POST /eee_config.json` — per-port EEE toggle. Shape mirrors the GET
/// (`Idx_<n>` keys); write format confirmed live on a down port.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct EeeRequest {
    #[serde(rename = "Idx_0", skip_serializing_if = "Option::is_none")]
    pub idx_0: Option<EeePortEntry>,
    #[serde(rename = "Idx_1", skip_serializing_if = "Option::is_none")]
    pub idx_1: Option<EeePortEntry>,
    #[serde(rename = "Idx_2", skip_serializing_if = "Option::is_none")]
    pub idx_2: Option<EeePortEntry>,
    #[serde(rename = "Idx_3", skip_serializing_if = "Option::is_none")]
    pub idx_3: Option<EeePortEntry>,
    #[serde(rename = "Idx_4", skip_serializing_if = "Option::is_none")]
    pub idx_4: Option<EeePortEntry>,
    #[serde(rename = "Idx_5", skip_serializing_if = "Option::is_none")]
    pub idx_5: Option<EeePortEntry>,
    #[serde(rename = "Idx_6", skip_serializing_if = "Option::is_none")]
    pub idx_6: Option<EeePortEntry>,
    #[serde(rename = "Idx_7", skip_serializing_if = "Option::is_none")]
    pub idx_7: Option<EeePortEntry>,
    #[serde(rename = "Idx_8", skip_serializing_if = "Option::is_none")]
    pub idx_8: Option<EeePortEntry>,
    #[serde(rename = "Idx_9", skip_serializing_if = "Option::is_none")]
    pub idx_9: Option<EeePortEntry>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct EeePortEntry {
    pub eee_enable: String, // "on"/"off"
}

/// `POST /user_ac_cfg.json` — change admin password (all fields md5 hex).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct UserAccountRequest {
    pub usr: String,
    pub new_pwd: String,
    pub cur_pwd: String,
}

/// `POST /mac_add_static_mac_entries.json` / `mac_save_static_mac_entries.json`
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct StaticMacRequest {
    pub mac_txt: String,
    pub port_id_text: String,
    pub fid_text: String, // vlan id
}

/// `POST /mac_delete_static_mac_entries.json`
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct StaticMacDeleteRequest {
    pub mac_addr_txt: String,
    pub vlan_text: String,
}
