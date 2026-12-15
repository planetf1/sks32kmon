use anyhow::{bail, Context, Result};
use md5::{Digest, Md5};
use reqwest::blocking::Client as HttpClient;
use reqwest::cookie::{CookieStore, Jar};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::models::*;
use crate::write_models::*;

/// Session cookie cache format for disk persistence.
#[derive(Debug, Serialize, Deserialize)]
struct CachedSession {
    cookie_str: String,
    timestamp: u64,
}

/// Max age to trust a cached session before re-authenticating (10 minutes).
const SESSION_TTL_SECS: u64 = 600;

/// Inter-request pacing delay in milliseconds to avoid CPU exhaustion on embedded switches.
const INTER_REQUEST_PACE_MS: u64 = 40;

/// A session-authenticated HTTP client for an SKS3200 switch.
pub struct SwitchClient {
    base_url: String,
    http: HttpClient,
    cookie_jar: Arc<Jar>,
    username: String,
    password: String,
}

impl SwitchClient {
    /// Create a new client and authenticate against the switch.
    ///
    /// Reuses cached session cookies from disk if available to avoid
    /// overflowing the switch's internal session table. Falls back to
    /// `GET /authorize?loginusr=<md5(username)>&loginpwd=<md5(password)>`.
    pub fn connect(host: &str, username: &str, password: &str) -> Result<Self> {
        let base_url = format!("http://{}", host);
        let cookie_jar = Arc::new(Jar::default());

        // Configure HTTP client for gentle treatment of the embedded switch:
        // one persistent keep-alive connection reused across refresh ticks, so
        // the switch does not see a fresh TCP handshake (and socket churn) on
        // every poll.
        let http = HttpClient::builder()
            .cookie_store(true)
            .cookie_provider(cookie_jar.clone())
            .pool_max_idle_per_host(1)
            // Stay idle across refresh ticks (TUI interval is clamped to
            // 3-60s; CLI watch defaults to 5s) instead of closing between polls.
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_keepalive(Some(Duration::from_secs(15)))
            .timeout(Duration::from_secs(10))
            .build()
            .context("Failed to build HTTP client")?;

        let client = Self {
            base_url,
            http,
            cookie_jar,
            username: username.to_string(),
            password: password.to_string(),
        };

        // Try restoring an existing valid session from disk
        let mut session_restored = false;
        if let Some(cookie_str) = load_cached_session(host, username) {
            if let Ok(parsed_url) = reqwest::Url::parse(&client.base_url) {
                for part in cookie_str.split(';') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        client.cookie_jar.add_cookie_str(trimmed, &parsed_url);
                    }
                }
                // Verify the restored session with a lightweight check
                let check_url = format!("{}/status.json", client.base_url);
                if let Ok(resp) = client.http.get(&check_url).send() {
                    if resp.status().is_success() {
                        if let Ok(text) = resp.text() {
                            if !text.contains("login.html") {
                                session_restored = true;
                            }
                        }
                    }
                }
            }
        }

        if !session_restored {
            client.reauthenticate()?;
        }

        Ok(client)
    }

    /// Re-authenticate against the switch and persist session cookie to disk cache.
    pub fn reauthenticate(&self) -> Result<()> {
        let usr_hash = md5_hash(&self.username);
        let pwd_hash = md5_hash(&self.password);

        let url = format!(
            "{}/authorize?loginusr={}&loginpwd={}",
            self.base_url, usr_hash, pwd_hash
        );

        let resp = self
            .http
            .get(&url)
            .send()
            .context("Failed to send auth request")?;

        let text = resp.text().context("Failed to read auth response")?;

        // Success returns a redirect to index.html (or setup.html), failure redirects to login.html
        if text.contains("login.html") {
            bail!(
                "Authentication failed for {} — check credentials",
                self.host()
            );
        }

        // Save session cookie to disk cache
        if let Ok(parsed_url) = reqwest::Url::parse(&self.base_url) {
            if let Some(cookie_val) = self.cookie_jar.cookies(&parsed_url) {
                if let Ok(cookie_str) = cookie_val.to_str() {
                    save_cached_session(self.host(), &self.username, cookie_str);
                }
            }
        }

        Ok(())
    }

    // -- Read-only API calls ------------------------------------------------

    /// System Information — `GET /status.json`
    pub fn get_system_info(&self) -> Result<SystemInfo> {
        self.get_json("status.json")
    }

    /// Network Settings — `GET /network_settings.json`
    pub fn get_network_settings(&self) -> Result<NetworkSettings> {
        self.get_json("network_settings.json")
    }

    /// Port Settings — `GET /port_setting_load.json`
    pub fn get_port_settings(&self) -> Result<PortSettingsResponse> {
        self.get_json("port_setting_load.json")
    }

    /// Port Statistics — `GET /port_statistics.json`
    pub fn get_port_statistics(&self) -> Result<PortStatisticsResponse> {
        self.get_json("port_statistics.json")
    }

    /// Dynamic MAC Table — `GET /mac_get_dynamic_mac_entries.json`
    ///
    /// Note: The API returns `data: [{...}, {...}]` lines (JSON with `data:` prefix).
    pub fn get_dynamic_mac_entries(&self) -> Result<Vec<MacEntry>> {
        let raw = self.get_raw("mac_get_dynamic_mac_entries.json")?;
        parse_mac_entries(&raw)
    }

    /// Search/filter dynamic MAC entries — `GET /mac_search_dynamic_mac_entries.json`
    /// Uses SSE format (same `data:` lines as the full table). Query params:
    /// `mac_search_txt` (MAC substring), `vlan_search_txt` (VLAN id).
    pub fn search_mac_entries(
        &self,
        mac: Option<&str>,
        vlan: Option<&str>,
    ) -> Result<Vec<MacEntry>> {
        let mut url = "mac_search_dynamic_mac_entries.json?".to_string();
        if let Some(m) = mac {
            url.push_str(&format!("mac_search_txt={}&", m));
        }
        if let Some(v) = vlan {
            url.push_str(&format!("vlan_search_txt={}&", v));
        }
        let raw = self.get_raw(&url)?;
        parse_mac_entries(&raw)
    }

    /// VLAN port map — `POST /update_port_id_list.json` with `{vlan_id}`.
    /// Returns the list of port IDs that are members of the given VLAN.
    pub fn get_vlan_port_map(&self, vlan_id: u32) -> Result<Vec<String>> {
        self.pace();
        let url = self.url("update_port_id_list.json");
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({"vlan_id": vlan_id.to_string()}))
            .send()
            .with_context(|| "POST update_port_id_list.json failed")?;
        let body = resp.text().unwrap_or_default();
        let val: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
        Ok(val
            .get("port_map")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Trunk port state refresh — `GET /port_trunk_refresh.json`.
    /// Returns per-port LAG state (Port_N_state). Redundant with port_trunk_cfg.json
    /// for full reads, but lighter for polling.
    pub fn get_trunk_refresh(&self) -> Result<serde_json::Value> {
        self.get_json("port_trunk_refresh.json")
    }

    /// Static MAC Table — `GET /mac_get_static_mac_entries.json`
    pub fn get_static_mac_entries(&self) -> Result<Vec<StaticMacEntry>> {
        let raw = self.get_raw("mac_get_static_mac_entries.json")?;
        parse_static_mac_entries(&raw)
    }

    /// Loop Detection Status — `GET /port_loop_status.json`
    pub fn get_loop_status(&self) -> Result<LoopStatusResponse> {
        self.get_json("port_loop_status.json")
    }

    /// STP Config — `GET /stp.json`
    pub fn get_stp_config(&self) -> Result<StpConfig> {
        self.get_json("stp.json")
    }

    /// Port VLAN Config — `GET /port_vlan.json`
    pub fn get_port_vlan(&self) -> Result<PortVlanResponse> {
        self.get_json("port_vlan.json")
    }

    /// All Port PVIDs — `GET /all_port_pvid.json`
    pub fn get_all_port_pvids(&self) -> Result<PortPvidsResponse> {
        self.get_json("all_port_pvid.json")
    }

    /// Tagged VLAN database — `GET /tag_vlan.json`
    /// **Confidence: speculative** (endpoint documented in DESIGN.md, response not captured)
    pub fn get_tag_vlan(&self) -> Result<TagVlanResponse> {
        let raw = self.get_raw("tag_vlan.json")?;
        parse_tag_vlan(&raw)
    }

    /// IGMP Config — `GET /igmp_config.json`
    pub fn get_igmp_config(&self) -> Result<IgmpConfig> {
        self.get_json("igmp_config.json")
    }

    /// Storm Control Config — `GET /storm_ctrl_cfg.json`
    pub fn get_storm_control(&self) -> Result<StormControlResponse> {
        self.get_json("storm_ctrl_cfg.json")
    }

    /// Port Mirror Config — `GET /port_mirror.json`
    pub fn get_port_mirror(&self) -> Result<PortMirrorResponse> {
        self.get_json("port_mirror.json")
    }

    /// Link Aggregation Config — `GET /port_trunk_cfg.json`
    pub fn get_trunk_config(&self) -> Result<TrunkConfigResponse> {
        self.get_json("port_trunk_cfg.json")
    }

    /// Loop protection config — `GET /port_lock_cfg.json`
    /// **Confidence: speculative**
    pub fn get_loop_protection_config(&self) -> Result<LoopProtectionConfig> {
        self.get_json("port_lock_cfg.json")
    }

    // -- Write API calls ----------------------------------------------------

    /// Set device description — `POST /set_des.json`
    /// **Confidence: certain** (captured from web UI)
    pub fn set_description(&self, description: &str) -> Result<WriteResponse> {
        let body = serde_json::json!({"des": description});
        self.post_json("set_des.json", &body)
    }

    /// Apply port settings — `POST /apply_user_port_setting.json`
    /// **Confidence: likely** (inferred from GET response shape)
    pub fn set_port_settings(&self, request: &PortSettingsApplyRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("apply_user_port_setting.json", &body)
    }

    /// Apply port settings to electrical ports 1-8 — `POST /apply_user_port_setting.json`
    /// Uses the flat wire format confirmed from the official web UI (FW 2.0.0.3):
    /// `{"port_sts":"Enable","port_spd_duplex":"2500Mbps Full","flow_ctrl":"On","port_num":1,"port_list":["1"]}`.
    /// The server returns 200 even for the wrong (per-port object) shape, so the
    /// flat format is required for the change to actually take effect.
    pub fn set_port_settings_flat(&self, request: &PortApplyFlatRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("apply_user_port_setting.json", &body)
    }

    /// Apply SFP+ extended port settings — `POST /apply_ext_port_setting.json`
    pub fn set_ext_port_settings(&self, request: &ExtPortSettingRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("apply_ext_port_setting.json", &body)
    }

    /// Update IPv4 network settings — `POST /network_settings_ipv4.json`
    /// **Confidence: likely** (inferred from GET response)
    pub fn set_network_settings(&self, request: &NetworkSettingsRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("network_settings_ipv4.json", &body)
    }

    /// Set per-port VLAN config — `POST /port_vlan.json`
    /// **Confidence: speculative**
    pub fn set_port_vlan(&self, request: &PortVlanRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("port_vlan.json", &body)
    }

    /// Tagged VLAN database — `POST /tag_vlan.json`
    /// **Confidence: speculative** (not yet documented/captured; confirm against web UI)
    pub fn set_tag_vlan(&self, request: &TagVlanRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("tag_vlan.json", &body)
    }

    /// Update IGMP snooping config — `POST /igmp_config.json`
    /// **Confidence: speculative**
    pub fn set_igmp_config(&self, request: &IgmpConfigRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("igmp_config.json", &body)
    }

    /// Set storm control rates — `POST /storm_ctrl_cfg.json`
    /// **Confidence: speculative**
    pub fn set_storm_control(&self, request: &StormControlRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("storm_ctrl_cfg.json", &body)
    }

    // --- Extra endpoints confirmed from the official web UI (2026-12-14) ---

    /// Loop protection status — `GET /port_lock_cfg.json`
    pub fn get_loop_protection(&self) -> Result<serde_json::Value> {
        self.get_json("port_lock_cfg.json")
    }

    /// Loop protection global settings — `POST /port_lock_cfg.json`
    pub fn set_loop_protection(&self, request: &LoopProtectionRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("port_lock_cfg.json", &body)
    }

    /// IGMP querier entries — `GET /igmp_query_config.json`
    pub fn get_igmp_querier(&self) -> Result<serde_json::Value> {
        self.get_json("igmp_query_config.json")
    }

    /// Add IGMP querier — `POST /igmp_query_config.json`
    pub fn add_igmp_querier(&self, request: &IgmpQueryRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("igmp_query_config.json", &body)
    }

    /// Delete IGMP querier — `POST /igmp_query_del_config.json`
    pub fn del_igmp_querier(&self, request: &IgmpQueryDeleteRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("igmp_query_del_config.json", &body)
    }

    /// IGMP static router ports — `GET /igmp_rp_config.json`
    pub fn get_igmp_routers(&self) -> Result<serde_json::Value> {
        self.get_json("igmp_rp_config.json")
    }

    /// Add static router port — `POST /igmp_rp_config.json`
    pub fn add_igmp_router(&self, request: &IgmpRpRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("igmp_rp_config.json", &body)
    }

    /// Delete static router port — `POST /igmp_rp_del_config.json`
    pub fn del_igmp_router(&self, request: &IgmpRpDeleteRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("igmp_rp_del_config.json", &body)
    }

    /// EEE per-port config — `GET /eee_config.json`
    pub fn get_eee(&self) -> Result<serde_json::Value> {
        self.get_json("eee_config.json")
    }

    /// Toggle EEE on one port — `POST /eee_config.json` (Idx_<n-1> key)
    pub fn set_eee(&self, port: u32, enable: bool) -> Result<WriteResponse> {
        let entry = EeePortEntry {
            eee_enable: if enable { "on" } else { "off" }.to_string(),
        };
        let req = EeeRequest {
            idx_0: (port == 1).then_some(entry.clone()),
            idx_1: (port == 2).then_some(entry.clone()),
            idx_2: (port == 3).then_some(entry.clone()),
            idx_3: (port == 4).then_some(entry.clone()),
            idx_4: (port == 5).then_some(entry.clone()),
            idx_5: (port == 6).then_some(entry.clone()),
            idx_6: (port == 7).then_some(entry.clone()),
            idx_7: (port == 8).then_some(entry.clone()),
            idx_8: (port == 9).then_some(entry.clone()),
            idx_9: (port == 10).then_some(entry),
        };
        let body = serde_json::to_value(req)?;
        self.post_json("eee_config.json", &body)
    }

    /// Change admin password — `POST /user_ac_cfg.json` (md5 fields)
    pub fn set_password(&self, new_pwd: &str) -> Result<WriteResponse> {
        let req = UserAccountRequest {
            usr: md5_hash(&self.username),
            new_pwd: md5_hash(new_pwd),
            cur_pwd: md5_hash(&self.password),
        };
        let body = serde_json::to_value(req)?;
        self.post_json("user_ac_cfg.json", &body)
    }

    /// VLAN id list — `GET /get_vlan_list.json`
    pub fn get_vlan_list(&self) -> Result<serde_json::Value> {
        self.get_json("get_vlan_list.json")
    }

    /// Add static MAC entry — `POST /mac_add_static_mac_entries.json`
    pub fn add_static_mac(&self, request: &StaticMacRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("mac_add_static_mac_entries.json", &body)
    }

    /// Delete static MAC entry — `POST /mac_delete_static_mac_entries.json`
    pub fn del_static_mac(&self, request: &StaticMacDeleteRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("mac_delete_static_mac_entries.json", &body)
    }

    /// Clear all static MAC entries — `POST /mac_clear_static_mac_entries.json`
    pub fn clear_static_mac(&self) -> Result<WriteResponse> {
        self.post_json("mac_clear_static_mac_entries.json", &serde_json::json!({}))
    }

    /// Configure port mirroring — `POST /port_mirror.json`
    /// Uses the confirmed flat wire format from the official web UI.
    pub fn set_port_mirror(&self, request: &PortMirrorWriteRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("port_mirror.json", &body)
    }

    /// Legacy per-port mirror request (inferred shape, may be rejected by firmware)
    #[allow(dead_code)]
    pub fn set_port_mirror_legacy(&self, request: &PortMirrorRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("port_mirror.json", &body)
    }

    /// Update STP configuration — `POST /stp.json`
    /// **Confidence: speculative**
    pub fn set_stp_config(&self, request: &StpConfigRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("stp.json", &body)
    }

    /// Set trunk/LACP config — `POST /port_trunk_cfg.json`
    /// **Confidence: speculative**
    pub fn set_trunk_config(&self, request: &TrunkConfigRequest) -> Result<WriteResponse> {
        let body = serde_json::to_value(request)?;
        self.post_json("port_trunk_cfg.json", &body)
    }

    /// Save running config to startup — `POST /save_all_configs.json`
    pub fn save_config(&self) -> Result<WriteResponse> {
        let body = serde_json::json!({});
        self.post_json("save_all_configs.json", &body)
    }

    /// Clear port statistics — `GET /clear_statistics.json`
    /// Note: this endpoint uses GET, not POST (switch bug/quirk).
    pub fn clear_statistics(&self) -> Result<WriteResponse> {
        self.pace();
        let url = self.url("clear_statistics.json");
        let resp = self
            .http
            .get(&url)
            .send()
            .context("GET clear_statistics.json failed")?;

        if !resp.status().is_success() {
            bail!("GET clear_statistics.json returned HTTP {}", resp.status());
        }

        let body = resp.text().context("Read clear_statistics.json failed")?;

        if body.contains("login.html") {
            self.reauthenticate()
                .context("Session expired and re-authentication failed")?;
            self.pace();
            let retry_resp = self
                .http
                .get(&url)
                .send()
                .context("Retry GET clear_statistics.json failed")?;
            if !retry_resp.status().is_success() {
                bail!(
                    "Retry GET clear_statistics.json returned HTTP {}",
                    retry_resp.status()
                );
            }
            let retry_body = retry_resp
                .text()
                .context("Read retry clear_statistics.json failed")?;
            if retry_body.contains("login.html") {
                bail!("Session expired — please reconnect");
            }
            return serde_json::from_str(&retry_body)
                .context("Failed to parse clear_statistics.json response");
        }

        serde_json::from_str(&body).context("Failed to parse clear_statistics.json response")
    }

    /// Clear dynamic MAC table — `POST /mac_clear_dynamic_mac_entries.json`
    pub fn clear_mac_entries(&self) -> Result<WriteResponse> {
        let body = serde_json::json!({});
        self.post_json("mac_clear_dynamic_mac_entries.json", &body)
    }

    /// Reboot the switch — `POST /system_reboot.json`
    /// WARNING: Destructive operation. Switch becomes unreachable for ~30s.
    pub fn reboot(&self) -> Result<WriteResponse> {
        let body = serde_json::json!({});
        self.post_json("system_reboot.json", &body)
    }

    /// Factory reset the switch — `POST /factory_reset.json`
    /// WARNING: Destroys all configuration. Requires reconfiguration.
    pub fn factory_reset(&self) -> Result<WriteResponse> {
        let body = serde_json::json!({});
        self.post_json("factory_reset.json", &body)
    }

    /// Return the host this client is connected to (without protocol).
    pub fn host(&self) -> &str {
        self.base_url
            .strip_prefix("http://")
            .unwrap_or(&self.base_url)
    }

    /// Download config backup — reads all endpoints and serializes to JSON.
    pub fn backup_config(&self) -> Result<String> {
        let snapshot = SwitchConfigSnapshot {
            metadata: ConfigMetadata {
                tool_version: env!("CARGO_PKG_VERSION").to_string(),
                switch_host: self.host().to_string(),
                switch_name: self.host().to_string(),
                timestamp: chrono::Local::now().to_rfc3339(),
            },
            system_info: self.get_system_info()?,
            network_settings: self.get_network_settings()?,
            port_settings: self.get_port_settings()?,
            port_vlan: self.get_port_vlan()?,
            tag_vlan: self.get_tag_vlan()?,
            igmp_config: self.get_igmp_config()?,
            storm_control: self.get_storm_control()?,
            port_mirror: self.get_port_mirror()?,
            stp_config: self.get_stp_config()?,
            trunk_config: self.get_trunk_config()?,
            loop_protection_config: self.get_loop_protection_config()?,
        };
        serde_json::to_string_pretty(&snapshot).context("Failed to serialize config snapshot")
    }

    /// Restore config from JSON snapshot.
    ///
    /// Applies sections in safe order: description, ports, VLAN, IGMP, storm,
    /// mirror, STP, trunk → save → network settings LAST (since IP change
    /// disconnects the client).
    ///
    /// On real switches: network settings are applied but may cause a disconnect
    /// before the response arrives. The caller should handle this.
    pub fn restore_config(&self, config_json: &str) -> Result<WriteResponse> {
        let snapshot: SwitchConfigSnapshot =
            serde_json::from_str(config_json).context("Failed to parse config snapshot")?;

        // 1. Description (lowest risk)
        self.set_description(&snapshot.system_info.des)?;

        // 2. Port settings
        let port_req = port_settings_response_to_apply(&snapshot.port_settings);
        self.set_port_settings(&port_req)?;

        // 3. VLAN (batch write applies one pvid/frame-type to a port list,
        // so restore each port individually)
        for e in snapshot.port_vlan.ports() {
            self.set_port_vlan(&PortVlanRequest::single_port(
                e.port_id,
                e.pvid,
                e.frame_type,
            )?)?;
        }

        // 4. IGMP
        let igmp = &snapshot.igmp_config;
        self.set_igmp_config(&IgmpConfigRequest {
            igmp: Some(igmp.igmp.clone()),
            fast_leave: Some(igmp.fast_leave.clone()),
            report_flood: Some(igmp.report_flood.clone()),
        })?;

        // 5. Storm control (device takes one flat request per port+type, Mbps)
        for p in &snapshot.storm_control.ports {
            for (t, rate) in [
                ("broadcast", p.sctrl_bcast),
                ("multicast", p.sctrl_mcast),
                ("unicast", p.sctrl_unucast),
                ("unmcast", p.sctrl_unmcast),
            ] {
                self.set_storm_control(&StormControlRequest {
                    storm_type: t.to_string(),
                    port: p.port_id,
                    state: u32::from(rate > 0),
                    rate,
                })?;
            }
        }

        // 6. Port mirror
        self.set_port_mirror(&port_mirror_response_to_write_request(
            &snapshot.port_mirror,
        ))?;

        // 7. STP
        self.set_stp_config(&StpConfigRequest {
            stp_enable: Some(snapshot.stp_config.stp_enable.clone()),
            stp_rstp_mode: Some(snapshot.stp_config.stp_rstp_mode.clone()),
            num_ports: Some(snapshot.stp_config.num_ports.clone()),
            raw: snapshot.stp_config.raw.clone(),
        })?;

        // 8. Save everything applied so far
        self.save_config()?;

        // 9. Network settings LAST — may cause disconnect on IP change
        let net = &snapshot.network_settings;
        self.set_network_settings(&NetworkSettingsRequest {
            ip_address: Some(net.ip_address.clone()),
            netmask: Some(net.netmask.clone()),
            gateway: Some(net.gateway.clone()),
            dhcp_enabled: Some(net.dhcp_enabled.clone()),
            dns_server: Some(net.dns_server.clone()),
            auto_dns_enabled: Some(net.auto_dns_enabled.clone()),
        })?;

        // 10. Save network settings too
        self.save_config()
    }

    // -- Internal helpers (continued) ---------------------------------------

    fn url(&self, endpoint: &str) -> String {
        format!("{}/{}", self.base_url, endpoint)
    }

    /// Small delay between requests to avoid overloading embedded switch SoC.
    fn pace(&self) {
        std::thread::sleep(Duration::from_millis(INTER_REQUEST_PACE_MS));
    }

    /// Fetch an endpoint and deserialize as JSON. Automatically re-authenticates
    /// if the switch session has expired.
    fn get_json<T: serde::de::DeserializeOwned>(&self, endpoint: &str) -> Result<T> {
        self.pace();
        let url = self.url(endpoint);
        let resp = self
            .http
            .get(&url)
            .send()
            .with_context(|| format!("GET {} failed", endpoint))?;

        if !resp.status().is_success() {
            bail!("GET {} returned HTTP {}", endpoint, resp.status());
        }

        let body = resp
            .text()
            .with_context(|| format!("Read {} failed", endpoint))?;

        // Check for session expiry — re-authenticate and retry once
        if body.contains("login.html") {
            self.reauthenticate()
                .context("Session expired and re-authentication failed")?;
            self.pace();
            let retry_resp = self
                .http
                .get(&url)
                .send()
                .with_context(|| format!("Retry GET {} failed", endpoint))?;
            if !retry_resp.status().is_success() {
                bail!(
                    "Retry GET {} returned HTTP {}",
                    endpoint,
                    retry_resp.status()
                );
            }
            let retry_body = retry_resp
                .text()
                .with_context(|| format!("Read retry {} failed", endpoint))?;
            if retry_body.contains("login.html") {
                bail!("Session expired — please reconnect");
            }
            return serde_json::from_str(&retry_body)
                .with_context(|| format!("Failed to parse JSON from {}", endpoint));
        }

        serde_json::from_str(&body)
            .with_context(|| format!("Failed to parse JSON from {}", endpoint))
    }

    /// Fetch an endpoint and return raw text (for endpoints with non-standard JSON).
    fn get_raw(&self, endpoint: &str) -> Result<String> {
        self.pace();
        let url = self.url(endpoint);
        let resp = self
            .http
            .get(&url)
            .send()
            .with_context(|| format!("GET {} failed", endpoint))?;

        if !resp.status().is_success() {
            bail!("GET {} returned HTTP {}", endpoint, resp.status());
        }

        let body = resp
            .text()
            .with_context(|| format!("Read {} failed", endpoint))?;

        if body.contains("login.html") {
            self.reauthenticate()
                .context("Session expired and re-authentication failed")?;
            self.pace();
            let retry_resp = self
                .http
                .get(&url)
                .send()
                .with_context(|| format!("Retry GET {} failed", endpoint))?;
            if !retry_resp.status().is_success() {
                bail!(
                    "Retry GET {} returned HTTP {}",
                    endpoint,
                    retry_resp.status()
                );
            }
            let retry_body = retry_resp
                .text()
                .with_context(|| format!("Read retry {} failed", endpoint))?;
            if retry_body.contains("login.html") {
                bail!("Session expired — please reconnect");
            }
            return Ok(retry_body);
        }

        Ok(body)
    }

    /// POST an endpoint with a JSON body and deserialize the response.
    ///
    /// Mirrors `get_json` but uses POST with `Content-Type: application/json`.
    /// Checks for session expiry in the response body and re-authenticates if needed.
    fn post_json<T: serde::Serialize>(&self, endpoint: &str, body: &T) -> Result<WriteResponse> {
        self.pace();
        let url = self.url(endpoint);
        let resp = self
            .http
            .post(&url)
            .json(body)
            .send()
            .with_context(|| format!("POST {} failed", endpoint))?;

        if !resp.status().is_success() {
            bail!("POST {} returned HTTP {}", endpoint, resp.status());
        }

        let response_body = resp
            .text()
            .with_context(|| format!("Read {} response failed", endpoint))?;

        // Check for session expiry
        if response_body.contains("login.html") {
            self.reauthenticate()
                .context("Session expired and re-authentication failed")?;
            self.pace();
            let retry_resp = self
                .http
                .post(&url)
                .json(body)
                .send()
                .with_context(|| format!("Retry POST {} failed", endpoint))?;
            if !retry_resp.status().is_success() {
                bail!(
                    "Retry POST {} returned HTTP {}",
                    endpoint,
                    retry_resp.status()
                );
            }
            let retry_body = retry_resp
                .text()
                .with_context(|| format!("Read retry {} response failed", endpoint))?;
            if retry_body.contains("login.html") {
                bail!("Session expired — please reconnect");
            }
            if retry_body.trim().is_empty() {
                return Ok(WriteResponse {
                    result: Some("success".to_string()),
                });
            }
            return serde_json::from_str(&retry_body)
                .with_context(|| format!("Failed to parse JSON from {}", endpoint));
        }

        // Try to parse as WriteResponse, but accept empty/redirect responses too
        if response_body.trim().is_empty() {
            return Ok(WriteResponse {
                result: Some("success".to_string()),
            });
        }

        serde_json::from_str(&response_body)
            .with_context(|| format!("Failed to parse JSON from {}", endpoint))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn session_cache_path(host: &str, username: &str) -> Option<PathBuf> {
    let safe_host = host.replace(|c: char| !c.is_alphanumeric() && c != '.' && c != '-', "_");
    let user_hash = md5_hash(username);
    let dir = match std::env::var("HOME") {
        Ok(home) => PathBuf::from(home)
            .join(".cache")
            .join("sks3200")
            .join("sessions"),
        Err(_) => std::env::temp_dir().join("sks3200_sessions"),
    };
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(format!("session_{}_{}.json", safe_host, user_hash)))
}

fn load_cached_session(host: &str, username: &str) -> Option<String> {
    let path = session_cache_path(host, username)?;
    let content = std::fs::read_to_string(path).ok()?;
    let cached: CachedSession = serde_json::from_str(&content).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if now.saturating_sub(cached.timestamp) < SESSION_TTL_SECS {
        Some(cached.cookie_str)
    } else {
        None
    }
}

fn save_cached_session(host: &str, username: &str, cookie_str: &str) {
    if let Some(path) = session_cache_path(host, username) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let cached = CachedSession {
            cookie_str: cookie_str.to_string(),
            timestamp: now,
        };
        if let Ok(json) = serde_json::to_string(&cached) {
            let _ = std::fs::write(path, json);
        }
    }
}

