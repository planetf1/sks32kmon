# sks3200 — XikeStor SKS3200-8E2X Switch Manager

A Rust CLI + TUI tool for managing **XikeStor (兮克) SKS3200-8E2X** switches
remotely. These are 8×2.5G + 2×10G SFP+ web-managed switches with a basic
HTML dashboard — no CLI, no SSH, no SNMP.

**Tested with firmware 2.0.0.3.** Other firmware versions may have different
API behaviour, especially write endpoints.

**Full read-write switch management** matching the official web UI: system info,
port status/statistics, MAC tables (dynamic + static, with search/filter), VLANs
(per-port PVID/frame type, tagged-VLAN database, VLAN port map), STP, loop
protection, IGMP snooping + querier + static router ports, storm control,
port mirroring, trunk/LACP, EEE, network settings, device description, admin
password, and config backup/restore. SFP+ ports (9-10) supported via
`apply_ext_port_setting.json`. Use `--dry-run` to preview changes, or `--mock`
for local offline testing. A TUI dashboard (`monitor`) provides live port
traffic, MAC tables, and an editable config tree.

---

## Quick start

```bash
# Generate a config file template and edit it
sks3200 config-init > ~/.config/sks3200/config.toml
# Then edit ~/.config/sks3200/config.toml with your switch credentials

# Once configured, query all switches at once
sks3200 show status

# Port status
sks3200 show ports

# Traffic statistics (live refresh with rates)
sks3200 show statistics --watch --interval 5

# VLANs: per-port PVID/frame type and the tagged-VLAN database
sks3200 show vlan
sks3200 show tag-vlan

# Live TUI Dashboard (monitoring with dark/light theme, sparklines, config editor)
sks3200 monitor --interval 10

# MAC address table
sks3200 show mac

# Everything at once
sks3200 show all

# JSON output for scripting
sks3200 -j show status | jq '.temperature'
```

## Example output

All commands produce colour-coded, aligned tables with live data.

### `sks3200 show status`

```
═══ desk (192.168.100.7) ═══
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 SKS3200-8E2X  SKS3200-8E2X
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
  Firmware:           2.0.0.3
  Hardware:           A0
  MAC Address:        AA:BB:CC:DD:EE:FF
  IP Address:         192.168.100.7
  Temperature:        52°C
  Netmask:            255.255.255.0
  Gateway:            192.168.100.254
  DNS:                8.8.8.8
  DHCP:               Static
```

### `sks3200 show ports`

```
═══ desk (192.168.100.7) ═══
 PORT SETTINGS  Mode: PORT_MODE_8_PLUS_2  Active: 6/10
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Port    Status     Actual Speed         Config               Flow Ctrl    EEE
──────────────────────────────────────────────────────────────────────────────────────────
 Port 1  Enabled    Link Down            Auto                 On           Inactive
 Port 2  Enabled    2500MbpsFull         Auto                 On           Inactive
 Port 3  Enabled    100MbpsFull          Auto                 Off          Inactive
 Port 4  Enabled    1000MbpsFull         Auto                 On           Inactive
 Port 5  Enabled    Link Down            Auto                 On           Inactive
 Port 6  Enabled    1000MbpsFull         Auto                 On           Active
 Port 7  Enabled    100MbpsFull          Auto                 On           Inactive
 Port 8  Enabled    2500MbpsFull         Auto                 On           Active
 Port 9  Enabled    Link Down            Auto                 Off          N/A
 Port 10 Enabled    Link Down            Auto                 Off          N/A
```

### `sks3200 show statistics`

```
═══ desk (192.168.100.7) ═══
 PORT STATISTICS
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Port    Status           Tx Good          Tx Bad           Rx Good          Rx Bad
────────────────────────────────────────────────────────────────────────────────────────────────────
 Port 1  Link Down        0                0                0                0
 Port 2  2500MbpsFull     80.4M            0                25.2M            5
 Port 3  100MbpsFull      4.2M             0                737.5K           0
 Port 4  1000MbpsFull     143.8M           0                9.9M             0
 Port 5  Link Down        0                0                0                0
 Port 6  1000MbpsFull     3.7M             0                86.2K            11.8K
 Port 7  100MbpsFull      4.0M             0                1.2M             0
 Port 8  2500MbpsFull     54.5M            0                221.4M           0
 Port 9  Link Down        0                0                0                0
 Port 10 Link Down        0                0                0                0
```

