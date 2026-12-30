# Smart-home control: scout report

This report scouts how GrokHub could control smart-home devices. It is research only. It changes no product code.

- Checkout: branch `claude/smart-home-scout`, HEAD `6f5cf4ea6275caaf933089bde49e5230095f3bc7`. Base branch: `beta`. This HEAD was the tip of `origin/beta` when the work started.
- Date of every web read: 2026-12-05, unless a row gives another date.
- Repo line numbers are from that HEAD.
- Access limits in this session: `gh api` returned 403 for third-party repos. `openthread.io`, `home-assistant.io`, `developers.google.com`, `developers.home.google.com` and `docs.docker.com` did not resolve through plain fetch. Those pages were read through Firecrawl or from raw source on GitHub. Each source row says which.
- Nothing was run on real hardware. No device was commissioned. No live LAN or mDNS capture was made.

## 1. Summary

The recommended stack, in order of build:

- **Fix today's safety gap first.** `home_call_service` runs `lock.unlock`, garage `cover.open_cover` and `alarm_control_panel.alarm_disarm` with no prompt, in every mode. Add a `PhysicalAccess` hard class for unlocking a lock, opening a garage door or gate, and disarming a security system. It asks the user first, even in Always Allow, and refuses when nobody is at the app, hub mode included. Locking, closing and arming run freely. Everything else runs with no prompt and keeps undo.
- **Matter controller: matter.js 0.18.x in a small TypeScript sidecar.** The Rust core drives it over stdio JSON-RPC. It is the only maintained, production-proven Matter controller with a path on Windows, macOS and Linux. Watch `rs-matter` as the native replacement.
- **Join, do not replace.** The default flow is Matter multi-admin: the user makes a pairing code in Apple Home or Google Home, and GrokHub joins on its own fabric over IP. BLE commissioning of factory-new devices comes later.
- **Zero setup by default.** A passive mDNS browse (`mdns-sd` crate) finds Matter fabrics (`_matter._tcp`), commissionable devices (`_matterc._udp`) and Thread border routers (`_meshcop._udp`). Nothing asks for an account, a fee or an admin prompt.
- **Thread through existing border routers.** Apple, Google and OpenThread border routers already route Thread devices onto the LAN. GrokHub ships a reachability doctor, not its own border router, in v1. An own OTBR is a Linux opt-in later, macOS after that, and not on Windows.
- **HomeKit through Matter.** A HAP controller for old non-Matter accessories is optional and behind a flag, because HAP pairing is exclusive.
- **Google Home through Matter.** Google's Home APIs are Android and iOS only. The Nest SDM REST API is an optional bring-your-own-project add-on at most.
- **Hub mode is opt-in** and runs as the existing login service. It shows a plain notice that hub mode needs the PC on.

## 2. Matter controller

### Candidates compared

| | matter.js | rs-matter | python-matter-server | connectedhomeip (CHIP SDK, `chip-tool`) |
|---|---|---|---|---|
| License | Apache-2.0 [1] | Apache-2.0 [2] | Apache-2.0 [3] | Apache-2.0 [4] |
| Latest release | `@matter/main` 0.18.1, 2026-11-25 [5] | 0.5.1, 2026-11-29 [6] | 8.1.2, 2025-12-15. Final release. Repo archived 2026-06-23; the old URL now redirects to `matter-js/python-matter-server` [7][8] | v1.6.1.0, published 2026-09-25 (tag commit 2026-09-24) [9] |
| Maturity | Production. Home Assistant's CSA-certified `matter-server` 1.6.1 (2026-11-25) runs on it. The library itself is not certified [10][11][12] | "Relatively feature complete". The API "is not stable". Working toward certification. Tested mainly as a device [13] | Dead end. The README says to migrate to the new server [8] | Reference implementation. Most complete. Large C++ tree |
| Controller (commissioner) | Yes, full: `CommissioningController`, PASE and CASE. The shell has `commission pair --pairing-code` [14] | Building blocks only. `rs-matter-onboard` runs the on-wire flow. The caller owns the CA, fabric install, node IDs and all persistence [15] | Yes, a WebSocket server over the CHIP SDK | Yes. `chip-tool` is the reference CLI commissioner [16] |
| Multi-admin join with a shared code | Yes. This is the flow Home Assistant ships, on a matter.js server [17] | Possible in principle. No documented or tested flow. Not verified | Yes, but archived | Yes. `chip-tool pairing code <node_id> <code>` [16] |
| BLE commissioning, Linux | Yes, through `@stoprocent/noble` (HCI or BlueZ D-Bus) [18][19] | Yes, GATT Central over BlueZ (`zbus` or `bluer`) [15] | Yes, BlueZ | Yes, BlueZ in experimental mode [20] |
| BLE commissioning, Windows | In the library, through noble's WinRT binding [21]. `matterjs-server` does not support Windows [18]. Not verified end to end | In code, WinRT GATT Central (`win32.rs`). Not verified end to end | No Windows wheel | No. `chip-tool` builds on Linux and macOS only [16] |
| BLE commissioning, macOS | Yes, through noble. Needs Apple's "Bluetooth Central Matter Client Developer Mode" profile [22] | No CoreBluetooth backend in 0.5.1 | Yes, with the same profile caveat (inferred) | Yes, CoreBluetooth (profile caveat likely, not verified) |
| Shipping in a Rust core plus Tauri app | Sidecar binary (Node SEA or Bun). Node 24.23.0 for linux-x64 is 127 MB on disk. Compressed downloads: 32 MB Linux, 38 MB Windows, 53 MB macOS arm64 [23]. Unbundled `node_modules` for `@matter/main` is 153 MB (measured). Bundled size not measured. noble needs a prebuilt native addon per OS | Native crate. No runtime. Desktop binary size not measured | Python sidecar plus CHIP wheel. Wheels for macOS 14 arm64 and manylinux only [24] | C++ sidecar built per OS with GN and ninja. No Windows |
| Fabric credential storage | Pluggable key-value `Storage`. Drivers `file` (default) and `sqlite`. No encryption at rest found (not verified) [14][1] | Caller-owned, `DirKvBlobStore` in examples [13] | `chip.json` plus one JSON per fabric [25] | `/tmp/chip_tool_config.ini` by default [16] |

### Recommendation: matter.js in a sidecar

Pick matter.js 0.18.x. Build a small TypeScript program on `@matter/main` (and `@matter/nodejs-ble` later). Ship it as one binary per OS and arch. The Rust core talks to it over stdio JSON-RPC.

Reasons:

1. It is the only candidate that is both a proven controller and maintained today. Home Assistant moved its certified server onto it, and the Python server is archived.
2. Multi-admin join with an Apple or Google pairing code is the flow Home Assistant already ships. GrokHub follows a tested path.
3. It is the only library with BLE bindings for all three OSes. The CHIP SDK and python-matter-server have no Windows. rs-matter has no macOS BLE.
4. Storage is pluggable, so GrokHub can keep fabric data in its own app data folder and seal it.

Costs to accept:

- About 127 MB of Node runtime on disk, or a Bun binary of unmeasured size.
- A native noble addon per OS and arch, once BLE lands.
- A second process to supervise.
- `matterjs-server` declares Windows unsupported. GrokHub must test Windows itself.

Rule out python-matter-server (archived) and `chip-tool` (no Windows, heavy C++ build). Spike rs-matter again when it ships a ready controller layer and a CoreBluetooth backend.

The repo has no Tauri `externalBin` today. It ships extra binaries as plain bundle files, such as `nyx-hub` and `fps-probe` in `src-tauri/tauri.conf.json`. A downloaded, pinned runtime already exists in `crates/nyx-core/src/runtime_download.rs` (SHA-256, resumable) and is spawned by `crates/nyx-agent/src/route/local_sidecar.rs`. The Matter sidecar should follow one of those two patterns.