pub fn md5_hash(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    let result = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in result {
        use std::fmt::Write;
        let _ = write!(hex, "{:02x}", b);
    }
    hex
}

/// Parse dynamic MAC entries from the weird `data: [...]data: [...]` format.
pub fn parse_mac_entries(raw: &str) -> Result<Vec<MacEntry>> {
    let mut all = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if let Some(json) = line.strip_prefix("data: ") {
            let batch: Vec<MacEntry> =
                serde_json::from_str(json).context("Failed to parse MAC entry batch")?;
            all.extend(batch);
        }
    }
    Ok(all)
}

/// Parse the tagged-VLAN database. Real responses are SSE-style: a
/// `data: {"PortNum":N}` header line followed by one `data:` line per VLAN
/// entry (`vlan_id`/`vlan_name`/`port_states`/`port_pvids`).
pub fn parse_tag_vlan(raw: &str) -> Result<TagVlanResponse> {
    let mut resp = TagVlanResponse::default();
    for line in raw.lines() {
        let line = line.trim();
        let Some(json) = line.strip_prefix("data: ") else {
            continue;
        };
        let v: serde_json::Value =
            serde_json::from_str(json).context("Failed to parse tag_vlan data line")?;
        if let Some(n) = v.get("PortNum").and_then(|x| x.as_u64()) {
            resp.port_num = n as u32;
        } else if v.get("vlan_id").is_some() {
            let e: TagVlanEntry =
                serde_json::from_value(v).context("Failed to parse tag_vlan entry")?;
            resp.entries.push(e);
        }
    }
    Ok(resp)
}