Add `--watch` (with optional `-i, --interval <sec>`) for a live-updating view with real-time per-second packet rate deltas (`Tx/s`, `Rx/s`). The interval defaults to 5 s and is clamped to a minimum of 3 s: faster polling has frozen the switch's embedded web server on real hardware.

### `sks3200 show mac`

```
═══ desk (192.168.100.7) ═══
 DYNAMIC MAC TABLE  37 entries
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 #   MAC Address            VLAN   Port   Age
──────────────────────────────────────────────────────────────────────────────────────────
 1   00:1A:2B:3C:4D:01      1      8      225   s
 2   00:1A:2B:3C:4D:02      1      6      300   s
 3   00:1A:2B:3C:4D:03      1      8      300   s
 4   00:1A:2B:3C:4D:04      1      8      188   s
 5   00:1A:2B:3C:4D:05      1      2      300   s
 6   00:1A:2B:3C:4D:06      1      8      281   s
 ...
 37  AA:BB:CC:DD:EE:FF      1      0      225   s     ← the switch itself
```

### `sks3200 show vlan`

```
═══ desk (192.168.100.7) ═══
 PORT VLAN CONFIGURATION
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Port    PVID     Frame Type
──────────────────────────────────────────────────
 Port 1  1        All
 Port 2  1        All
 Port 3  1        All
 Port 4  1        All
 Port 5  1        All
 Port 6  1        All
 Port 7  1        All
 Port 8  1        All
 Port 9  1        All
 Port 10 1        All
```

### `sks3200 show tag-vlan`

Shows the tagged-VLAN database (`GET /tag_vlan.json`). Each entry lists
which ports carry the VLAN tagged (trunk) vs untagged (access).

```
═══ desk (192.168.100.7) ═══
 TAGGED VLAN DATABASE
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 VLAN     VID      Tagged Ports     Untagged Ports
──────────────────────────────────────────────────
 VLAN_1   1        -                1,2,3,4,5,6,7,8,9,10
 VLAN_20  20       2,7,8            6

 VLAN_Num: 2
```

### `sks3200 set tag-vlan`

Create/update a tagged-VLAN database entry (`POST /tag_vlan.json`).

```bash
# VLAN 20 tagged on trunk ports 2,7,8; untagged (access) on port 6
sks3200 -s desk set tag-vlan 20 --tagged 2,7,8 --untagged 6

# Delete VLAN 20 from the database
sks3200 -s desk set tag-vlan 20 --delete

# Persist to startup config
sks3200 -s desk save
```

> ⚠️ `tag_vlan.json` field names are assumed from firmware naming conventions
> and not yet confirmed against a live capture — verify with
> `curl http://<switch>/tag_vlan.json` or the web UI before using `--live`.
> In the TUI, these appear as editable `── VLAN <vid> ──` sections at the
> bottom of the Config pane (Enter to edit, `a` to apply, `s` to save).

### `sks3200 show stp`

```
═══ desk (192.168.100.7) ═══
 SPANNING TREE  Mode: RSTP  (Disabled)
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Port    Status       Edge     Path
────────────────────────────────────────────────────────────
 Port 1  Disabled     No       ─
 Port 2  Disabled     No       ─
 Port 3  Disabled     No       ─
 Port 4  Disabled     No       ─
 Port 5  Disabled     No       ─
 Port 6  Disabled     No       ─
 Port 7  Disabled     No       ─
 Port 8  Disabled     No       ─
 Port 9  Disabled     No       ─
 Port 10 Disabled     No       ─
```

### `sks3200 show all`

Runs all supported commands in sequence and prints every section — useful for a
quick full inventory of a switch. Output combines `status`, `ports`,
`statistics`, `mac`, `vlan`, `network`, `loop`, and `stp` sections.

### TUI dashboard (`sks3200 monitor`)

A ratatui-based real-time dashboard with auto-refresh.