### Multi-admin mechanics

- **Apple Home:** accessory settings, then "Turn On Pairing Mode", then a setup code. Apple's support page confirms that Matter accessories can be added from "any app that supports the Matter smart home standard" [26]. The exact UI path comes from a developer forum excerpt [27], not a primary Apple page. Not verified.
- **Google Home:** device settings, then **Linked Matter apps & services**, then **Link apps & services**, then **Use pairing code** or **Share with QR code** [28].
- Both flows open an Enhanced Commissioning Window with a fresh passcode. The new controller runs PASE, then adds its own NOC on its own fabric. The Apple or Google fabric is untouched. The device advertises `_matterc._udp` with `CM=2` during the window [29]. This runs over IP. BLE is not needed.
- Google notes that "only one platform can actively control the device at a given moment" [28]. That is command contention, not exclusive pairing.
- **Fabric limit.** Matter requires at least 5 fabrics per device [30]. A device shared with Apple, Google, Alexa and Home Assistant may have no free slot. GrokHub must show a clear error when AddNOC fails for that reason.
- **One controller per fabric.** Never run two processes on the same fabric data. `matterjs-server` warns they would "send conflicting requests" [25].
- **Attestation.** Commissioning needs CSA DCL data or bundled PAA files. matter.js ships `@matter/dcl-data` [10].

## 3. Discovery and defaults

### mDNS and DNS-SD

GrokHub's Rust core browses three service types. It only listens. It does not publish.

| Service | Who advertises | What GrokHub reads |
|---|---|---|
| `_matterc._udp` | Commissionable devices: factory-new, or with an open multi-admin window | Subtypes `_L`, `_S`, `_V`, `_T`, `_CM`. TXT `D`, `VP`, `CM`, `DT`, `DN` [29][31] |
| `_matter._tcp` | Operational nodes on a fabric | Instance `<CompressedFabricId>-<NodeId>`. Each distinct fabric ID prefix is one fabric on the LAN [31] |
| `_meshcop._udp` | Every Thread border router (the Thread spec requires it) | TXT `nn` network name, `xp` extended PAN ID, `vn` vendor, `mn` model, `omr` prefix, `sb` state [32][33] |

- Use `mdns-sd` 0.22.1 (2026-12-02, Apache-2.0 OR MIT). It is pure Rust, runs on all three OSes, needs no async runtime, and both browses and responds. Its README still calls it "beta software". Subtype browse against `_I` and `_L` was not tested [34].
- Other crates: `zeroconf` 0.18.0 (wraps Bonjour and Avahi), `astro-dnssd` 0.3.11 (Bonjour), `simple-mdns` 0.7.0, `libmdns` 0.10.1 (responder only) [34]. rs-matter's README says "mDNS is still a PITA especially on Windows" [13].
- matter.js does its own mDNS. The Rust browse is for detection and the doctor only, not for commissioning.
- A fabric ID alone does not say "Apple" or "Google". Correlate the SRV host with that host's `_meshcop._udp` `vn` field. This inference was not checked against live hubs.
- Matter needs IPv6 link-local multicast on a flat LAN. mDNS reflectors and multicast filtering break it [18].

### Commissioning flow (default)

1. On first open of the Home view, GrokHub starts the passive browse. It shows what it found: border routers by vendor, fabrics, and Home Assistant if a host is saved.
2. The user picks **Add a device**. GrokHub shows two short paths:
   - **Already in Apple Home or Google Home:** the steps from section 2 to make a pairing code, then a field for the 11-digit code or a QR paste.
   - **New device:** scan or type the QR or manual code. Over IP only in v1. BLE in a later release.
3. GrokHub sends the code to the sidecar. The sidecar finds the device by `_matterc._udp`, runs PASE, checks attestation, installs GrokHub's NOC and finishes with CASE.
4. GrokHub reads the device's endpoints and writes one `Device` row per endpoint to the registry (section 8).
5. If the device is on Thread and no route exists, GrokHub runs the Thread doctor (section 4) and says what to fix.

### Fabric credential storage

The fabric root key, IPK and NOC chain are plain files in every candidate checked. None encrypts at rest (not verified).

- Keep small keys in the OS keychain through `nyx_agent::keyring_blob`, account `matter-fabric-<fabric_id>`. It splits values over 1280 UTF-16 units to fit the Windows Credential Manager limit (`crates/nyx-agent/src/keyring_blob.rs:13-19`).
- Seal larger sidecar state with `harness::at_rest` (`crates/nyx-agent/src/harness/at_rest.rs:301 seal_with`, `:325 open_with`). It uses ChaCha20-Poly1305 with the key in the OS keyring and no plaintext fallback. The module is private to the `nyx-agent` crate, so the Matter store must live in that crate or go through a new crate-level wrapper. Store it under `{config}/home/fabric/*.sealed`.
- The sidecar gets the store through its JSON-RPC storage calls, so its own `file` driver never writes keys to disk in the clear.
- Never use a shared or `/tmp` path. `chip-tool` defaults to one.
- Never store fabric keys in `app.json`.

### Zero required setup

- No account, no fee, no cloud project, no admin prompt for the default path.
- The browse, the code entry and control all run as the user.
- The only prompts the OS may show are the per-app firewall prompt (Windows Defender Firewall, macOS app firewall) for UDP 5353 and 5540, and the Bluetooth permission when BLE lands.
- Everything that needs admin (own OTBR, a system service) is opt-in and named as such.

## 4. Thread

### Reach through existing border routers (v1 default)

A Thread device on a Matter fabric is a plain IPv6 host. Apple (HomePod, Apple TV), Google (Nest Hub) and OpenThread border routers announce the Thread prefix to the LAN with an RFC 4191 Route Information Option (RIO) in their Router Advertisements [35][36]. A PC on the same LAN reaches the device by unicast UDP once it installs that route. Nothing Thread-specific runs on the PC.

| Need | Linux | Windows | macOS |
|---|---|---|---|
| IPv6 on the LAN interface | Yes | Yes | Yes |
| Accept RA | `accept_ra=1`, or `2` if forwarding is on | Default on (assumed) | Default on (assumed) |
| Accept the /64 RIO | `accept_ra_rt_info_max_plen>=64`. Most distributions default to 0 [37][38] | Not verified. Only a secondhand claim | Not verified. Only a secondhand claim |
| Firewall | Allow UDP 5353 and UDP 5540 [37] | Same | Same |

Known failures:

- Linux drops the Thread route because `accept_ra_rt_info_max_plen` is 0 [37].
- An old NAS kernel lacked the sysctl, so an Apple TV's route was ignored [36].
- Several border routers with a stale OMR prefix give "visible but unreachable" devices (`ENETUNREACH`) [39]. A HomePod mini border router can drop the route from time to time [40].
- With IPv6 forwarding on (Docker, VMs, OTBR), Linux needs `accept_ra=2` [41].

**The Thread doctor** lists RIO-learned routes per OS (`ip -6 route`, `route print -6`, `netstat -rn -f inet6`), pings each announced OMR prefix, and on Linux reads `accept_ra` and `accept_ra_rt_info_max_plen` per interface. It suggests the fix. It never changes system settings itself.

### Own OTBR with a USB RCP

The upstream agent is `ot-br-posix`, BSD-3-Clause, with monthly dated tags that are also published as GitHub Releases (12 releases; latest `v2026.12.0`, 2026-12-01) [42]. It talks to a Radio Co-Processor (RCP) over spinel framed in HDLC on a UART or USB CDC-ACM port [43]. Use RCP firmware, not NCP. NCP is Linux-only [44].

