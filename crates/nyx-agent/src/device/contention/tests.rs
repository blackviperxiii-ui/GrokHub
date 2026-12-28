use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::*;
use crate::device::windows_vram::{luid_key, Segment};

fn put(root: &Path, parts: &[&str], body: &str) {
    let mut p = root.to_path_buf();
    p.extend(parts);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

const OWN: Own = Own {
    pid: Some(40),
    busy: false,
};
const OWN_BUSY: Own = Own {
    pid: Some(40),
    busy: true,
};

#[test]
fn process_names_sort_out_engines_games_and_heavy_apps() {
    assert_eq!(app_kind("llama-server.exe"), Some(AppKind::Engine));
    assert_eq!(app_kind("OrcaSlicer.exe"), Some(AppKind::Heavy));
    assert_eq!(
        app_kind("/Applications/Blender.app/Contents/MacOS/Blender"),
        Some(AppKind::Heavy)
    );
    assert_eq!(
        app_kind("C:\\Steam\\steamapps\\common\\My Game\\game.exe"),
        Some(AppKind::Game)
    );
    assert_eq!(app_kind("curator"), None);
    assert!(heavy_at_work(true, Some(45), Some(5), OWN));
    assert!(heavy_at_work(true, None, Some(80), OWN));
    assert!(!heavy_at_work(true, Some(4), Some(10), OWN));
    assert!(!heavy_at_work(true, None, Some(80), OWN_BUSY));
    assert!(!heavy_at_work(false, Some(90), Some(90), OWN));
}

#[test]
fn aggregate_gpu_load_is_unknown_while_our_model_answers() {
    assert_eq!(external_pct(Some(90), Some(70), OWN_BUSY), Some(20));
    assert_eq!(external_pct(Some(90), None, OWN_BUSY), None);
    assert_eq!(external_pct(Some(35), None, OWN), Some(35));
}

#[test]
fn linux_sysfs_reads_amdgpu_vram_load_and_heat() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    put(
        r,
        &["card1", "device", "mem_info_vram_total"],
        &(8192 * MIB).to_string(),
    );
    put(
        r,
        &["card1", "device", "mem_info_vram_used"],
        &(6144 * MIB).to_string(),
    );
    put(r, &["card1", "device", "gpu_busy_percent"], "88\n");
    put(
        r,
        &["card1", "device", "hwmon", "hwmon2", "temp1_input"],
        "97000",
    );
    put(
        r,
        &["card1", "device", "hwmon", "hwmon2", "temp1_crit"],
        "100000",
    );
    // An integrated part's carve-out is no VRAM pool.
    put(
        r,
        &["card0", "device", "mem_info_vram_total"],
        &(512 * MIB).to_string(),
    );
    put(
        r,
        &["card0", "device", "mem_info_vram_used"],
        &(100 * MIB).to_string(),
    );
    put(
        r,
        &["card1-DP-1", "device", "mem_info_vram_total"],
        &(99_999 * MIB).to_string(),
    );
    put(r, &["card1-DP-1", "device", "mem_info_vram_used"], "0");
    assert_eq!(
        linux::drm_sysfs(r),
        linux::Sysfs {
            total_mb: 8192,
            used_mb: 6144,
            busy: Some(88),
            thermal: Thermal::Serious,
        }
    );
}

#[test]
fn linux_cpu_heat_uses_the_package_sensor() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    put(r, &["hwmon0", "name"], "nvme");
    put(r, &["hwmon0", "temp1_input"], "120000");
    put(r, &["hwmon1", "name"], "coretemp");
    put(r, &["hwmon1", "temp1_input"], "60000");
    put(r, &["hwmon1", "temp1_crit"], "100000");
    assert_eq!(linux::cpu_thermal(r), Thermal::Nominal);
    put(r, &["hwmon1", "temp1_input"], "100000");
    assert_eq!(linux::cpu_thermal(r), Thermal::Critical);
}

fn fdinfo(client: u32, gfx_ns: u64, vram: &str) -> String {
    format!(
        "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\n\
         drm-client-id:\t{client}\ndrm-engine-gfx:\t{gfx_ns} ns\ndrm-engine-capacity-gfx:\t1\n{vram}\n"
    )
}