```
┌─────────── Header ─────────────────────────────────────────────────────┐
│ SKS3200-8E2X @ 192.168.100.7  FW: 2.0.0.3  HW: A0  52°C  Up: 4/10    │
├─────────────── Ports (4 up) ────────────┬─────── MAC Table (37) ───────┤
│ Port Status Speed  Tx/s    Rx/s  TxErr  │ MAC Address         VLAN Port│
│ P1   Up     2.5G  123.4K  45.6K    0   │ AA:BB:CC:DD:EE:01    1    2 │
│ P2   Up     1G      890   1.2K    12   │ AA:BB:CC:DD:EE:02    1    8 │
│ ...                                    │ ...                         │
│ P8   Up     2.5G   54.5M 221.4M     0   │ AA:BB:CC:DD:EE:FF    1    0 │
│ Σ            123.4M   46.8M     12     │ churn: 3                     │
├─── Sparklines ─────────────────────────┴──────────────────────────────┤
│ P1  123.4K/ 45.6K  ▁▂▃▅▇█▆▄▂▁▁▂▃▄▅▆▇█▇▆▅▄▃▂▁                         │
│ P2    890/  1.2K   ▁▁▂▃▄▅▆▇█▇▆▅▄▃▂▂▁▁▂▃▄▅▆▇█                         │
│ P4  143.8M/  9.9M  ▁▂▂▃▃▄▅▅▆▇█▇▆▆▅▄▃▂▁▁▂▂▃▄▅▆▇██                     │
├──────────────── Footer ────────────────────────────────────────────────┤
│ [q] Quit  [r] Refresh  [+/-] 3s  [←→] main  Pane: Ports  Last: 08:34 │
└────────────────────────────────────────────────────────────────────────┘
```

The port table now includes **error rate** columns (TxErr/s, RxErr/s) with
colour-coded **error ratio** (Err%): green <0.1%, yellow 0.1–1%, red >1%.
The aggregate **Σ row** sums throughput across all ports.

**Sparklines** show 60-point traffic history per active port (bar-chart trend
over 10 minutes at the default 10 s refresh, 3 minutes at the 3 s minimum).

**MAC churn** (title counter) tracks how many entries appeared or disappeared
between refreshes. The header shows the **active port count** (Up: N/10).

Run it:
```bash
sks3200 -s 192.168.100.7 monitor
```

Keys: `q` to quit, `r` to refresh now, `t` to toggle the dark/light theme,
`Tab` to cycle panes (Ports → MAC → Config), `[`/`]` to switch between
configured switches (in Ports/MAC panes `←`/`→` also switch), `+`/`-` to
adjust the refresh rate (3–60 s, default 10 s), `↑`/`↓` to move line by line,
`m` in the Ports split view toggles the right-hand mini-pane between the
dynamic and static MAC tables (the full MAC pane always shows both side by
side), `Enter` to expand/collapse a section or port row or edit a leaf field
in the Config pane.

Config pane: a pure tree. Section headers collapse with `Enter` (▼/▶).
Everything port-related lives under one **── Ports ──** node: each port is a
single row (`P3 ▸`) with an inline summary (Status · Speed · Flow · PVID ·
Frame); `Enter` on a port row expands it into its sub-fields, indented
beneath the row: editable Status / Speed / Flow / PVID / Frame, the four
storm-control rates, and trunk type / group / priority / LACP timeout, plus
read-only live state (negotiated link speed, EEE, SFP+ Combo/ExtPhy on ports
9/10) and the raw packet counters (Tx/Rx good/bad from `port_statistics.json`). The STP section has global State and
Mode plus one expandable row per port (`P3 ▸` → Edge / Cost / Status, with
Status read-only). The Loop Protection section also shows a read-only
**Violations** line (which ports loop-detected), and the Management section
offers clear statistics / clear MAC / save / factory reset / reboot (the
last two need typing `yes`). `/` opens a text filter;
`a` applies, `s` saves to startup config, `b` backs the full config up to a
timestamped JSON file in the current directory, `R` restores from a file
(type the path, `Enter` to apply).

The theme paints its own background, so text stays readable whatever your
terminal's colour scheme. The initial theme follows `COLORFGBG` where the
terminal sets it, and defaults to dark otherwise.

**Gentle polling.** The switch's embedded web server is fragile, so the
dashboard keeps its request load low:

- Port statistics are fetched every refresh; system info and port settings
  every 60 s; the dynamic MAC table (a full hardware table dump on the switch)
  at most every 30 s; Config pane data only while that pane is open.
- One keep-alive HTTP connection is reused across refreshes.
- Pane and switch changes refresh at most once a second, so holding a key
  cannot flood the switch.