| Option | Linux | macOS | Windows |
|---|---|---|---|
| Native `otbr-agent` | Mature. systemd unit, runs as root. Needs `NET_ADMIN`, `/dev/net/tun`, ip6tables and ipset [45][46][47] | New upstream support since 2026-11-02. Homebrew build, system LaunchDaemon, `utun`, `pf` anchor, serial RCP only, REST API (no D-Bus). Three weeks old, not field-proven [44][48] | No native port exists upstream. An old NDIS driver sample is unmaintained [49] |
| Docker | Works with `--network=host --cap-add=NET_ADMIN --device=/dev/net/tun` [43] | Docker Desktop host networking works only at layer 4, so RAs cannot reach the LAN. Does not work [50] | Same as macOS. Does not work [50] |
| WSL2 plus `usbipd-win` | Not needed | Not applicable | The dongle attaches (`usbipd bind` needs admin once) [51]. Whether RAs from mirrored mode reach the LAN is not verified [52]. WSL stops when idle |
| Linux VM with a bridged NIC and USB passthrough | Not needed | Works in principle (UTM). Not tested | Most predictable Windows option. Hyper-V USB passthrough needs usbip too. Not tested |
| A small Linux box (Raspberry Pi) or Home Assistant hardware | Works | Works | Works. Best answer for Windows |

Home Assistant's OTBR app 3.5.0 bundles OTBR `v2026.11.0`, uses host networking, `NET_ADMIN`, `NET_RAW`, `IPC_LOCK` and `/dev/net/tun`, and runs at 460800 baud with flow control [53]. Home Assistant runs OTBR only on Linux [54].

Recommendation:

1. **v1:** no OTBR. Use existing border routers and the doctor.
2. **Linux opt-in:** a helper that installs the upstream systemd unit or the Docker container after one clear privilege prompt.
3. **macOS opt-in, later:** follow the upstream LaunchDaemon path once it has a few months on `main`. Registration through `SMAppService.daemon` was not tested.
4. **Windows:** recommend an existing border router or a Linux box. Do not ship a WSL-based OTBR until LAN RA delivery is proven on real hardware.

### Detecting a plugged-in RCP

| Device | VID:PID | Match on |
|---|---|---|
| Home Assistant SkyConnect or Connect ZBT-1 (EFR32MG21 + CP2102N) | `10C4:EA60` | Product string `*skyconnect v1.0*` or `*home assistant connect zbt-1*` [55] |
| Home Assistant Connect ZBT-2 | `303A:4001`, `303A:831A` | Product string `*zbt-2*` [56] |
| Nordic nRF52840 Dongle with OpenThread RCP | Not verified. `1915:521F` in the DFU bootloader is common. The RCP application ID is unconfirmed | CDC-ACM interface string "RCP" [57] |

`10C4:EA60` is a generic CP210x bridge, and Zigbee firmware reports the same IDs. VID and PID alone cannot tell Thread firmware from Zigbee firmware [58]. Do what Home Assistant does: match the product string, then open the port and send a spinel `RESET` and `PROP_VALUE_GET` for `PROTOCOL_VERSION` and `CAPS`. Accept the dongle only if it answers with spinel and an RCP capability. A healthy start logs `PROTOCOL_VERSION major:4` and `RCP_API_VERSION 11` [43].

### Dongle suggestion

- **First choice: Home Assistant Connect ZBT-2.** It has its own USB IDs and a product string, so detection is reliable. Home Assistant flashes and supports OpenThread RCP firmware for it [56]. Price and stock were not checked.
- **Second choice: Connect ZBT-1 (SkyConnect).** Same firmware path. Its generic CP210x IDs need the spinel probe [55].
- **For developers: Nordic nRF52840 Dongle.** It needs the `USB_trans` RCP build with `-DOT_BOOTLOADER=USB` [59]. Its RCP USB ID is not verified.
- **One radio per protocol.** Home Assistant marks Silicon Labs multiprotocol as deprecated [60]. If GrokHub ever drives Zigbee, it needs a second dongle.
- RCP firmware and host OpenThread must agree on `RCP_API_VERSION`. Bundle one tested firmware per dongle model [43].

## 5. HomeKit

### Matter first

Apple Home shares Matter accessories with other Matter apps [26]. The supported Matter types include lights, locks, outlets, switches, thermostats, blinds and shades, bridges, air conditioners and sensors [26]. For any of those, the user makes a pairing code in Apple Home and GrokHub joins as a second admin (section 2). The user keeps Siri and Apple Home. The user can remove GrokHub per accessory under Settings, General, Matter Accessories [26].

### The native HomeKit framework is not an option

The HomeKit framework runs on iOS, iPadOS, Mac Catalyst, tvOS, visionOS and watchOS. Native macOS is not listed. It needs the `com.apple.developer.homekit` entitlement [61]. A Tauri app on Windows or Linux cannot use it. A Mac build would need a separate signed Mac Catalyst helper. Not recommended.

### Optional HAP pairing for non-Matter accessories

HAP is the older HomeKit Accessory Protocol. A third-party controller can pair with a HAP accessory directly.

Requirements and limits [62]:

- The accessory's 8-digit setup code (format `xxx-xx-xxx` [80]). "There is no way to recover this if you do not have it."
- **Exclusive pairing.** "HomeKit devices can only be paired to a single controller at once." The user must remove the accessory from Apple Home first, and loses Siri and Apple Home for it.
- Some Wi-Fi accessories must be added to Apple Home (to join Wi-Fi), removed, then paired to the new controller.
- Transports: IP (found by `_hap._tcp` mDNS), BLE (slower, battery devices may need a button press), and Thread (joined over BLE first, then needs a border router).
- Crypto: SRP-6a 3072-bit with SHA-512, HKDF-SHA512, ChaCha20-Poly1305, Ed25519 and X25519 [63].
- HAP specification license terms (non-commercial spec versus MFi) were not verified.

Libraries:

| Library | Role | License | Transports | Version and activity |
|---|---|---|---|---|
| `aiohomekit` | Controller, Python | Apache-2.0 | IP, BLE, Thread/CoAP | 4.0.1, 2026-08-14. Mature. No API guarantees [64][65] |
| `hap-rust` (`hap-controller` 3.3.0 and siblings) | Controller, Rust | Apache-2.0 | IP, BLE (feature `ble`). No Thread | First crate 2026-06-12. About 1.4K downloads, 1 star. Young and barely adopted [63] |
| `HAP-python` | Accessory side only | Apache-2.0 | n/a | v5.2.0, 2026-11-07 [66] |

Recommendation: ship HAP only behind a flag, after Matter works. Use `hap-controller` only after a code audit. Show the exclusive-pairing warning on the pairing card.

## 6. Google Home

| Surface | What it is | Fit for a desktop app |
|---|---|---|
| Home APIs (Device and Structure, Automation, Commissioning) | Kotlin for Android and Swift for iOS [67]. OAuth consent and a Permissions API. App registration is "Coming soon" [68] | No. No web, desktop or REST surface was found. That means not found, not a Google statement |
| Cloud-to-cloud (formerly Smart Home Actions) | A device maker connects its cloud so that Google controls its devices [69] | No. Wrong direction. The full overview page was not read |
| Device Access, Smart Device Management (SDM) REST API | Nest thermostats, cameras, doorbells and Nest Hub Max only. One-time US$5 fee per developer account [70]. OAuth through Partner Connections Manager. Access tokens last 1 hour. The refresh token must be used within 6 months [71] | Possible, poor fit. Sandbox: 25 users across 5 structures and 3 projects per developer account. `devices.executeCommand` 10 QPM, `devices.list` 5 QPM, each command 5 QPM per project, user and device; per-device caps across projects are 5 QPM or 100 QPH for thermostats and 30 QPM or 100 QPH for cameras and doorbells [72]. Events need a self-hosted Pub/Sub topic since 2026-11-30 [72] |
| Matter multi-admin from Google Home | **Linked Matter apps & services**, then a pairing code or QR [28] | Yes. Local, no account, no fee, no quota |

Desktop verdict:

