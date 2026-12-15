//! Dispatch enum that wraps either a real or mock switch client.
//!
//! All CLI/TUI code operates on `ApiClient` without knowing the
//! underlying implementation. Methods delegate via a macro to
//! whichever variant is active.
//!
//! # Default behaviour
//!
//! - **Reads** always go to the real switch (`connect_real`).
//! - **Writes** default to mock (`connect_mock`) for safety.
//! - Use `--live` to route writes to the real switch.

use anyhow::Result;

use crate::client::SwitchClient;
use crate::mock::MockSwitchClient;
use crate::models::*;
use crate::write_models::*;

/// A switch client that is either real (HTTP) or mock (in-memory).
pub enum ApiClient {
    Real(SwitchClient),
    Mock(Box<MockSwitchClient>),
}

impl ApiClient {
    /// Create a client connected to a real switch.
    pub fn connect_real(host: &str, username: &str, password: &str) -> Result<Self> {
        let client = SwitchClient::connect(host, username, password)?;
        Ok(ApiClient::Real(client))
    }

    /// Create a mock client with in-memory state.
    pub fn connect_mock(host: &str, username: &str, password: &str) -> Result<Self> {
        MockSwitchClient::verify_auth(username, password)?;
        Ok(ApiClient::Mock(Box::new(MockSwitchClient::new(
            host, username, password,
        ))))
    }

    /// Is this client operating against a real switch?
    pub fn is_real(&self) -> bool {
        matches!(self, ApiClient::Real(_))
    }

    /// Is this client in mock mode?
    pub fn is_mock(&self) -> bool {
        matches!(self, ApiClient::Mock(_))
    }

    /// Return the host this client is connected to.
    #[allow(dead_code)]
    pub fn host(&self) -> &str {
        match self {
            ApiClient::Real(c) => c.host(),
            ApiClient::Mock(c) => c.host(),
        }
    }

    // =======================================================================
    // Read API — delegates to inner client
    // =======================================================================

    pub fn get_system_info(&self) -> Result<SystemInfo> {
        match self {
            ApiClient::Real(c) => c.get_system_info(),
            ApiClient::Mock(c) => c.get_system_info(),
        }
    }

    pub fn get_network_settings(&self) -> Result<NetworkSettings> {
        match self {
            ApiClient::Real(c) => c.get_network_settings(),
            ApiClient::Mock(c) => c.get_network_settings(),
        }
    }

    pub fn get_port_settings(&self) -> Result<PortSettingsResponse> {
        match self {
            ApiClient::Real(c) => c.get_port_settings(),
            ApiClient::Mock(c) => c.get_port_settings(),
        }
    }

    pub fn get_port_statistics(&self) -> Result<PortStatisticsResponse> {
        match self {
            ApiClient::Real(c) => c.get_port_statistics(),
            ApiClient::Mock(c) => c.get_port_statistics(),
        }
    }

    pub fn get_dynamic_mac_entries(&self) -> Result<Vec<MacEntry>> {
        match self {
            ApiClient::Real(c) => c.get_dynamic_mac_entries(),
            ApiClient::Mock(c) => c.get_dynamic_mac_entries(),
        }
    }

    pub fn get_static_mac_entries(&self) -> Result<Vec<StaticMacEntry>> {
        match self {
            ApiClient::Real(c) => c.get_static_mac_entries(),
            ApiClient::Mock(c) => c.get_static_mac_entries(),
        }
    }

    pub fn get_loop_status(&self) -> Result<LoopStatusResponse> {
        match self {
            ApiClient::Real(c) => c.get_loop_status(),
            ApiClient::Mock(c) => c.get_loop_status(),
        }
    }

    pub fn get_loop_protection_config(&self) -> Result<LoopProtectionConfig> {
        match self {
            ApiClient::Real(c) => c.get_loop_protection_config(),
            ApiClient::Mock(c) => c.get_loop_protection_config(),
        }
    }

    pub fn get_stp_config(&self) -> Result<StpConfig> {
        match self {
            ApiClient::Real(c) => c.get_stp_config(),
            ApiClient::Mock(c) => c.get_stp_config(),
        }
    }

    pub fn get_port_vlan(&self) -> Result<PortVlanResponse> {
        match self {
            ApiClient::Real(c) => c.get_port_vlan(),
            ApiClient::Mock(c) => c.get_port_vlan(),
        }
    }

    pub fn get_all_port_pvids(&self) -> Result<PortPvidsResponse> {
        match self {
            ApiClient::Real(c) => c.get_all_port_pvids(),
            ApiClient::Mock(c) => c.get_all_port_pvids(),
        }
    }