#[test]
fn linux_drm_fdinfo_leaves_the_model_out_of_other_apps_load() {
    let model = linux::parse_fdinfo(&fdinfo(7, 0, "drm-resident-vram:\t4194304 KiB")).unwrap();
    assert_eq!(model.vram, 4096 * MIB);
    assert_eq!(model.engines.len(), 1, "capacity is no engine");
    let legacy = linux::parse_fdinfo(&fdinfo(8, 0, "drm-memory-vram:\t2048 KiB")).unwrap();
    assert_eq!(legacy.vram, 2 * MIB);
    assert_eq!(linux::parse_fdinfo("pos:\t0\nflags:\t0\n"), None);

    let look = |mine: u64, theirs: u64| {
        let mut d = linux::Drm::default();
        for (own, id, ns, vram) in [(true, 7, mine, "4096 MiB"), (false, 9, theirs, "1024 MiB")] {
            let c = linux::parse_fdinfo(&fdinfo(id, ns, &format!("drm-resident-vram: {vram}")))
                .unwrap();
            d.clients.insert(c.id.clone(), (own, c));
        }
        d
    };
    let before = look(0, 0);
    let now = look(600_000_000, 300_000_000);
    assert_eq!(now.own_vram_mb(), Some(4096));
    let engines = now.engine_pct(&before, 1_000_000_000);
    assert_eq!(engines, Some((30, 60)));
    let sys = linux::Sysfs {
        total_mb: 8192,
        used_mb: 6144,
        busy: Some(90),
        thermal: Thermal::Nominal,
    };
    assert_eq!(
        linux::split(sys, now.own_vram_mb(), engines, OWN_BUSY),
        (
            Some(Pool {
                total_mb: 8192,
                free_mb: 2048,
                own_mb: Some(4096)
            }),
            Some(30)
        )
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_drm_clients_are_found_through_open_device_files() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    for (pid, client) in [("40", 1), ("50", 2), ("60", 1)] {
        put(
            r,
            &[pid, "fdinfo", "5"],
            &fdinfo(client, 10, "drm-memory-vram: 1024 KiB"),
        );
        put(
            r,
            &[pid, "fdinfo", "6"],
            &fdinfo(99, 10, "drm-memory-vram: 1024 KiB"),
        );
        fs::create_dir_all(r.join(pid).join("fd")).unwrap();
        std::os::unix::fs::symlink("/dev/dri/renderD128", r.join(pid).join("fd").join("5"))
            .unwrap();
        std::os::unix::fs::symlink("/dev/null", r.join(pid).join("fd").join("6")).unwrap();
    }
    let drm = linux::drm_clients(r, &[40, 50, 60], &[40]);
    let seen: Vec<bool> = drm.clients.values().map(|(own, _)| *own).collect();
    assert_eq!(
        seen,
        vec![true, false],
        "one row per client, only DRM files"
    );
}

#[test]
fn linux_power_ignores_a_peripherals_battery() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    put(r, &["BAT0", "type"], "Battery\n");
    put(r, &["BAT0", "status"], "Discharging\n");
    put(r, &["BAT0", "capacity"], "22\n");
    put(r, &["AC", "type"], "Mains\n");
    put(r, &["AC", "online"], "0\n");
    put(r, &["hid-mouse", "type"], "Battery\n");
    put(r, &["hid-mouse", "scope"], "Device\n");
    put(r, &["hid-mouse", "capacity"], "5\n");
    assert_eq!(
        linux::power(r, Some("low-power\n")),
        Some(PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(22),
            power_saver: true,
        })
    );
}

#[test]
fn nvml_cards_sum_into_one_pool_without_our_load() {
    let card = nvml::Card {
        total: 12_288 * MIB,
        used: 9_000 * MIB,
        util: Some(90),
        temp_c: Some(70),
        slowdown_c: Some(87),
        procs: BTreeMap::from([(40, 6_000 * MIB), (77, 2_500 * MIB)]),
        sms: Some(vec![(40, 70), (77, 20)]),
    };
    let (pool, pct, heat) = nvml::summarize(std::slice::from_ref(&card), &[40], OWN_BUSY);
    assert_eq!(
        pool,
        Some(Pool {
            total_mb: 12_288,
            free_mb: 3_288,
            own_mb: Some(6_000)
        })
    );
    assert_eq!(pct, Some(20));
    assert_eq!(heat, Thermal::Nominal);
    let hot = nvml::Card {
        temp_c: Some(83),
        sms: Some(Vec::new()),
        ..card
    };
    let (_, pct, heat) = nvml::summarize(&[hot], &[40], OWN_BUSY);
    assert_eq!(pct, None);
    assert_eq!(heat, Thermal::Serious);
    assert_eq!(
        nvml::summarize(&[], &[40], OWN),
        (None, None, Thermal::Unknown)
    );
}

#[test]
fn windows_dxgi_budget_and_pdh_usage_give_the_pool() {
    let seg = Segment {
        luid: (0, 0xC8D3),
        total: 8192 * MIB,
        budget: 7600 * MIB,
        usage: 100 * MIB,
    };
    let key = luid_key(0, 0xC8D3);
    let adapter = BTreeMap::from([(key.clone(), 5_000 * MIB)]);
    let process = BTreeMap::from([
        (format!("pid_40_{key}"), 3_000 * MIB),
        (format!("pid_77_{key}"), 1_500 * MIB),
        (format!("pid_40_{}", luid_key(0, 1)), 900 * MIB),
    ]);
    assert_eq!(
        windows::gpu_pool(&[seg], &adapter, &process, &[40]),
        Some(Pool {
            total_mb: 8192,
            free_mb: 3_192,
            own_mb: Some(3_000)
        })
    );
    // Without the adapter counter the caller's own DXGI usage decides.
    assert_eq!(
        windows::gpu_pool(&[seg], &BTreeMap::new(), &BTreeMap::new(), &[40]).map(|p| p.free_mb),
        Some(7_500)
    );
    assert_eq!(windows::gpu_pool(&[], &adapter, &process, &[40]), None);
}