- Use Matter multi-admin for every Google Home device that is Matter.
- An open-source app cannot share one SDM project with all users, because of the 25-user sandbox cap. Each user would register a project, pay US$5 and paste a client ID, secret and project ID. Polling at 5 to 10 QPM is too slow for an interactive agent.
- Offer SDM only as a low-priority, bring-your-own-project add-on for Nest thermostats and cameras. Store its tokens in the OS keychain. Whether Nest thermostats are reachable over Matter multi-admin was not verified.
- Skip the Home APIs and Cloud-to-cloud.

## 7. Hub mode

Hub mode lets GrokHub keep running home automations and a Matter controller while the app window is closed. It is off by default. The user turns it on in Settings.

### Auto-detect

When the user opens hub mode, GrokHub runs the passive browse from section 3 and a USB scan. It shows one screen with what it found:

| Found | Meaning | Offer |
|---|---|---|
| One or more `_matter._tcp` fabric prefixes | Another controller already runs this home (Apple, Google, Home Assistant) | Join as a second admin |
| `_matterc._udp` devices with no fabric seen | Factory-new or orphan devices | Become the primary controller for them |
| `_meshcop._udp` border routers | Thread already works on this LAN | Use them. No own OTBR |
| A saved Home Assistant host | Home Assistant is the hub | Keep Home Assistant as the backend. Do not run a second Matter controller on the same devices |
| An RCP dongle that passes the spinel probe, and no border router | Thread devices cannot be reached | Offer an own OTBR (Linux only in v1) |

### Become primary controller or join as multi-admin

- **Join as multi-admin (default).** GrokHub adds its own fabric to devices that already live in Apple Home, Google Home or Home Assistant. Those apps keep working. Removing GrokHub later leaves them untouched.
- **Primary controller.** GrokHub commissions factory-new devices onto its own fabric first. The user can then share them to Apple Home or Google Home with GrokHub's own "open pairing window" action (`open-commissioning-window` in Matter terms [16]). Pick this only when no other controller exists, because GrokHub's fabric then holds the only admin. If the PC dies with the fabric keys, the user must factory-reset each device. Keep a sealed export of the fabric store and say so on the card.
- GrokHub never runs two controllers on one fabric (section 2).

### Thread radio and auto-OTBR

"Auto" here means auto-detect and offer, never install in silence. OTBR needs root and changes the firewall and sysctls (section 4).

1. GrokHub detects an RCP by product string and spinel probe.
2. If a border router already exists, GrokHub does nothing and says why: "Thread already works through your Apple TV" (from `vn`).
3. If none exists, on Linux GrokHub offers to install OTBR. One admin prompt installs the upstream systemd unit with the dongle path filled in.
4. On macOS, the same offer comes later, through the upstream LaunchDaemon.
5. On Windows, GrokHub explains that it cannot run a border router and suggests a border router device.
6. To join the Apple or Google Thread network instead of starting a new one, the border router needs that network's credentials. Home Assistant imports them from a phone app [54]. A desktop has no such path. This is an open question (section 9).

### Optional Matter bridge to Google Home and Apple Home

matter.js builds bridges as well as controllers [1]. A GrokHub bridge would expose devices that only GrokHub reaches (Home Assistant entities, HAP accessories) as one Matter bridge with child endpoints. The user adds the bridge to Apple Home or Google Home with a QR code.

- Releasing a Matter product, including a bridge, needs CSA membership and certification [1]. An uncertified bridge may show a warning or be refused in Apple Home or Google Home. Not verified.
- Off by default. The user picks which devices to expose.
- Do not expose locks, garage and gate covers, or alarms by default. Apple Home and Google Home apply their own rules to those, and GrokHub would be the hidden path between them.
- A command that arrives through the bridge from Apple Home or Google Home is the user acting in another app. It is not an agent step, so the gate does not apply. The bridge forwards it to the backend as is.

### Background service per OS

Reuse `src-tauri/src/headless_service.rs`. It already installs a login service that runs `exe --automations`:

| OS | Existing form | Hub mode adds |
|---|---|---|
| Linux | systemd user unit (`headless_service.rs:24 systemd_unit`) | Starts the Matter sidecar. OTBR, if any, is its own system unit |
| macOS | launchd agent in `~/Library/LaunchAgents` (`headless_service.rs:51 launchd_plist`) | Same. OTBR, if any, is a system LaunchDaemon |
| Windows | per-user Run key (`headless_service.rs` `run_value` / `reg_add_args`) | Same. No OTBR |

These are user-level services. They stop at logout. They do not run before login. Whether that is enough for hub mode is an open question.

Show this notice when the user turns hub mode on, and keep it in Settings:

> Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and other apps lose the Matter bridge and the Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own.

Whether GrokHub should keep the PC awake was not studied.

## 8. Agent tools and safety

### The rule

- **Hard class: unlocking a lock, opening a garage door or gate, and disarming a security system.** These ask the user first, even in Always Allow (`PermMode::Always`). When nobody is at the app to answer, they are refused, never run.
- **Run freely: locking, closing and arming.** These secure the home and run with no prompt. Locking, arming and closing a garage door or gate record no undo, because undo would be the hard action. Closing a blind or shade keeps undo.
- **Everything else runs with no prompt and keeps undo:** lights, plugs, switches, levels, color, thermostat, blinds and shades, scenes with no hard member.
- **The rule holds in hub mode.** The same classes apply under the background service (see "The rule holds in hub mode" below).

### Today's gap

The Home Assistant tools exist: `home_list_entities`, `home_get_state`, `home_list_services` and `home_call_service` in `crates/nyx-agent/src/tools/home_assistant.rs`.

- `home_call_service` is in the soft `CONTROL` list (`crates/nyx-agent/src/gate.rs:53-63`).
- Neither `hard_class` (`crates/nyx-agent/src/harness/hard.rs:1622`) nor `name_class` (`hard.rs:1782`) matches it.
- So `lock.unlock`, `lock.open`, garage `cover.open_cover` and `alarm_control_panel.alarm_disarm` run with no prompt in Always, attended Auto and unattended Always runs.
- The only filter is `BLOCKED_DOMAINS` (`crates/nyx-core/src/home_assistant.rs:48`): shell_command, command_line, python_script, pyscript, hassio and rest_command.
- `homeassistant.toggle` forwards to the target domain, so it reaches `cover.toggle` on a garage [73].

### The app has no ask card today

- `gate.rs` header: "A soft step runs when someone is here, in Auto and Always alike; nothing asks."
- `harness/approval.rs` header: "No hard step waits for a person: a rail runs it or refuses it."
- The guard test `no_permission_card_or_plan_approval_is_left_in_the_app` (`src-tauri/src/lead.rs:251`) asserts that `PermissionCard` is gone.

So "asks first, even in Always Allow" is the first hard class that waits for a person. The user decided this rule for physical access on 2026-12-04, as an exception to the "nothing asks" design. The proposal uses the one ask surface that still exists: the tool-internal elicitation card. `connection_add` already uses it for tokens (`crates/nyx-agent/src/self_manage/mod.rs:131`, `crates/nyx-agent/src/mcp/elicit.rs:274 ask_secret`, wrapped by `with_elicit` at `crates/nyx-agent/src/mcp/elicit.rs:70`, called from `crates/nyx-agent/src/run/tool_exec.rs:1627`). It works only when someone is at the app (`elicit.rs:303 attended()`).

### Tool table

Each action has its own tool name, so `hard.rs` can read the class from the name and the registry, with no network call.