/// Parse static MAC entries (same format).
pub fn parse_static_mac_entries(raw: &str) -> Result<Vec<StaticMacEntry>> {
    let mut all = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if let Some(json) = line.strip_prefix("data: ") {
            let batch: Vec<StaticMacEntry> =
                serde_json::from_str(json).context("Failed to parse static MAC entry batch")?;
            all.extend(batch);
        }
    }
    Ok(all)
}

// ---------------------------------------------------------------------------
// Restore helpers — convert read response types to write request types
// ---------------------------------------------------------------------------

/// Build a `PortSettingsApplyRequest` from a `PortSettingsResponse`.
fn port_settings_response_to_apply(resp: &PortSettingsResponse) -> PortSettingsApplyRequest {
    fn to_req(cfg: &PortCfg) -> PortSettingsRequest {
        PortSettingsRequest {
            port_status: Some(cfg.port_status.clone()),
            spd_duplex_cfg: Some(cfg.spd_duplex_cfg.clone()),
            flow_ctrl_cfg: Some(cfg.flow_ctrl_cfg.clone()),
        }
    }

    PortSettingsApplyRequest {
        port_num: Some(resp.port_num.clone()),
        port_mode: Some(resp.port_mode.clone()),
        port_1: Some(to_req(&resp.port_1)),
        port_2: Some(to_req(&resp.port_2)),
        port_3: Some(to_req(&resp.port_3)),
        port_4: Some(to_req(&resp.port_4)),
        port_5: Some(to_req(&resp.port_5)),
        port_6: Some(to_req(&resp.port_6)),
        port_7: Some(to_req(&resp.port_7)),
        port_8: Some(to_req(&resp.port_8)),
        port_9: Some(to_req(&resp.port_9)),
        port_10: Some(to_req(&resp.port_10)),
    }
}