- If a request times out or cannot connect, the rest of that refresh is
  skipped. After two refreshes in which the switch did not answer at all, the
  dashboard sends a single probe request per refresh until it responds.

## Commands

### Read Commands (`show`)

| Command | Description |
|---|---|
| `show status` | System information (temperature, IP, MAC, firmware) |
| `show ports` | Port status and settings |
| `show statistics` | Port traffic statistics (add `--watch` for live refresh) |
| `show mac` | Dynamic MAC address table (`--vlan <id>` / `--search <mac>` to filter) |
| `show static-mac` | Static MAC address table |
| `show vlan-ports` | Ports in a VLAN (`--vlan <id>`, uses update_port_id_list.json) |
| `show trunk` | Link aggregation / trunk status |
| `show vlan` | VLAN configuration |
| `show tag-vlan` | Tagged VLAN database (tag_vlan.json) |
| `show stp` | Spanning Tree Protocol status |
| `show loop` | Loop protection status |
| `show igmp` | IGMP snooping configuration |
| `show storm` | Storm control configuration |
| `show mirror` | Port mirror configuration |
| `show network` | Network settings (IP, gateway, DNS) |
| `show igmp-querier` | IGMP querier entries |
| `show igmp-router` | IGMP static router ports |
| `show eee` | EEE per-port config |
| `show vlan-list` | VLAN ID list |
| `show all` | Show all information at once |

### Write Commands (`set`)

| Command | Description |
|---|---|
| `set port` | Configure port (status, speed, flow control). Ports 9-10 (SFP+) auto-route to `apply_ext_port_setting.json` |
| `set description` | Set device description |
| `set vlan` | Configure VLAN per-port (PVID, frame type) |
| `set tag-vlan` | Create/update/delete tagged VLAN database entry (tag_vlan.json) |
| `set igmp` | Configure IGMP snooping |
| `set network` | Update IPv4 network settings |
| `set storm` | Configure storm control rates |
| `set stp` | `--action enable\|disable`, `--mode stp\|rstp`, or per-port `--port N --edge on|off` / `--port N --cost <u32>` |
| `set mirror` | Configure port mirroring |
| `set trunk` | Configure trunk/LACP per-port (`--trunk-type`, `--group`, `--priority`, `--lacp-timeout`, `--system-priority`) |
| `set loop-protection` | Configure loop protection |
| `set igmp-querier` | Add/delete IGMP querier (`--vlan`, `--version`, `--query-ip`, `--delete`) |
| `set igmp-router` | Add/delete static router port (`--vlan`, `--port`, `--delete`) |
| `set eee` | Toggle EEE on a port (`<port> --state on\|off`) |
| `set password` | Change admin password |
| `set static-mac` | Add/delete/clear static MAC entries |

### Management Commands

| Command | Description |
|---|---|
| `clear statistics` | Clear port statistics counters |
| `clear mac` | Clear dynamic MAC address table |
| `save` | Save running config to startup |
| `backup` | Backup configuration to JSON file |
| `restore` | Restore configuration from backup |
| `reboot` | Reboot the switch (requires `--yes --apply`) |
| `factory-reset` | Factory reset (requires `--yes --apply`) |
| `monitor` | TUI dashboard (live monitoring) |
| `config-init` | Generate a sample config file template |
| `help` | Print help for a given subcommand |

## Write Commands — Safety Model

Write commands (`set`, `clear`, `save`, `restore`) apply to the real switch
by default. Use flags to control behaviour:

```bash
# Real switch (default): applies the change
sks3200 set port 1 --speed 1000 --flow off

# Dry run: shows what would be sent without applying
sks3200 set port 1 --speed 1000 --flow off --dry-run

# Mock mode: safe sandbox, no real switch affected
sks3200 --mock set port 1 --speed 1000 --flow off
```

Destructive commands (`reboot`, `factory-reset`, `restore`) require `--yes`
to confirm on a real switch:

```bash
sks3200 reboot --yes
sks3200 factory-reset --yes
```

## Options

| Flag | Env | Default | Description |
|---|---|---|---|
| `-s, --switch` | `SKS3200_HOST` | — (all configured) | Switch names/IPs (comma-separated) |
| `-c, --config` | — | `~/.config/sks3200/config.toml` | Path to config file |
| `-u, --user` | `SKS3200_USER` | `admin` | Login username |
| `-p, --password` | `SKS3200_PASSWORD` | — | Login password |
| `-j, --json` | — | — | Output raw JSON |