| Tool | Args | Gate list | Class | Undo |
|---|---|---|---|---|
| `home_list_devices` | `room?`, `kind?` | READONLY | read | n/a |
| `home_get_state` (exists) | `device` | READONLY | read | n/a |
| `home_set_power` | `device`, `on` | CONTROL | free | Yes, prior on or off |
| `home_set_level` | `device`, `level` 0-100 | CONTROL | free | Yes, prior level or position |
| `home_set_color` | `device`, `rgb?` or `color_temp_k?` | CONTROL | free | Yes, prior color |
| `home_set_temperature` | `device`, `target_c` or `target_f`, `mode?` | CONTROL | free | Yes, prior target and mode |
| `home_lock` | `device` | CONTROL | free (securing) | None offered |
| `home_unlock` | `device` | CONTROL + hard `PhysicalAccess` | **asks first, even in Always**. Refused unattended | None |
| `home_close_cover` | `device` | CONTROL | free (securing) | Blinds yes. Garage, gate and door none |
| `home_open_cover` | `device`, `position?` | CONTROL. Hard `PhysicalAccess` when the kind is garage, gate, door or unknown | Garage, gate, door, unknown: **asks first**. Blind, shade, curtain, awning, shutter, window, damper: free | Blinds yes. Others none |
| `home_arm` | `device`, `mode` (home, away, night, vacation, custom_bypass) | CONTROL | free (securing) | None offered |
| `home_disarm` | `device` | CONTROL + hard `PhysicalAccess` | **asks first, even in Always**. Refused unattended | None |
| `home_run_scene` | `scene` | CONTROL | free, unless a member target is unlocked, disarmed or an open garage, gate or door. Then hard | Yes, snapshot of members |
| `home_call_service` (exists) | `domain`, `service`, data | CONTROL | hard for `lock.unlock`, `lock.open`, `alarm_control_panel.alarm_disarm`, and `cover.open_cover`, `cover.toggle` or `cover.set_cover_position` > 0 on a garage, gate or door. Also `homeassistant.toggle` or `turn_on` on those targets, and any call without a clear `entity_id` scope | Prior state if free |

Home Assistant service names come from `dev` branch source [73][74][75][76][77]. The docs site could not be fetched, so they are not from a tagged release.

For the Matter backend, the same tools map to clusters. Treat every Door Lock command other than lock as hard, so any unlock or unbolt variant fails closed. How Matter marks a window covering as a garage or gate was not verified. Until it is, a Matter cover with an unknown kind counts as exposure.

### Where it plugs in

| Change | File and function |
|---|---|
| New `HardClass::PhysicalAccess` (`as_str` `"physical_access"`) | `crates/nyx-agent/src/harness/hard.rs:18` |
| `home_exposure(name, args)` checked before the `name_class` fallback | `hard.rs:1622 hard_class` |
| Add `PhysicalAccess` to `UNCOVERABLE_CLASSES` (5 entries to 6) | `crates/nyx-agent/src/harness/backup.rs:37` |
| Rail: allow only the named native tools and a fully readable `home_call_service`. Refuse clicks, keys, scripts, other servers' tools (`server__tool`, companion nodes) and shell `curl` to `/api/services/lock/unlock`, with a reason that names the native tool | `crates/nyx-agent/src/harness/rails.rs:63 check` |
| Ask card inside the tool: `ask_choice`, a new sibling of `ask_secret`. Unattended returns an error and makes no call | `crates/nyx-agent/src/mcp/elicit.rs:274`, called from `crates/nyx-agent/src/tools/home_assistant.rs:176 run` |
| Device kind map read by `hard_class` (pure, sync). A missing entry counts as exposure | `RwLock<HashMap<entity_id, DeviceKind>>` beside `HOST` (`crates/nyx-agent/src/tools/home_assistant.rs:30`) |
| `exposes(kind, action)`, the single source of truth | new `crates/nyx-core/src/home_devices.rs` |
| Routines and auto-review refuse `physical_access` outright | `gate.rs:513 class_of`, routine consent and auto-review callers |
| Proactive auto-act never fires on a hard class (keep as is) | `crates/nyx-agent/src/harness/proactive.rs:97 step_class`, `:108 ledger_target` |
| Undo: `ChangeKind::Device` and `DeviceTarget: ChangeTarget`. `put` refuses any snapshot whose replay would unlock, open a garage or disarm | `ChangeKind` at `crates/nyx-agent/src/harness/changes.rs:80`, `ChangeTarget` at `:310`, `record_change` at `:965`, `undo_change` at `:1125` |
| Devices row in the change list | `KINDS` in `src-tauri/src/change_rows.rs:34` |
| Span with `hard: physical_access` and the user's answer | `harness::safety_events::record` (`crates/nyx-agent/src/harness/safety_events.rs:113`), `harness/span.rs:323 redact_args` |

The lock or alarm PIN never comes from the model. Either the card asks for it as a secret field, or the user stores it once in the keychain (account `home-code-<entity_id>`) and the host adds it.

### The rule holds in hub mode

- Hub mode runs as the `--automations` login service. `elicit::attended()` is false there. So `home_unlock`, `home_disarm` and a garage `home_open_cover` are refused, never run.
- A routine cannot pre-consent to an unlock, because routine consent refuses `physical_access`.
- Free actions run in hub mode and record undo rows. The user can undo them from the app later.
- Commands from Apple Home or Google Home through the bridge are not agent steps (section 7).

## 9. Risks and open questions

Decisions for the user:

1. Decided by the user (2026-12-04): unlocking, opening a garage door or gate, and disarming ask first even in Always Allow. This is the first hard class that waits for a person, against the "nothing asks" design in `gate.rs` and `approval.rs`.
2. `script.*` and `automation.trigger` through `home_call_service` can hide an unlock. Refuse them, or treat them as hard?
3. Keep `home_call_service` general once the named tools exist, or shrink it to an allowlist?
4. Where the lock or alarm PIN lives: keychain once, or typed on each card.
5. `lock.open` (unlatch) and `alarm_trigger` (siren) are not named in the rule. The proposal treats `lock.open` as hard and `alarm_trigger` as free.
6. Accept about 127 MB of Node runtime for the Matter sidecar, or wait for rs-matter.
7. Whether hub mode needs a system service that runs before login, and whether it should keep the PC awake.

Technical risks:

- **Windows Matter.** `matterjs-server` does not support Windows. matter.js Windows BLE was not tested. matter.js says BLE commissioning from Windows does not work with its controller [37]. IP commissioning on Windows was not tested either.
- **Thread route on Windows and macOS.** No vendor document says these hosts accept RIO routes by default.
- **Fabric slots.** A device already in four ecosystems may refuse GrokHub.
- **Fabric loss.** As primary controller, losing the sealed store means a factory reset per device.
- **Fabric keys at rest.** No candidate encrypts them. GrokHub must seal them itself.
- **Scene targets.** Whether Home Assistant exposes each scene member's target state over REST was not verified. If not, any scene with a lock, alarm or garage member is hard.
- **Matter garage and gate kinds** were not verified. Fail closed.
- **Bridge certification.** An uncertified bridge may warn or fail in Apple Home and Google Home.
- **Thread credentials.** A desktop OTBR cannot import Apple or Google Thread credentials the way a phone app can. It would start a separate Thread network.
- **macOS OTBR** is three weeks old upstream.
- **WSL2 OTBR** LAN RA delivery is not verified.
- **`hap-controller`** is young and unaudited.

## 10. Proposed build steps

Order: 1 to 5 close the safety gap on the Home Assistant backend before any new backend lands. Each step ends green on its own.

### 1. Add the PhysicalAccess hard class for Home Assistant service calls

- Size: M. Owner: Claude. Depends on: decision 1.
- Acceptance:
  - `home_call_service` for `lock.unlock`, `lock.open`, `alarm_control_panel.alarm_disarm` and garage `cover.open_cover` returns `HardClass::PhysicalAccess`.
  - `PhysicalAccess` is in `UNCOVERABLE_CLASSES`.
  - The rail refuses the class for `server__tool`, shell and click steps.