/// Build a `PortMirrorRequest` from a `PortMirrorResponse`.
fn port_mirror_response_to_write_request(resp: &PortMirrorResponse) -> PortMirrorWriteRequest {
    // Collect all source ports with ingress or egress enabled
    let entries = [
        &resp.port_1,
        &resp.port_2,
        &resp.port_3,
        &resp.port_4,
        &resp.port_5,
        &resp.port_6,
        &resp.port_7,
        &resp.port_8,
        &resp.port_9,
        &resp.port_10,
    ];
    let mirrored: Vec<String> = entries
        .iter()
        .filter(|e| e.ingress_status == "Enabled" || e.egress_status == "Enabled")
        .map(|e| e.port_id.clone())
        .collect();
    // The UI applies a single global ingress/egress value to all selected ports.
    // Derive from the first enabled entry (or "0" if none).
    let first = entries
        .iter()
        .find(|e| e.ingress_status == "Enabled" || e.egress_status == "Enabled");
    let ingress = first
        .map(|e| {
            if e.ingress_status == "Enabled" {
                "1"
            } else {
                "0"
            }
        })
        .unwrap_or("0")
        .to_string();
    let egress = first
        .map(|e| {
            if e.egress_status == "Enabled" {
                "1"
            } else {
                "0"
            }
        })
        .unwrap_or("0")
        .to_string();

    PortMirrorWriteRequest {
        ingress_status: ingress,
        egress_status: egress,
        mirrored_port_selection: mirrored,
        mirroring_port_selection: resp.monitoring_port_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_md5_hash() {
        assert_eq!(md5_hash("admin"), "21232f297a57a5a743894a0e4a801fc3");
    }

    #[test]
    fn test_parse_mac_entries() {
        let raw = "data: [{\"Dynamic_idx\":1,\"Dynamic_mac_addr\":\"00:0E:58:85:04:82\",\"Dynamic_vlan_id\":1,\"Dynamic_fid\":0,\"Dynamic_portid\":8,\"Dynamic_age_timer\":244}]\n";
        let entries = parse_mac_entries(raw).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].mac_addr, "00:0E:58:85:04:82");
        assert_eq!(entries[0].port_id, 8);
        assert_eq!(entries[0].age_timer, 244);
    }

    #[test]
    fn test_parse_mac_entries_multiple_lines() {
        let raw = concat!(
            "data: [{\"Dynamic_idx\":1,\"Dynamic_mac_addr\":\"00:0E:58:85:04:82\",\"Dynamic_vlan_id\":1,\"Dynamic_fid\":0,\"Dynamic_portid\":8,\"Dynamic_age_timer\":244}]\n",
            "data: [{\"Dynamic_idx\":2,\"Dynamic_mac_addr\":\"DC:A6:32:43:C4:B0\",\"Dynamic_vlan_id\":1,\"Dynamic_fid\":0,\"Dynamic_portid\":6,\"Dynamic_age_timer\":244}]\n",
        );
        let entries = parse_mac_entries(raw).unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn test_loop_protection_request_wire_format() {
        let req = LoopProtectionRequest {
            port_num: Some("10".to_string()),
            loop_stp_sel: Some("loop".to_string()),
            detect_enable: Some("1".to_string()),
            time_interval: Some("10".to_string()),
            recover_time: None,
            c_prev: Some("on".to_string()),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["loop_stp_sel"], "loop");
        assert_eq!(v["detect_enable"], "1");
        assert_eq!(v["cPrev"], "on");
        assert_eq!(v["PortNum"], "10");
        assert!(v.get("recover_time").is_none()); // skipped when None
    }

    #[test]
    fn test_igmp_query_request_wire_format() {
        let req = IgmpQueryRequest {
            vlan_id: "20".to_string(),
            igmp_version: "3".to_string(),
            protocol_type: "igmp".to_string(),
            query_ip: "192.168.20.254".to_string(),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["vlan_id"], "20");
        assert_eq!(v["igmp_version"], "3");
        assert_eq!(v["protocol_type"], "igmp");
        assert_eq!(v["query_ip"], "192.168.20.254");
    }

    #[test]
    fn test_igmp_rp_request_wire_format() {
        let req = IgmpRpRequest {
            vlan_id: "20".to_string(),
            port_id: "7".to_string(),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["vlan_id"], "20");
        assert_eq!(v["port_id"], "7");
    }

    #[test]
    fn test_eee_request_wire_format() {
        let entry = EeePortEntry {
            eee_enable: "on".to_string(),
        };
        let req = EeeRequest {
            idx_0: None,
            idx_1: None,
            idx_2: None,
            idx_3: None,
            idx_4: None,
            idx_5: None,
            idx_6: Some(entry.clone()),
            idx_7: None,
            idx_8: None,
            idx_9: None,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["Idx_6"]["eee_enable"], "on");
        assert!(v.get("Idx_0").is_none());
    }

    #[test]
    fn test_user_account_request_md5() {
        let req = UserAccountRequest {
            usr: md5_hash("admin"),
            new_pwd: md5_hash("newpass"),
            cur_pwd: md5_hash("oldpass"),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["usr"], "21232f297a57a5a743894a0e4a801fc3");
        assert_eq!(v["new_pwd"], md5_hash("newpass"));
        assert_eq!(v["cur_pwd"], md5_hash("oldpass"));
    }

    #[test]
    fn test_static_mac_request_wire_format() {
        let req = StaticMacRequest {
            mac_txt: "aa:bb:cc:dd:ee:ff".to_string(),
            port_id_text: "3".to_string(),
            fid_text: "20".to_string(),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["mac_txt"], "aa:bb:cc:dd:ee:ff");
        assert_eq!(v["port_id_text"], "3");
        assert_eq!(v["fid_text"], "20");
    }
}

