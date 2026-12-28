    use super::*;

    #[test]
    fn app_config_serde_defaults_preserve_omitted_fields() {
        let def = AppConfig::default();

        // Empty TOML must deserialize cleanly to all default values.
        let from_empty: AppConfig = toml::from_str("").expect("empty TOML must parse");
        assert_eq!(from_empty, def);

        // Partial TOML with only one field overridden must keep P0 default fields intact.
        let partial = r#"
enable_hotkeys = false
free_cursor_interval_ms = 24
"#;
        let parsed: AppConfig = toml::from_str(partial).expect("partial TOML must parse");
        assert!(!parsed.enable_hotkeys);
        assert_eq!(parsed.free_cursor_interval_ms, 24);
        assert_eq!(parsed.enable_middle_click_transfer, def.enable_middle_click_transfer);
        assert_eq!(parsed.enable_wheel_opacity, def.enable_wheel_opacity);
        assert_eq!(parsed.excluded_classes, def.excluded_classes);
        assert_eq!(parsed.hotkeys, def.hotkeys);
    }

    #[test]
    fn app_config_toml_roundtrip_without_value_after_table() {
        let mut cfg = AppConfig::default();
        cfg.launcher_folders.push(r"C:\Tools".into());
        cfg.launcher_excluded_patterns.push("*.tmp".into());
        cfg.screenshots_dir = r"D:\Shots".into();
        cfg.screenshots_compression = ScreenshotCompression::Max;
        cfg.alt_tab_mode = AltTabPositionMode::SpecificMonitor;
        cfg.alt_tab_monitor_id = "DISPLAY1".into();
        cfg.secondary_taskbar_monitor_mode = TaskbarMonitorMode::SpecificMonitor;
        cfg.secondary_taskbar_monitor_id = "DISPLAY2".into();
        cfg.window_snap_x1_action = SnapMouseAction::CenterWindow;
        cfg.enable_hotkey_chords = true;
        cfg.chord_prefix_hotkey = "Ctrl+Alt+Space".into();
        cfg.chord_timeout_ms = 2500;
        cfg.sanitize();

        let pretty = toml::to_string_pretty(&cfg).expect("pretty TOML serialize must succeed");
        let compact = toml::to_string(&cfg).expect("compact TOML serialize must succeed");

        let roundtrip_pretty: AppConfig =
            toml::from_str(&pretty).expect("pretty TOML deserialize must succeed");
        let roundtrip_compact: AppConfig =
            toml::from_str(&compact).expect("compact TOML deserialize must succeed");

        assert_eq!(roundtrip_pretty, cfg);
        assert_eq!(roundtrip_compact, cfg);
    }

    #[test]
    fn app_config_sanitize_clamps_cleans_and_deduplicates() {
        let mut cfg = AppConfig::default();
        cfg.free_cursor_interval_ms = 1;
        cfg.window_snap_distance_px = 99;
        cfg.secondary_taskbar_idle_alpha = 0;
        cfg.secondary_taskbar_leave_delay_ms = 99_999;
        cfg.screenshots_quality = 10;
        cfg.screenshots_preview_duration_sec = 1;
        cfg.screenshots_delay_sec = 99;
        cfg.launcher_max_results = 42;
        cfg.chord_timeout_ms = 100;
        cfg.chord_prefix_hotkey = "A".into(); // bare typing key disallowed as global prefix
        cfg.screenshots_dir = "C:\\Bad\nPath".into();
        cfg.transfer_trigger = "LeftClick".into(); // bare LMB disallowed -> default
        cfg.opacity_up_trigger = "invalid_trigger".into();
        cfg.alt_tab_mode = AltTabPositionMode::SpecificMonitor;
        cfg.alt_tab_monitor_id = "bad\0id".into();
        cfg.secondary_taskbar_monitor_mode = TaskbarMonitorMode::SpecificMonitor;
        cfg.secondary_taskbar_monitor_id = "   ".into();
        cfg.excluded_classes = vec![
            " Shell_TrayWnd ".into(),
            "shell_traywnd".into(),
            "bad/slash".into(),
            "".into(),
        ];
        cfg.launcher_folders = vec![r"C:/Work/".into(), r"c:\work".into(), r"\\unc\share".into()];
        cfg.launcher_excluded_patterns = vec!["*".into(), "*.*".into(), " *.iso ".into(), "*.ISO".into()];

        cfg.hotkeys.clear();
        cfg.hotkeys.insert("A".into(), CommandAction::CenterWindow);
        cfg.hotkeys
            .insert("ctrl + shift + c".into(), CommandAction::CenterWindow);

        cfg.chord_bindings.clear();
        cfg.chord_bindings
            .insert("Escape".into(), CommandAction::CenterWindow);
        cfg.chord_bindings
            .insert("t".into(), CommandAction::ToggleAlwaysOnTop);
        cfg.chord_bindings
            .insert("T".into(), CommandAction::LowerWindow);

        cfg.sanitize();

        assert_eq!(cfg.free_cursor_interval_ms, 8);
        assert_eq!(cfg.window_snap_distance_px, 32);
        assert_eq!(cfg.secondary_taskbar_idle_alpha, 1);
        assert_eq!(cfg.secondary_taskbar_leave_delay_ms, 5000);
        assert_eq!(cfg.screenshots_quality, 50);
        assert_eq!(cfg.screenshots_preview_duration_sec, 2);
        assert_eq!(cfg.screenshots_delay_sec, 10);
        assert_eq!(cfg.launcher_max_results, 10);
        assert_eq!(cfg.chord_timeout_ms, 500);
        assert_eq!(cfg.chord_prefix_hotkey, "Ctrl+Alt+Space");
        assert!(cfg.screenshots_dir.is_empty());
        assert_eq!(cfg.transfer_trigger, "MiddleClick");
        assert_eq!(cfg.opacity_up_trigger, "WheelUp");
        assert_eq!(cfg.alt_tab_mode, AltTabPositionMode::System);
        assert_eq!(
            cfg.secondary_taskbar_monitor_mode,
            TaskbarMonitorMode::AllSecondary
        );
        assert_eq!(cfg.excluded_classes, vec!["Shell_TrayWnd"]);
        assert_eq!(cfg.launcher_folders, vec![r"C:\Work"]);
        assert_eq!(cfg.launcher_excluded_patterns, vec!["*.iso"]);
        assert_eq!(cfg.hotkeys.len(), 1);
        assert_eq!(
            cfg.hotkeys.get("Ctrl+Shift+C"),
            Some(&CommandAction::CenterWindow)
        );
        assert_eq!(cfg.chord_bindings.len(), 1);
        assert!(cfg.chord_bindings.contains_key("T"));

        cfg.enable_hotkeys = true;
        cfg.enable_hotkey_chords = true;
        cfg.chord_prefix_hotkey = "Ctrl+Alt+Space".into();
        cfg.chord_bindings.clear();
        cfg.chord_bindings
            .insert("Ctrl+Alt+Space".into(), CommandAction::CenterWindow);
        assert!(!cfg.has_active_chord_hotkeys());

        let mut upd_cfg = AppConfig::default();
        assert!(upd_cfg.auto_check_updates);
        assert_eq!(upd_cfg.last_update_check_unix, 0);
        assert!(upd_cfg.skipped_update_version.is_empty());
        upd_cfg.auto_check_updates = false;
        upd_cfg.last_update_check_unix = 1_750_000_000;
        upd_cfg.skipped_update_version = "  v0.2.0  ".into();
        upd_cfg.sanitize();
        assert_eq!(upd_cfg.skipped_update_version, "v0.2.0");
        let serialized = toml::to_string_pretty(&upd_cfg).expect("updater config TOML roundtrip");
        let parsed: AppConfig = toml::from_str(&serialized).expect("updater config deserialize");
        assert_eq!(parsed, upd_cfg);

        upd_cfg.skipped_update_version = "bad\nver".into();
        upd_cfg.sanitize();
        assert!(upd_cfg.skipped_update_version.is_empty());
    }

    #[test]
    fn shipped_config_toml_matches_app_config_default() {
        let raw = include_str!("../../config.toml");
        let parsed: AppConfig =
            toml::from_str(raw).expect("shipped config.toml must parse cleanly into AppConfig");
        assert_eq!(parsed, AppConfig::default());
    }

    #[test]
    fn common_build_rs_manifest_version_matches_cargo_pkg_version() {
        let build_rs = include_str!("../../bins/common_build.rs");
        let expected = format!(r#"version="{}.0""#, env!("CARGO_PKG_VERSION"));
        assert!(
            build_rs.contains(&expected),
            "bins/common_build.rs manifest must contain {expected} matching Cargo.toml version"
        );
    }