- Tests:
  - `hard_class("home_call_service", {"domain":"lock","service":"unlock","entity_id":"lock.front"}) == Some(PhysicalAccess)`.
  - `hard_class("home_call_service", {"domain":"light","service":"turn_on","entity_id":"light.kitchen"}) == None`.
  - `hard_class("home_call_service", {"domain":"homeassistant","service":"toggle","entity_id":"cover.garage"}) == Some(PhysicalAccess)` when the map says `Cover(Garage)`.
  - `hard_class("home_call_service", {"domain":"cover","service":"open_cover","entity_id":"cover.living_blind"}) == None` when the map says `Cover(Blind)`.
  - `UNCOVERABLE_CLASSES.len() == 6`.
  - `approval::decide(Step::Tool{name: "pi__home_unlock", ..})` (`crates/nyx-agent/src/harness/approval.rs:196`) is refused, and the reason contains `"home_unlock"`.

### 2. Add the device registry types and the exposes table

- Size: S. Owner: Cursor. Depends on: none.
- Acceptance: `crates/nyx-core/src/home_devices.rs` holds `Device`, `DeviceId`, `DeviceKind`, `CoverKind`, `Backend`, `Action` and `exposes`. A table test pins every pair.
- Tests:
  - `exposes(Cover(Garage), OpenCover{position: None}) == true`.
  - `exposes(Cover(Blind), OpenCover{position: Some(50)}) == false`.
  - `exposes(Cover(Unknown), OpenCover{position: None}) == true`.
  - `exposes(Lock, Lock) == false` and `exposes(Lock, Unlock) == true`.
  - `exposes(Alarm, Arm{mode: Away}) == false` and `exposes(Alarm, Disarm) == true`.
  - `DeviceId::parse("ha:light.kitchen")` gives backend `"ha"` and id `"light.kitchen"`. `DeviceId::parse("light.kitchen")` is an error.

### 3. Add the ask card for hard home steps

- Size: M. Owner: Claude. Depends on: 1, decision 1.
- Acceptance:
  - `elicit::ask_choice` shows a tap card and returns the label the user tapped.
  - Attended: the card shows before any call. Unattended: an error, no card, no call.
  - Same behavior under `PermMode::Auto` and `PermMode::Always`.
  - `lead.rs:251` still passes.
- Tests, with a fake host that records calls:
  - Under Always, attended, answer `"Unlock"`: calls `== ["call:lock.unlock:lock.front"]`.
  - Under Always, attended, answer `"Cancel"`: calls `== []`, and the output contains `"you said no"`.
  - Under Always, unattended: calls `== []`, and no card was emitted.
  - `gate::class_of` for `home_unlock` with `latched_always: true` returns `Class::Refused(r)` with `r` containing `"physical_access"`, so routines and auto-review never run it (the ask lives inside the tool). The same call for `home_lock` returns `Class::Runs`.
  - Routine consent for `home_unlock` returns refused.

### 4. Add the named home tools on the Home Assistant backend

- Size: M. Owner: Claude. Depends on: 1, 2, 3.
- Acceptance:
  - The tools in section 8 exist with `additionalProperties: false` schemas and `defer: true` rows in `defs.rs`.
  - The kind map refreshes on `home_list_devices` and on host registration.
  - `home_unlock`, `home_disarm` and a garage `home_open_cover` take the hard class from the name and the map, never from model args.
- Tests:
  - `hard_class("home_unlock", {"device":"ha:lock.front"}) == Some(PhysicalAccess)`.
  - `hard_class("home_lock", {"device":"ha:lock.front"}) == None`.
  - `hard_class("home_open_cover", {"device":"ha:cover.garage"})` is `Some(PhysicalAccess)` with the map entry `Cover(Garage)`, and also with no map entry.
  - `hard_class("home_open_cover", {"device":"ha:cover.blind"}) == None` with the map entry `Cover(Blind)`.
  - `home_run_scene` on a scene with member `lock.front` targeting `unlocked` is `Some(PhysicalAccess)`.

### 5. Record undo for free device actions

- Size: M. Owner: Claude. Depends on: 4.
- Acceptance:
  - `ChangeKind::Device` writes `devices.jsonl`.
  - Each free tool wraps its call in `record_change`.
  - The Devices row shows in the change list.
  - `put` never replays an unlock, an open garage or a disarm.
- Tests:
  - Set `light.kitchen` from 80 to 20, then `undo_change`: the fake host receives exactly `turn_on brightness_pct=80`.
  - `home_lock` writes no ledger line.
  - `put` with a snapshot `{"entity_id":"lock.front","state":"unlocked"}` returns an error, and the fake host records no call.
  - A call that changes nothing writes no line.

### 6. Add the passive LAN scan

- Size: S. Owner: Cursor. Depends on: none.
- Acceptance: a read-only scan with `mdns-sd` lists Matter fabrics, commissionable devices and Thread border routers. It publishes nothing. It stops after a fixed window.
- Tests, from recorded mDNS packets:
  - A `_matter._tcp` instance `2906C908D115D362-8FC7772401CD0696` gives fabric `"2906C908D115D362"` and node `0x8FC7772401CD0696`.
  - A `_meshcop._udp` record with TXT `vn=Apple Inc.` and `nn=MyHome` gives vendor `"Apple Inc."` and network `"MyHome"`.
  - Two border routers with the same `xp` group into one network.

### 7. Add the Thread reachability doctor

- Size: S. Owner: Cursor. Depends on: 6.
- Acceptance: the doctor reports each border router, whether its OMR prefix has a route, and on Linux the two sysctls. It suggests fixes and changes nothing.
- Tests, from fixed command output:
  - `accept_ra_rt_info_max_plen` `0` gives the finding `"rio_plen_too_small"` with the suggested value `64`.
  - `accept_ra` `1` with forwarding `1` gives `"accept_ra_needs_2"`.
  - A `route print -6` sample with `fd12:3456::/64` via `fe80::1` gives `routed == true` for prefix `fd12:3456::/64`.

### 8. Spike the Matter sidecar

- Size: L. Owner: Claude. Depends on: decision 6.
- Acceptance:
  - A TypeScript program on `@matter/main` 0.18.x, built to one binary per OS.
  - JSON-RPC methods: `commission(code)`, `read(node, endpoint, cluster, attr)`, `invoke(node, endpoint, cluster, command, args)`, `remove(node)`.
  - Commissions a device over IP with a multi-admin code on Linux and macOS. Windows result reported either way.
  - The PR body names the measured binary size per OS.
- Tests:
  - JSON-RPC round trip with a matter.js virtual device: `commission("34970112332")` returns a node ID, then `read(node, 1, "OnOff", "onOff") == false`.
  - A bad code returns error code `"pase_failed"`.

### 9. Seal Matter fabric credentials

- Size: M. Owner: Claude. Depends on: 8.
- Acceptance: the sidecar's storage calls go to the Rust core. Small keys go to the keychain account `matter-fabric-<fabric_id>`. Other state goes to `{config}/home/fabric/*.sealed`. No key bytes land in `app.json`, spans or plain files.
- Tests:
  - After a fake commission, no file under `{config}/home/fabric/` contains the root key bytes.
  - Reading back gives the same bytes.
  - With the keyring key removed, the open fails and nothing falls back to plain text.

### 10. Wire the Matter backend into the home tools

- Size: M. Owner: Claude. Depends on: 4, 8, 9.
- Acceptance: `Backend::Matter` devices work with every tool in section 8. Every Door Lock command other than lock is hard. An unknown cover kind is hard.
- Tests:
  - `home_unlock` on `matter:<fabric>:<node>:1` under Always, attended, answer `"Unlock"`: the fake sidecar receives exactly one `invoke(..., "DoorLock", "UnlockDoor", ...)`.
  - Unattended: the fake sidecar receives no call.
  - `home_set_power` on a Matter plug records one undo line.

### 11. Add the Add a device flow and multi-admin join