// Appended wire-format tests for mirror/trunk fixes
#[cfg(test)]
mod wire_format_tests {
    use super::*;

    #[test]
    fn test_port_mirror_write_request_wire_format() {
        let req = PortMirrorWriteRequest {
            ingress_status: "1".to_string(),
            egress_status: "0".to_string(),
            mirrored_port_selection: vec!["3".to_string(), "5".to_string()],
            mirroring_port_selection: "1".to_string(),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["Ingress_Status"], "1");
        assert_eq!(v["Egress_Status"], "0");
        assert_eq!(v["mirrored_port_selection"], serde_json::json!(["3", "5"]));
        assert_eq!(v["mirroring_port_selection"], "1");
    }

    #[test]
    fn test_trunk_entry_omits_state_in_post() {
        let entry = TrunkPortEntry {
            port_id: 7,
            port_type: Some(0),
            port_priority: Some(128),
            lacp_timeout: Some(0),
            group_index: Some(0),
            state: Some(1), // should NOT appear in serialized output
        };
        let v = serde_json::to_value(&entry).unwrap();
        assert_eq!(v["portTypeId_7"], 0);
        assert_eq!(v["portPriorityId_7"], 128);
        assert_eq!(v["lacpTimeoutId_7"], 0);
        assert_eq!(v["Port_7_grpInd"], 0);
        assert!(v.get("state").is_none());
        assert!(v.get("Port_7_state").is_none());
    }