#[test]
fn windows_engine_counters_leave_out_our_processes() {
    let row = |pid: u32, v: f64| {
        (
            format!("pid_{pid}_luid_0x0_0xC8D3_phys_0_eng_0_engtype_3D"),
            v,
        )
    };
    let rows = [row(40, 50.0), row(1, 10.0), row(77, 25.0), row(78, 10.0)];
    assert_eq!(windows::engine_pct(&rows, &[40], 1), Some(35));
    assert_eq!(windows::engine_pct(&[], &[40], 1), None);
}

#[test]
fn windows_fullscreen_and_power_signals() {
    assert!(windows::fullscreen(Some(3), Some((77, "game.exe")), 1));
    assert!(windows::fullscreen(Some(2), Some((77, "player.exe")), 1));
    assert!(!windows::fullscreen(Some(2), Some((1, "app.exe")), 1));
    assert!(!windows::fullscreen(Some(2), Some((9, "explorer.exe")), 1));
    assert!(!windows::fullscreen(Some(5), Some((77, "game.exe")), 1));
    assert!(!windows::fullscreen(None, None, 1));
    assert_eq!(
        windows::power(0, 2, 18, 1),
        PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(18),
            power_saver: true,
        }
    );
    assert!(windows::power(0, 128, 255, 0).on_ac);
    let procs = vec![
        (41, "llama-server.exe".to_string()),
        (77, "blender.exe".to_string()),
        (90, "explorer.exe".to_string()),
    ];
    assert_eq!(windows::classify(&procs, Some(40)), (vec![40, 41], true));
}

#[test]
fn macos_metal_working_set_gives_the_unified_pool() {
    let m = macos::Metal {
        recommended: 12_000 * MIB,
        allocated: 200 * MIB,
        in_use: Some(5_000 * MIB),
    };
    assert_eq!(
        macos::gpu_pool(m, Some(10_000), Some(4_000)),
        Some(Pool {
            total_mb: 12_000,
            free_mb: 7_000,
            own_mb: Some(4_000)
        })
    );
    assert_eq!(
        macos::gpu_pool(m, Some(1_500), None).map(|p| p.free_mb),
        Some(1_500)
    );
    let alone = macos::Metal { in_use: None, ..m };
    assert_eq!(
        macos::gpu_pool(alone, None, None).map(|p| p.free_mb),
        Some(11_800)
    );
    assert_eq!(macos::gpu_pool(macos::Metal::default(), None, None), None);
}

#[test]
fn macos_thermal_power_and_denylist() {
    assert_eq!(macos::thermal(0), Thermal::Nominal);
    assert_eq!(macos::thermal(2), Thermal::Serious);
    assert_eq!(macos::thermal(3), Thermal::Critical);
    assert_eq!(macos::thermal(9), Thermal::Unknown);
    assert_eq!(
        macos::power(Some("Battery Power"), Some((20, 100)), true),
        PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(20),
            power_saver: true,
        }
    );
    assert_eq!(
        macos::power(Some("AC Power"), None, false),
        PowerInfo {
            battery: false,
            on_ac: true,
            percent: None,
            power_saver: false,
        }
    );
    let paths = |extra: &str| {
        vec![
            (41, "/opt/my-app/bin/llama-server".to_string()),
            (
                50,
                "/Applications/BambuStudio.app/Contents/MacOS/BambuStudio".to_string(),
            ),
            (60, extra.to_string()),
        ]
    };
    assert_eq!(
        macos::classify(&paths("/usr/libexec/WindowServer"), Some(40)),
        macos::Procs {
            ours: vec![40, 41],
            game: false,
            heavy: vec![50],
        }
    );
    let game = "/home/user/Library/Steam/steamapps/common/My Game/Game.app/Contents/MacOS/Game";
    assert!(macos::classify(&paths(game), None).game);
    assert_eq!(
        macos::bundle_of("/Applications/Puzzle.app/Contents/MacOS/Puzzle"),
        Some("/Applications/Puzzle.app")
    );
    assert_eq!(macos::bundle_of("/usr/bin/say"), None);
    assert!(macos::bytes_name_game(
        b"<string>public.app-category.puzzle-games</string>"
    ));
    assert!(!macos::bytes_name_game(
        b"<string>public.app-category.utilities</string>"
    ));
    assert!(macos::working(100, 700, 1_000));
    assert!(!macos::working(100, 200, 1_000));
}

#[test]
fn this_machines_probe_reads_without_panicking() {
    let mut probe = Probe::default();
    probe.read(Own::default());
    let r = probe.read(Own::default());
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        let ram = r.ram.expect("RAM is readable");
        assert!(ram.total_mb > 0 && ram.free_mb <= ram.total_mb);
    }
}