    pub fn get_tag_vlan(&self) -> Result<TagVlanResponse> {
        match self {
            ApiClient::Real(c) => c.get_tag_vlan(),
            ApiClient::Mock(c) => c.get_tag_vlan(),
        }
    }

    pub fn get_igmp_config(&self) -> Result<IgmpConfig> {
        match self {
            ApiClient::Real(c) => c.get_igmp_config(),
            ApiClient::Mock(c) => c.get_igmp_config(),
        }
    }

    pub fn get_storm_control(&self) -> Result<StormControlResponse> {
        match self {
            ApiClient::Real(c) => c.get_storm_control(),
            ApiClient::Mock(c) => c.get_storm_control(),
        }
    }

    pub fn get_port_mirror(&self) -> Result<PortMirrorResponse> {
        match self {
            ApiClient::Real(c) => c.get_port_mirror(),
            ApiClient::Mock(c) => c.get_port_mirror(),
        }
    }

    pub fn get_trunk_config(&self) -> Result<TrunkConfigResponse> {
        match self {
            ApiClient::Real(c) => c.get_trunk_config(),
            ApiClient::Mock(c) => c.get_trunk_config(),
        }
    }

    pub fn get_loop_protection(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_loop_protection(),
            ApiClient::Mock(c) => c.get_loop_protection(),
        }
    }

    pub fn get_igmp_querier(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_igmp_querier(),
            ApiClient::Mock(c) => c.get_igmp_querier(),
        }
    }

    pub fn get_igmp_routers(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_igmp_routers(),
            ApiClient::Mock(c) => c.get_igmp_routers(),
        }
    }

    pub fn get_eee(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_eee(),
            ApiClient::Mock(c) => c.get_eee(),
        }
    }

    pub fn get_vlan_list(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_vlan_list(),
            ApiClient::Mock(c) => c.get_vlan_list(),
        }
    }

    pub fn search_mac_entries(
        &self,
        mac: Option<&str>,
        vlan: Option<&str>,
    ) -> Result<Vec<MacEntry>> {
        match self {
            ApiClient::Real(c) => c.search_mac_entries(mac, vlan),
            ApiClient::Mock(c) => c.search_mac_entries(mac, vlan),
        }
    }

    pub fn get_vlan_port_map(&self, vlan_id: u32) -> Result<Vec<String>> {
        match self {
            ApiClient::Real(c) => c.get_vlan_port_map(vlan_id),
            ApiClient::Mock(c) => c.get_vlan_port_map(vlan_id),
        }
    }

    #[allow(dead_code)]
    pub fn get_trunk_refresh(&self) -> Result<serde_json::Value> {
        match self {
            ApiClient::Real(c) => c.get_trunk_refresh(),
            ApiClient::Mock(c) => c.get_trunk_refresh(),
        }
    }

    // =======================================================================
    // Write API — delegates to inner client
    // =======================================================================

    /// `POST /set_des.json` — set device description
    pub fn set_description(&self, description: &str) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_description(description),
            ApiClient::Mock(c) => c.set_description(description),
        }
    }

    /// `POST /apply_user_port_setting.json` — apply port settings
    pub fn set_port_settings(&self, request: &PortSettingsApplyRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_port_settings(request),
            ApiClient::Mock(c) => c.set_port_settings(request),
        }
    }

    /// `POST /apply_user_port_setting.json` — flat wire format (electrical ports 1-8),
    /// confirmed against the official web UI on FW 2.0.0.3.
    pub fn set_port_settings_flat(&self, request: &PortApplyFlatRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_port_settings_flat(request),
            ApiClient::Mock(c) => c.set_port_settings_flat(request),
        }
    }

    /// `POST /apply_ext_port_setting.json` — SFP+ port settings (9-10)
    pub fn set_ext_port_settings(&self, request: &ExtPortSettingRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_ext_port_settings(request),
            ApiClient::Mock(c) => c.set_ext_port_settings(request),
        }
    }

    /// `POST /network_settings_ipv4.json` — update IPv4 settings
    pub fn set_network_settings(&self, request: &NetworkSettingsRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_network_settings(request),
            ApiClient::Mock(c) => c.set_network_settings(request),
        }
    }

    /// `POST /port_vlan.json` — set per-port VLAN config
    pub fn set_port_vlan(&self, request: &PortVlanRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_port_vlan(request),
            ApiClient::Mock(c) => c.set_port_vlan(request),
        }
    }

    pub fn set_tag_vlan(&self, request: &TagVlanRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_tag_vlan(request),
            ApiClient::Mock(c) => c.set_tag_vlan(request),
        }
    }

    /// `POST /igmp_config.json` — update IGMP snooping
    pub fn set_igmp_config(&self, request: &IgmpConfigRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_igmp_config(request),
            ApiClient::Mock(c) => c.set_igmp_config(request),
        }
    }

    /// `POST /storm_ctrl_cfg.json` — set storm control rates
    pub fn set_storm_control(&self, request: &StormControlRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_storm_control(request),
            ApiClient::Mock(c) => c.set_storm_control(request),
        }
    }

    /// `POST /port_mirror.json` — configure port mirroring (confirmed flat wire format)
    pub fn set_port_mirror(&self, request: &PortMirrorWriteRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_port_mirror(request),
            ApiClient::Mock(c) => c.set_port_mirror(request),
        }
    }

    /// `POST /stp.json` — update STP configuration
    pub fn set_stp_config(&self, request: &StpConfigRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_stp_config(request),
            ApiClient::Mock(c) => c.set_stp_config(request),
        }
    }

    /// `POST /port_trunk_cfg.json` — set trunk/LACP config
    pub fn set_trunk_config(&self, request: &TrunkConfigRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_trunk_config(request),
            ApiClient::Mock(c) => c.set_trunk_config(request),
        }
    }

    /// `POST /port_lock_cfg.json` — configure loop protection
    pub fn set_loop_protection(&self, request: &LoopProtectionRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_loop_protection(request),
            ApiClient::Mock(c) => c.set_loop_protection(request),
        }
    }

    /// `POST /igmp_query_config.json` — add IGMP querier
    pub fn add_igmp_querier(&self, request: &IgmpQueryRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.add_igmp_querier(request),
            ApiClient::Mock(c) => c.add_igmp_querier(request),
        }
    }

    /// `POST /igmp_query_del_config.json` — delete IGMP querier
    pub fn del_igmp_querier(&self, request: &IgmpQueryDeleteRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.del_igmp_querier(request),
            ApiClient::Mock(c) => c.del_igmp_querier(request),
        }
    }

    /// `POST /igmp_rp_config.json` — add static router port
    pub fn add_igmp_router(&self, request: &IgmpRpRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.add_igmp_router(request),
            ApiClient::Mock(c) => c.add_igmp_router(request),
        }
    }

    /// `POST /igmp_rp_del_config.json` — delete static router port
    pub fn del_igmp_router(&self, request: &IgmpRpDeleteRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.del_igmp_router(request),
            ApiClient::Mock(c) => c.del_igmp_router(request),
        }
    }

    /// `POST /eee_config.json` — toggle EEE on a port
    pub fn set_eee(&self, port: u32, enable: bool) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_eee(port, enable),
            ApiClient::Mock(c) => c.set_eee(port, enable),
        }
    }

    /// `POST /user_ac_cfg.json` — change admin password
    pub fn set_password(&self, new_pwd: &str) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.set_password(new_pwd),
            ApiClient::Mock(c) => c.set_password(new_pwd),
        }
    }

    /// `POST /mac_add_static_mac_entries.json` — add static MAC
    pub fn add_static_mac(&self, request: &StaticMacRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.add_static_mac(request),
            ApiClient::Mock(c) => c.add_static_mac(request),
        }
    }

    /// `POST /mac_delete_static_mac_entries.json` — delete static MAC
    pub fn del_static_mac(&self, request: &StaticMacDeleteRequest) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.del_static_mac(request),
            ApiClient::Mock(c) => c.del_static_mac(request),
        }
    }

    /// `POST /mac_clear_static_mac_entries.json` — clear all static MACs
    pub fn clear_static_mac(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.clear_static_mac(),
            ApiClient::Mock(c) => c.clear_static_mac(),
        }
    }

    /// `POST /save_all_configs.json` — save running config to startup
    pub fn save_config(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.save_config(),
            ApiClient::Mock(c) => c.save_config(),
        }
    }

    /// `GET /clear_statistics.json` — clear port counters
    pub fn clear_statistics(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.clear_statistics(),
            ApiClient::Mock(c) => c.clear_statistics(),
        }
    }

    /// `POST /mac_clear_dynamic_mac_entries.json` — clear MAC table
    pub fn clear_mac_entries(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.clear_mac_entries(),
            ApiClient::Mock(c) => c.clear_mac_entries(),
        }
    }

    /// `POST /system_reboot.json` — reboot switch
    pub fn reboot(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.reboot(),
            ApiClient::Mock(c) => c.reboot(),
        }
    }

    /// `POST /factory_reset.json` — factory reset switch
    pub fn factory_reset(&self) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.factory_reset(),
            ApiClient::Mock(c) => c.factory_reset(),
        }
    }

    /// `GET /config/download` — backup config as JSON string
    pub fn backup_config(&self) -> Result<String> {
        match self {
            ApiClient::Real(c) => c.backup_config(),
            ApiClient::Mock(c) => c.backup_config(),
        }
    }

    /// `POST /config/upload` — restore config from JSON string
    pub fn restore_config(&self, config_json: &str) -> Result<WriteResponse> {
        match self {
            ApiClient::Real(c) => c.restore_config(config_json),
            ApiClient::Mock(c) => c.restore_config(config_json),
        }
    }

    // -----------------------------------------------------------------------
    // Test inspection (mock only)
    // -----------------------------------------------------------------------

    /// Return the mock write log. Returns empty vec for real client.
    #[allow(dead_code)]
    pub fn write_log(&self) -> Vec<crate::mock::MockWriteEntry> {
        match self {
            ApiClient::Mock(c) => c.write_log(),
            ApiClient::Real(_) => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_client_mock_reads() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "password123").unwrap();
        assert!(client.is_mock());
        let info = client.get_system_info().unwrap();
        assert_eq!(info.des, "SKS3200-8E2X");
    }

    #[test]
    fn test_api_client_mock_write_then_read() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "password123").unwrap();
        client.set_description("Test Switch").unwrap();
        let info = client.get_system_info().unwrap();
        assert_eq!(info.des, "Test Switch");
    }

    #[test]
    fn test_api_client_host() {
        let client = ApiClient::connect_mock("10.0.0.50", "admin", "admin").unwrap();
        assert_eq!(client.host(), "10.0.0.50");
    }

    #[test]
    fn test_api_client_is_real() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "admin").unwrap();
        assert!(!client.is_real());
        assert!(client.is_mock());
    }

    #[test]
    fn test_api_client_write_log_captures() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "admin").unwrap();
        client.set_description("test").unwrap();
        client.save_config().unwrap();
        let log = client.write_log();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].operation, "set_description");
    }

    #[test]
    fn test_api_client_backup_restore_roundtrip() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "admin").unwrap();
        client.set_description("Original").unwrap();
        let backup = client.backup_config().unwrap();

        client.set_description("Changed").unwrap();
        client.restore_config(&backup).unwrap();

        let info = client.get_system_info().unwrap();
        assert_eq!(info.des, "Original");
    }

    #[test]
    fn test_api_client_new_read_endpoints() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "admin").unwrap();
        assert!(client.get_loop_protection().is_ok());
        assert!(client.get_igmp_querier().is_ok());
        assert!(client.get_igmp_routers().is_ok());
        assert!(client.get_eee().is_ok());
        assert!(client.get_vlan_list().is_ok());
    }

    #[test]
    fn test_api_client_new_write_endpoints() {
        let client = ApiClient::connect_mock("192.168.1.1", "admin", "admin").unwrap();
        let q = IgmpQueryRequest {
            vlan_id: "20".into(),
            igmp_version: "3".into(),
            protocol_type: "igmp".into(),
            query_ip: "192.168.20.254".into(),
        };
        assert!(client.add_igmp_querier(&q).unwrap().is_success());
        let qd = IgmpQueryDeleteRequest {
            vlan_id: "20".into(),
            igmp_version: "3".into(),
            query_ip: "192.168.20.254".into(),
        };
        assert!(client.del_igmp_querier(&qd).unwrap().is_success());
        let rp = IgmpRpRequest {
            vlan_id: "20".into(),
            port_id: "7".into(),
        };
        assert!(client.add_igmp_router(&rp).unwrap().is_success());
        let rpd = IgmpRpDeleteRequest {
            vlan_id: "20".into(),
            port_id: "7".into(),
        };
        assert!(client.del_igmp_router(&rpd).unwrap().is_success());
        assert!(client.set_eee(7, true).unwrap().is_success());
        assert!(client.set_password("newpass").unwrap().is_success());
        let sm = StaticMacRequest {
            mac_txt: "aa:bb:cc:dd:ee:ff".into(),
            port_id_text: "3".into(),
            fid_text: "20".into(),
        };
        assert!(client.add_static_mac(&sm).unwrap().is_success());
        let sd = StaticMacDeleteRequest {
            mac_addr_txt: "aa:bb:cc:dd:ee:ff".into(),
            vlan_text: "20".into(),
        };
        assert!(client.del_static_mac(&sd).unwrap().is_success());
        assert!(client.clear_static_mac().unwrap().is_success());
    }
}