- Size: M. Owner: Claude. Depends on: 6, 8.
- Acceptance: the Home view shows what the scan found and the two add paths from section 3. A full fabric gives a plain message that names the cause.
- Tests:
  - An AddNOC failure with the table-full status maps to the message key `"fabric_slots_full"`.
  - The 11-digit code `"3497-011-2332"` normalizes to `"34970112332"`. `"1234"` is refused.

### 12. Add hub mode with the background service

- Size: M. Owner: Claude. Depends on: 6, 8, decision 7.
- Acceptance:
  - Hub mode is off by default.
  - Turning it on shows the notice from section 7, word for word, and installs the existing login service.
  - The detect screen offers join or primary per section 7.
  - Hard home steps are refused under the service.
- Tests:
  - With `attended() == false`, `home_disarm` returns the unattended error, and the fake host records no call.
  - The notice string equals the text in section 7.
  - With one `_matter._tcp` fabric found, the default offer is `"join"`. With none, it is `"primary"`.

### 13. Add the Linux OTBR opt-in

- Size: L. Owner: Claude. Depends on: 7, 12.
- Acceptance: GrokHub detects an RCP by product string and spinel probe. With no border router present, it offers to install the upstream systemd unit after one privilege prompt. With a border router present, it offers nothing.
- Tests:
  - USB `10C4:EA60` with product `"Home Assistant Connect ZBT-1"` is a candidate. `10C4:EA60` with product `"CP2102 USB to UART"` is not.
  - A probe reply with `PROTOCOL_VERSION` major `4` and cap `RCP_API_VERSION` gives `Rcp`. A reply with no spinel framing gives `NotThread`.
  - The generated defaults file contains `spinel+hdlc+uart:///dev/ttyACM0?uart-baudrate=460800`.

### 14. Add the Matter bridge

- Size: L. Owner: Claude. Depends on: 8, 12.
- Acceptance: off by default. The user picks devices. Locks, garage, gate and door covers and alarms are not offered by default. Apple Home or Google Home can add the bridge by QR. Certification status is stated in the PR body.
- Tests:
  - The default exposed set for kinds `[Light, Lock, Cover(Garage), Cover(Blind), Alarm]` is `[Light, Cover(Blind)]`.
  - A bridged `OnOff` write from the fake controller reaches the backend as `call:light.turn_on:light.kitchen`.

### 15. Add the HAP controller behind a flag

- Size: L. Owner: Claude. Depends on: 4, a code audit of `hap-controller`.
- Acceptance: behind a flag. The pairing card says that the accessory leaves Apple Home. The same hard rule applies.
- Tests:
  - The pairing card text contains `"removes it from Apple Home"`.
  - A HAP lock target-state write of `0` (unsecured) is `Some(PhysicalAccess)`.

## 11. Sources

Repo files were read at HEAD `6f5cf4ea6275caaf933089bde49e5230095f3bc7` on 2026-12-05. Web sources were read on 2026-12-05 unless the row says otherwise.