    #[test]
    fn test_trunk_config_request_full_body() {
        let entry = TrunkPortEntry {
            port_id: 7,
            port_type: Some(1),
            port_priority: Some(200),
            lacp_timeout: Some(1),
            group_index: Some(3),
            state: None,
        };
        let req = TrunkConfigRequest {
            port_num: 10,
            system_priority: 32768,
            port_1: None,
            port_2: None,
            port_3: None,
            port_4: None,
            port_5: None,
            port_6: None,
            port_7: Some(entry),
            port_8: None,
            port_9: None,
            port_10: None,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["system_priority"], 32768);
        assert_eq!(v["Port_7"]["portTypeId_7"], 1);
        assert_eq!(v["Port_7"]["portPriorityId_7"], 200);
        assert_eq!(v["Port_7"]["Port_7_grpInd"], 3);
        assert!(v.get("Port_1").is_none());
    }
}

#[cfg(test)]
mod ext_port_tests {
    use super::*;

    #[test]
    fn test_ext_port_setting_wire_format() {
        // UI write-side spellings: "Enable"/"Disable", "2500Mbps Full" (with space)
        let req = ExtPortSettingRequest::single_port(9, "Enable", "2500Mbps Full", "On").unwrap();
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["port_sts"], serde_json::json!(["Enable"]));
        assert_eq!(v["port_spd_duplex"], serde_json::json!(["2500Mbps Full"]));
        assert_eq!(v["flow_ctrl"], serde_json::json!(["On"]));
        assert_eq!(v["mode"], serde_json::json!([0]));
        assert_eq!(v["port_list"], serde_json::json!(["9"]));
    }

    #[test]
    fn test_ext_port_rejects_non_sfp() {
        assert!(ExtPortSettingRequest::single_port(5, "Enable", "Auto", "On").is_err());
    }

    #[test]
    fn test_port_apply_flat_wire_format() {
        // Confirmed live on FW 2.0.0.3: flat body, scalar fields, port_list of ids.
        let req = PortApplyFlatRequest::single_port(2, "Enable", "2500Mbps Full", "On").unwrap();
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["port_sts"], "Enable");
        assert_eq!(v["port_spd_duplex"], "2500Mbps Full");
        assert_eq!(v["flow_ctrl"], "On");
        assert_eq!(v["port_num"], 1);
        assert_eq!(v["port_list"], serde_json::json!(["2"]));
        assert!(PortApplyFlatRequest::single_port(9, "Enable", "Auto", "On").is_err());
    }

    #[test]
    fn test_normalize_port_write_value() {
        assert_eq!(normalize_port_write_value("Port_Status", "Enabled"), "Enable");
        assert_eq!(normalize_port_write_value("Port_Status", "Disabled"), "Disable");
        assert_eq!(
            normalize_port_write_value("Spd_Duplex_Cfg", "2500MbpsFull"),
            "2500Mbps Full"
        );
        assert_eq!(normalize_port_write_value("Spd_Duplex_Cfg", "Auto"), "Auto");
    }
}