## Multi-switch

Configure multiple switches in `~/.config/sks3200/config.toml` (generate a
template with `sks3200 config-init`). Commands query all configured switches
by default, with a `═══ name (host) ═══` header between them.

```toml
[[switch]]
name = "main"
host = "192.168.100.7"
password = "changeme"

[[switch]]
name = "secondary"
host = "192.168.100.8"
password = "changeme"
```

Target specific switches with `-s`:

```bash
sks3200 -s desk status
sks3200 -s secondary ports
sks3200 -s 192.168.100.7 -- all   # ad-hoc (not in config)
```

## Installation

**From source:**
```bash
cargo install --path .
```

**From source with TUI dashboard:**
```bash
cargo install --features tui --path .
```

**Via Homebrew (macOS / Linux):**
```bash
brew install planetf1/tap/sks3200
```

**Via installer script (any platform):**
```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/planetf1/sks32kmon/releases/latest/download/sks3200-installer.sh | sh
```

> Binaries are published for Apple Silicon, Intel Mac, ARM64 Linux, and x86_64
> Linux on the [GitHub Releases page](https://github.com/planetf1/sks32kmon/releases).

## Security

- Credentials are transmitted as MD5 hashes (plaintext-equivalent on the wire).
- Session cookies use `http-only` over plain HTTP.
- **Do not expose the switch web UI to WAN** — run on a management VLAN.

## Limitations & Known Issues

### Not yet implemented

| Feature | Reason |
|---|---|
| **Firmware upgrade** | Requires binary upload (`POST /firmware/upgrade`). Not safe to mock — needs real hardware testing. |
| **System time config** | The `GET /systemtime_settings.json` response format has not been captured from the switch. |
| **SNMP proxy** | Planned for future release — requires SNMP agent implementation. |

### Known bugs / quirks

| Issue | Impact | Mitigation |
|---|---|---|
| **`set eee` unsupported on FW 2.0.0.3** | The EEE page is removed from the web UI (nav entry commented out; `/eee.html` returns 400) and `POST /eee_config.json` rejects every known body shape ("Missing port enable array" / "Invalid request body data"). `show eee` still reports the negotiated state. The CLI refuses live EEE writes with a clear error. | None available via API on this firmware; EEE "Active" just means both link partners negotiated EEE. |
| **`apply_user_port_setting.json` write format** | **Fixed (verified live 2026-12-15):** electrical ports 1-8 take the flat UI body `{"port_sts":"Enable","port_spd_duplex":"2500Mbps Full","flow_ctrl":"On","port_num":1,"port_list":["1"]}` — scalar fields, values "Enable"/"Disable" and "NNNMbps Full" (with a space). The old per-port `Port_N` object shape returned HTTP 200 but was silently ignored. SFP+ ports 9-10 use the array form of the same fields via `apply_ext_port_setting.json`. | `set port` now sends the flat format; mock updated. |
| **IGMP querier/router, static MAC, and password endpoints** | Wire formats captured from the official web UI HTML forms (FW 2.0.0.3, 2026-12-14) but not yet exercised live. | Test with `--mock` first, then `--dry-run`, then one `--live` write on a non-critical setting. |

Fixed in 0.1.21: `set mirror` now posts the **confirmed** flat wire format (`Ingress_Status`/`Egress_Status`/`mirrored_port_selection[]`/`mirroring_port_selection`) — the old per-port `Port_N` body was the GET response shape and would be rejected. `set trunk` now sends all 10 port entries (preserving existing values), reads `system_priority` from live config instead of hardcoding 32768, and omits the read-only `state` field from the POST body. Added `--system-priority` flag to `set trunk`.

Fixed in 0.1.23 (verified live on FW 2.0.0.3, 2026-12-15): `set port` on electrical ports 1-8 now posts the **confirmed flat wire format** to `apply_user_port_setting.json` (`port_sts`/`port_spd_duplex`/`flow_ctrl`/`port_num`/`port_list`, with UI spellings `Enable`/`Disable` and `2500Mbps Full` — note the space). The previous per-port `Port_N` object body was accepted with HTTP 200 but silently ignored on real hardware, so port writes never took effect outside mocks. SFP+ ports 9-10 normalize GET values to write-side spellings. TUI port edits use the flat request too. `set eee` now refuses live writes with a clear error: FW 2.0.0.3 removed the EEE web page and `POST /eee_config.json` rejects all known body shapes; `show eee` still reports the negotiated state.

New in 0.1.22: `show mac --vlan <id>` / `--search <mac>` (mac_search_dynamic_mac_entries.json), `show vlan-ports --vlan <id>` (update_port_id_list.json), and `show all` now includes static-mac, vlan-list, igmp-querier, igmp-router, and eee sections. `set port 9/10` (SFP+) routes to `apply_ext_port_setting.json`. TUI: IGMP section shows querier/router entry counts, Management section has Change Password and Clear Static MAC actions, EEE per-port is now editable, and editing any field shows a hint of allowable values, and constrained fields (e.g. port status, speed, flow, STP mode, trunk type, VLAN frame type) support ←/→/Tab cycling through the valid options instead of free-typing. Config pane has a scroll indicator, PgUp/PgDn/Home/End navigation, a standalone Storm Control section, and a Tagged VLAN DB section showing all VLANs with summaries.

Fixed in 0.1.20: `set vlan` now posts the **confirmed** `port_vlan.json` batch format (`port_based_vlan_frame_type`/`port_based_vlan_pvid_input`/`port_based_vlan_selection`, string values) — the old per-port `Port_<n>` body was rejected with HTTP 400; verified live. Restore applies VLANs per port.\n\nFixed in 0.1.19: `set tag-vlan` now posts the **confirmed** write format (`deletedVlans`/`updatedVlans` wrapper, string `vlan_id`, 1-based `port_states` with leading 0) — verified live against the switch; the earlier inferred body was rejected with HTTP 400.\n\nFixed in 0.1.18: `tag_vlan.json` now parses the real captured format (SSE `data:` lines with `vlan_id`/`port_states`/`port_pvids` — the old assumed `VLAN_Num`/`TaggedPorts` shape never matched real hardware, so `show tag-vlan` errored on live switches). Writes use the captured field names; `port_states` 2 = tagged is still inferred — confirm once against the web UI.\n\nFixed in 0.1.17: full display coverage of port data — the TUI port rows now
expose read-only link speed, EEE, SFP+ extras (ports 9/10) and all packet
counters, and trunk priority / LACP timeout are shown and editable
(`set trunk --priority/--lacp-timeout`; wire keys fixed to
`portPriorityId_<n>`/`lacpTimeoutId_<n>`). The MAC pane now shows the dynamic
and static tables side by side, so it no longer just duplicates the Ports
split view (`m` toggles the mini-pane there).

Fixed in 0.1.16: per-port STP settings are now editable — `set stp --port N
--edge on|off` / `--cost <u32>` / `--mode stp|rstp` in the CLI, and expandable
per-port Edge/Cost/Status rows in the TUI STP section.

Fixed in 0.1.15: the TUI now covers the remaining CLI surface — static MAC
table (`m` in the MAC pane), loop-violation status (read-only line in Loop
Protection), reboot (Management, `yes` confirm), and backup/restore
(`b` writes a timestamped JSON snapshot, `R` restores from a file).

Fixed in 0.1.14: a text filter that matches a port's sub-field (e.g. `storm`)
now keeps the parent port row visible, so matches always have their context.

Fixed in 0.1.13 (no longer listed above): the Config pane is now a pure tree —
ports render as single expandable rows under one `── Ports ──` node (no more
mixed table/column navigation; `↑`/`↓` move line-by-line, `Enter` expands a
section or port row, or edits a leaf field, `←`/`→` are free for future use).

Fixed in 0.1.10/0.1.11 (no longer listed above): TUI loop-protection now reads
real values; `show all` includes trunk/IGMP/storm/mirror; `set network` has an
independent `--auto-dns` flag; TUI mirror editor exposes source ingress/egress
and preserves existing config; trunk writes use per-port JSON keys
(`portTypeId_<n>` / `Port_<n>_grpInd`) instead of a hardcoded `_1` suffix —
verify once against real hardware before `--live`.

## Architecture

See [docs/DESIGN.md](docs/DESIGN.md) for the full design document, API
reference, and data model documentation.

## License

Apache 2.0