1. matter.js README and LICENSE (main): https://raw.githubusercontent.com/project-chip/matter.js/main/README.md, https://raw.githubusercontent.com/project-chip/matter.js/main/LICENSE
2. rs-matter LICENSE (main): https://raw.githubusercontent.com/project-chip/rs-matter/main/LICENSE
3. python-matter-server LICENSE (main): https://raw.githubusercontent.com/home-assistant-libs/python-matter-server/main/LICENSE
4. connectedhomeip LICENSE (master): https://raw.githubusercontent.com/project-chip/connectedhomeip/master/LICENSE
5. npm `@matter/main`, 0.18.1 and 0.18.2-alpha.0-20261204: https://registry.npmjs.org/@matter/main
6. crates.io rs-matter 0.5.1 and CHANGELOG: https://crates.io/api/v1/crates/rs-matter, https://raw.githubusercontent.com/project-chip/rs-matter/main/CHANGELOG.md
7. PyPI python-matter-server 8.1.2: https://pypi.org/pypi/python-matter-server/json
8. python-matter-server releases and README: https://github.com/home-assistant-libs/python-matter-server/releases, https://raw.githubusercontent.com/home-assistant-libs/python-matter-server/main/README.md
9. connectedhomeip v1.6.1.0 release, page datetime 2026-09-25T12:38:51Z, via Firecrawl 2026-12-05: https://github.com/project-chip/connectedhomeip/releases/tag/v1.6.1.0
10. matterjs-server README (main): https://raw.githubusercontent.com/matter-js/matterjs-server/main/README.md
11. npm `matter-server` 1.6.1: https://registry.npmjs.org/matter-server
12. matter.js README, certification note (main): https://raw.githubusercontent.com/project-chip/matter.js/main/README.md
13. rs-matter README (main): https://raw.githubusercontent.com/project-chip/rs-matter/main/README.md
14. matter.js shell README (main): https://raw.githubusercontent.com/project-chip/matter.js/main/packages/nodejs-shell/README.md
15. rs-matter-onboard 0.5.1 crate: https://static.crates.io/crates/rs-matter-onboard/rs-matter-onboard-0.5.1.crate
16. chip-tool guide (master): https://raw.githubusercontent.com/project-chip/connectedhomeip/master/docs/development_controllers/chip-tool/chip_tool_guide.md
17. Home Assistant Matter docs source, lines 190-253 (`current`): https://raw.githubusercontent.com/home-assistant/home-assistant.io/current/source/_integrations/matter.markdown
18. matterjs-server OS requirements (main): https://raw.githubusercontent.com/matter-js/matterjs-server/main/docs/os_requirements.md
19. matter.js nodejs-ble README (main): https://raw.githubusercontent.com/project-chip/matter.js/main/packages/nodejs-ble/README.md
20. connectedhomeip BUILDING.md (master): https://raw.githubusercontent.com/project-chip/connectedhomeip/master/docs/guides/BUILDING.md
21. noble README (main): https://raw.githubusercontent.com/stoprocent/noble/main/README.md
22. matter.js TROUBLESHOOTING (main): https://raw.githubusercontent.com/project-chip/matter.js/main/docs/TROUBLESHOOTING.md
23. Node.js v24 downloads, 24.23.0: https://nodejs.org/dist/latest-v24.x/
24. PyPI home-assistant-chip-core 2025.7.0: https://pypi.org/pypi/home-assistant-chip-core/2025.7.0/json
25. matterjs-server migration.md (main): https://raw.githubusercontent.com/matter-js/matterjs-server/main/docs/migration.md
26. Apple Support 102135, published 2026-05-07, Firecrawl cache 2026-12-04: https://support.apple.com/en-us/102135
27. Apple Developer Forums, Matter tag (search excerpt only): https://developer.apple.com/forums/tags/matter?page=2&sortBy=oldest
28. Google Home Help 13127223: https://support.google.com/googlehome/answer/13127223?hl=en
29. CHIP TxtFields.h (master): https://raw.githubusercontent.com/project-chip/connectedhomeip/master/src/lib/dnssd/TxtFields.h
30. rs-matter Cargo.toml, `max-fabrics-5` comment (main): https://raw.githubusercontent.com/project-chip/rs-matter/main/rs-matter/Cargo.toml
31. CHIP Constants.h and ServiceNaming.cpp (master): https://raw.githubusercontent.com/project-chip/connectedhomeip/master/src/lib/dnssd/Constants.h, https://raw.githubusercontent.com/project-chip/connectedhomeip/master/src/lib/dnssd/ServiceNaming.cpp
32. OpenThread mDNS discovery, page updated 2026-10-15, via Firecrawl: https://openthread.io/guides/border-router/mdns-discovery
33. OpenThread border_agent_txt_data.cpp (main): https://raw.githubusercontent.com/openthread/openthread/main/src/core/meshcop/border_agent_txt_data.cpp
34. mdns-sd 0.22.1 crate (and crates.io API for the other mDNS crates): https://static.crates.io/crates/mdns-sd/mdns-sd-0.22.1.crate
35. OpenThread Border Routing Manager API (via search): https://openthread.io/reference/group/api-border-routing
36. Home Assistant community 1011565, Apple TV route on kernel 4.4: https://community.home-assistant.io/t/matter-over-thread-with-apple-tv-tbr-on-synology-nas-kernel-4-4-fix-for-missing-accept-ra-rt-info-max-plen/1011565
37. matter.js TROUBLESHOOTING (HEAD): https://raw.githubusercontent.com/matter-js/matter.js/HEAD/docs/TROUBLESHOOTING.md
38. Red Hat KB on `accept_ra_rt_info_max_plen` default (via search): https://access.redhat.com/node/5420521
39. Home Assistant community 1019472, stale OMR prefix: https://community.home-assistant.io/t/slzb-on-device-otbr-ha-thread-nodes-unreachable-enetunreach-stale-omr-prefix-in-ras-solved/1019472
40. Home Assistant community 1011614, HomePod mini route loss: https://community.home-assistant.io/t/matter-over-thread-devices-periodically-go-unavailable-host-has-no-ipv6-route-to-thread-subnet-homepod-mini-tbr-apple-home-unaffected/1011614
41. ot-br-posix setup-host (main): https://raw.githubusercontent.com/openthread/ot-br-posix/main/etc/docker/border-router/setup-host
42. ot-br-posix repo, license, releases and tags, via Firecrawl 2026-12-05: https://github.com/openthread/ot-br-posix, https://github.com/openthread/ot-br-posix/tags
43. OpenThread Docker guide, updated 2026-10-15, via Firecrawl: https://openthread.io/guides/border-router/build-docker
44. ot-br-posix README (main): https://raw.githubusercontent.com/openthread/ot-br-posix/main/README.md
45. ot-br-posix systemd unit (main): https://raw.githubusercontent.com/openthread/ot-br-posix/main/src/agent/otbr-agent.service.in
46. ot-br-posix firewall script (main): https://raw.githubusercontent.com/openthread/ot-br-posix/main/script/otbr-firewall
47. NetworkManager issue 1232 on RIO: https://gitlab.freedesktop.org/NetworkManager/NetworkManager/-/issues/1232
48. ot-br-posix README commit history (macOS commits 2026-11-02 and 2026-11-28) and launchd plist: https://github.com/openthread/ot-br-posix/commits/main/README.md, https://raw.githubusercontent.com/openthread/ot-br-posix/main/src/agent/otbr-agent.plist.in
49. Old OpenThread Windows driver sample (AOSP mirror): https://android.googlesource.com/platform/external/openthread/+/1790ddd64/examples/drivers/windows
50. Docker host network driver, published 2026-08-16, and Docker Desktop USB/IP, updated 2026-05-28, via Firecrawl: https://docs.docker.com/engine/network/drivers/host/, https://docs.docker.com/desktop/features/usbip/
51. Microsoft, connect USB devices to WSL, updated 2026-06-02: https://learn.microsoft.com/en-us/windows/wsl/connect-usb
52. Microsoft, WSL networking, and WSL issue 13626: https://learn.microsoft.com/en-us/windows/wsl/networking, https://github.com/microsoft/WSL/issues/13626
53. Home Assistant OTBR app config 3.5.0 and changelog (master): https://raw.githubusercontent.com/home-assistant/addons/master/openthread_border_router/config.yaml
54. Home Assistant Thread integration docs, via Firecrawl: https://www.home-assistant.io/integrations/thread/
55. Home Assistant SkyConnect manifest (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/homeassistant_sky_connect/manifest.json
56. Home Assistant Connect ZBT-2 manifest (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/homeassistant_connect_zbt2/manifest.json
57. ot-nrf528xx usb-cdc-uart.c (main): https://raw.githubusercontent.com/openthread/ot-nrf528xx/main/src/src/transport/usb-cdc-uart.c
58. eWeLink forum proposal for separate OpenThread USB IDs: https://forum.ewelink.cc/t/proposal-separate-usb-ids-for-openthread-firmware/207629
59. ot-nrf528xx nRF52840 README (main): https://raw.githubusercontent.com/openthread/ot-nrf528xx/main/src/nrf52840/README.md
60. Home Assistant Silicon Labs Multiprotocol app 2.4.6, marked deprecated (master): https://raw.githubusercontent.com/home-assistant/addons/master/silabs-multiprotocol/config.yaml. Former Nabu Casa page, search snippet only: https://connectzbt1.home-assistant.io/about-multiprotocol. Vendor counter-view: https://sonoff.tech/blogs/news/multiprotocol-is-not-dead-zbdongle-e-revives-zigbee-thread-potential
61. Apple HomeKit framework docs, live scrape: https://developer.apple.com/documentation/homekit
62. Home Assistant HomeKit Controller docs, via Firecrawl: https://www.home-assistant.io/integrations/homekit_controller/
63. hap-rust repo and crates (`hap-controller` 3.3.0, updated 2026-10-01): https://github.com/phunapps/hap-rust
64. aiohomekit repo: https://github.com/Jc2k/aiohomekit
65. PyPI aiohomekit 4.0.1: https://pypi.org/pypi/aiohomekit/json
66. HAP-python repo, v5.2.0: https://github.com/ikalchev/HAP-python
67. Google Home APIs overview, Firecrawl cache 2026-12-03: https://developers.home.google.com/apis
68. Google Home APIs Android get-started: https://developers.home.google.com/apis/android/get-started
69. Google codelab, local fulfillment for Cloud-to-cloud (search result): https://developers.home.google.com/codelabs/smarthome-local
70. Google Device Access get-started, page updated 2026-12-03, Firecrawl cache 2026-12-04: https://developers.google.com/nest/device-access/get-started
71. Google Device Access authorize: https://developers.google.com/nest/device-access/authorize
72. Google Device Access project limits, Firecrawl cache 2026-12-05: https://developers.google.com/nest/device-access/project/limits
73. Home Assistant core `homeassistant` service forwarding (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/homeassistant/services.py
74. Home Assistant core lock services (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/lock/services.yaml
75. Home Assistant core cover services and device classes (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/cover/services.yaml, https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/cover/const.py
76. Home Assistant core alarm_control_panel services (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/alarm_control_panel/services.yaml
77. Home Assistant core scene services (dev): https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/scene/services.yaml
78. Home Assistant community 782229, Apple TV listed under `_matter._tcp` (secondary): https://community.home-assistant.io/t/cannot-add-thread-over-matter-device-from-homekit-to-ha/782229
79. Home Assistant community 1013449, Proxmox VM Thread commissioning: https://community.home-assistant.io/t/matter-thread-commissioning-fails-on-proxmox-vm-haos-with-zbt-2-address-unreachable-after-pase/1013449
80. HAP-python `generate_pincode` (dev), pincode format `xxx-xx-xxx`: https://raw.githubusercontent.com/ikalchev/HAP-python/dev/pyhap/util.py

### Skipped and not verified

- No hardware run, no commissioning, no LAN capture.
- Apple's exact UI path for a third-party pairing code.
- Windows and macOS default RIO handling.
- matter.js and rs-matter Windows BLE end to end. Windows IP commissioning with matter.js.
- Bundled sidecar size and rs-matter desktop binary size.
- Encryption at rest in any Matter stack.
- nRF52840 RCP USB ID. WSL2 mirrored-mode RA delivery. Docker Desktop USB/IP for serial devices.
- HAP specification license terms. Device Access commercial tier. Whether Nest thermostats are on Matter multi-admin.
- Matter garage and gate device kinds. Home Assistant scene member target states over REST.
- Whether an uncertified Matter bridge is accepted by Apple Home and Google Home.
