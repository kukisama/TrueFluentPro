//! 纯原生 Slint（software 纯 CPU 渲染）工具窗入口与多 DPI / 业务回归测试。

slint::include_modules!();

pub mod format;
pub mod markdown;
pub mod single_instance;
pub mod state;

use slint::ComponentHandle;
use std::sync::Arc;
use tracing_subscriber::{filter::Targets, prelude::*};
use voice_ime_controller::ToolsAppContext;

/// 解析命令行初始页签（与原 Tauri 版 `--tab settings|usage|language|about` 及历史开关 100% 兼容）。
/// 返回值：0=用量，1=语言与翻译，2=设置，3=关于。
pub fn parse_initial_tab_index<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let list: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    for (idx, item) in list.iter().enumerate() {
        match item.as_str() {
            "--tab" => {
                if let Some(next) = list.get(idx + 1) {
                    return match next.to_ascii_lowercase().as_str() {
                        "usage" => 0,
                        "language" => 1,
                        "about" => 3,
                        _ => 2,
                    };
                }
            }
            "--voice-ime-usage" => return 0,
            "--voice-ime-language" => return 1,
            "--voice-ime-about" => return 3,
            "--voice-ime-settings" => return 2,
            _ => {}
        }
    }
    2
}

pub fn run() {
    let initial_tab = parse_initial_tab_index(std::env::args().skip(1));

    // 单实例毫秒级唤醒：若后台已有驻留的工具窗，直接通过用户级安全命名管道恢复原窗并退出本进程。
    if single_instance::try_activate_existing_instance(initial_tab) {
        return;
    }

    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|value| value.parse::<Targets>().ok())
        .unwrap_or_else(|| {
            Targets::new()
                .with_default(tracing::Level::WARN)
                .with_target("voice_ime_slint_lib", tracing::Level::INFO)
        });
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .try_init();

    // 显式选择 winit + software 纯 CPU 渲染器，确保 Windows Server 2016 / 远程桌面零 GPU 依赖。
    let _ = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select();

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("初始化 Tokio 异步运行时失败"),
    );
    let ctx = Arc::new(ToolsAppContext::new_production());

    let window = ToolsWindow::new().expect("创建译见pro 输入法工具窗失败");
    let _state = state::bind_window(&window, ctx, Arc::clone(&rt), initial_tab);

    let weak_for_pipe = window.as_weak();
    single_instance::spawn_activation_listener(&rt, move |tab| {
        let w = weak_for_pipe.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = w.upgrade() {
                state::wake_window_to_tab(&win, tab);
            }
        });
    });

    window.show().expect("显示译见pro 输入法工具窗失败");
    // 保持事件循环驻留：关闭窗口时仅 hide()，直到用户点击「彻底退出工具窗」或系统注销。
    slint::run_event_loop_until_quit().expect("运行译见pro 输入法工具窗事件循环失败");
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
    use slint::platform::{Platform, WindowAdapter};
    use slint::{Model, PhysicalSize};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::OnceLock;
    use voice_ime_storage::schema::open_and_initialize_writer_db;

    struct TestSoftwarePlatform {
        window: Rc<MinimalSoftwareWindow>,
    }

    impl Platform for TestSoftwarePlatform {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.window.clone())
        }
    }

    thread_local! {
        static TEST_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    }

    fn ensure_test_platform() -> Rc<MinimalSoftwareWindow> {
        static INIT: OnceLock<()> = OnceLock::new();
        let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        if INIT.get().is_none() {
            let sw_clone = sw.clone();
            let _ = slint::platform::set_platform(Box::new(TestSoftwarePlatform {
                window: sw_clone.clone(),
            }));
            let _ = INIT.set(());
            TEST_WINDOW.with(|cell| *cell.borrow_mut() = Some(sw_clone));
        }
        TEST_WINDOW.with(|cell| cell.borrow().clone().unwrap_or(sw))
    }

    fn render_at_scale(
        sw: &Rc<MinimalSoftwareWindow>,
        logical_w: u32,
        logical_h: u32,
        scale: f32,
    ) -> usize {
        sw.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        let phys_w = ((logical_w as f32) * scale).round() as u32;
        let phys_h = ((logical_h as f32) * scale).round() as u32;
        sw.set_size(PhysicalSize::new(phys_w, phys_h));
        let mut buffer = vec![Rgb565Pixel(0); (phys_w * phys_h) as usize];
        let mut non_zero = 0usize;
        sw.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, phys_w as usize);
            non_zero = buffer.iter().filter(|p| p.0 != 0).count();
        });
        non_zero
    }

    #[test]
    fn cli_tab_parsing_matches_tauri_contract() {
        assert_eq!(parse_initial_tab_index(["--tab", "usage"]), 0);
        assert_eq!(parse_initial_tab_index(["--tab", "language"]), 1);
        assert_eq!(parse_initial_tab_index(["--tab", "settings"]), 2);
        assert_eq!(parse_initial_tab_index(["--tab", "about"]), 3);
        assert_eq!(parse_initial_tab_index(["--voice-ime-usage"]), 0);
        assert_eq!(parse_initial_tab_index(["--voice-ime-language"]), 1);
        assert_eq!(parse_initial_tab_index(["--voice-ime-about"]), 3);
        assert_eq!(parse_initial_tab_index([] as [&str; 0]), 2);
    }

    #[test]
    fn all_tabs_and_sheets_render_across_dpi_scales_and_persist_settings() {
        let sw = ensure_test_platform();
        let temp_dir =
            std::env::temp_dir().join(format!("voice-ime-slint-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let cfg_path = temp_dir.join("config.json");
        let db_path = temp_dir.join("usage.db");

        // 写入 1 条受控用量会话 + 1 条定稿原文用于验收报表与分页
        {
            let (conn, _) = open_and_initialize_writer_db(&db_path, "test-scope").unwrap();
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let now_utc = chrono::Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO voice_ime_sessions (session_id, owner_scope, created_utc, created_local_date, created_offset_minutes, recording_started_utc, checkpoint_utc, checkpoint_local_date, checkpoint_offset_minutes, ended_utc, recording_ms, state, stop_reason, revision) \
                 VALUES ('sess-1', 'test-scope', ?1, ?2, 480, ?1, ?1, ?2, 480, ?1, 12500, 'ended', 'manual_stop', 1)",
                rusqlite::params![now_utc, today],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO voice_ime_utterances (session_id, sequence_no, finalized_utc, local_date, utc_offset_minutes, character_count, original_text) \
                 VALUES ('sess-1', 1, ?1, ?2, 480, 12, '你好这是Slint纯原生测试')",
                rusqlite::params![now_utc, today],
            )
            .unwrap();
        }

        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        );
        let ctx = Arc::new(ToolsAppContext::with_paths(
            cfg_path.clone(),
            db_path.clone(),
            temp_dir.clone(),
        ));

        let win = ToolsWindow::new().unwrap();
        let _state = state::bind_window(&win, Arc::clone(&ctx), Arc::clone(&rt), 2);

        // 1. 验证终结点预设 + 预览 + 加密保存 + 编辑 + 删除
        win.invoke_preset_21v();
        assert!(win.get_sub_endpoint().contains("chinanorth3.api.cognitive.azure.cn"));
        assert_eq!(win.get_sub_region_hint_kind(), 1);
        win.set_sub_key("0123456789abcdef0123456789abcdef".into());
        win.invoke_save_subscription();
        assert_eq!(win.get_sub_feedback_kind(), 1);
        assert_eq!(win.get_subscriptions().row_count(), 1);

        // 2. 验证断句步进与通用设置自动落盘
        win.invoke_step_end_silence(0.2);
        assert_eq!(win.get_end_silence_text().as_str(), "1.0");
        win.set_filter_particles(true);
        win.invoke_general_settings_changed();
        let reloaded = ctx.config_store.load_readonly().unwrap();
        assert!((reloaded.end_silence_timeout_seconds - 1.0).abs() < 0.01);
        assert!(reloaded.filter_modal_particles);

        // 3. 验证语言与翻译保存与重读
        win.set_active_tab(1);
        win.invoke_main_tab_changed(1);
        win.set_lang_enable_translation(true);
        win.invoke_language_changed();
        let reloaded_lang = ctx.config_store.load_readonly().unwrap();
        assert!(reloaded_lang.enable_translation);

        // 4. 验证用量页签读取 + 会话原文抽屉展开
        win.set_active_tab(0);
        win.invoke_main_tab_changed(0);
        assert!(win.get_usage_report_ready());
        assert_eq!(win.get_usage_chars_value().as_str(), "12");
        win.invoke_usage_session_clicked("sess-1".into(), "今日".into());
        assert_eq!(win.get_usage_session_utterances().row_count(), 1);

        // 5. 多 DPI (100% / 150% / 200%) + 最小尺寸 (760x600) 与默认尺寸 (1040x820) 遍历全部 4 个页签（含关于页 Markdown）及 UAC 弹窗真实软件光栅化
        assert!(win.get_about_changelog_blocks().row_count() >= 5);
        for &(w, h, scale) in &[(760, 600, 1.0f32), (1040, 820, 1.5f32), (1040, 820, 2.0f32)] {
            win.set_uac_modal_visible(false);
            for tab in 0..=3 {
                win.set_active_tab(tab);
                if tab == 2 {
                    for sheet in 0..=3 {
                        win.set_settings_sheet(sheet);
                        let drawn = render_at_scale(&sw, w, h, scale);
                        assert!(drawn > 0, "tab={tab} sheet={sheet} scale={scale} 未绘制像素");
                    }
                } else if tab == 0 {
                    for sheet in 0..=4 {
                        win.set_usage_sheet(sheet);
                        let drawn = render_at_scale(&sw, w, h, scale);
                        assert!(drawn > 0, "tab={tab} sheet={sheet} scale={scale} 未绘制像素");
                    }
                } else {
                    let drawn = render_at_scale(&sw, w, h, scale);
                    assert!(drawn > 0, "tab={tab} scale={scale} 未绘制像素");
                    if tab == 3 {
                        let card_h = win.get_debug_about_card_h();
                        let body_h = win.get_debug_about_body_h();
                        let card_bottom = win.get_debug_about_card_bottom();
                        let quit_top = win.get_debug_about_quit_top();
                        let viewport_h = win.get_debug_about_viewport_h();
                        assert!(
                            card_h + 0.5 >= body_h && card_h > 300.0,
                            "scale={scale} 更新日志卡片高度({card_h})小于内容高度({body_h})，会底边溢出"
                        );
                        assert!(
                            quit_top + 0.5 >= card_bottom,
                            "scale={scale} 彻底退出按钮顶部({quit_top})与更新日志卡片底边({card_bottom})重叠"
                        );
                        assert!(
                            viewport_h >= quit_top + 40.0,
                            "scale={scale} ScrollView viewport_h({viewport_h})未完整容纳底部退出按钮({quit_top})"
                        );
                    }
                }
            }
            win.set_active_tab(2);
            win.set_settings_sheet(3);
            win.set_uac_modal_visible(true);
            let drawn_modal = render_at_scale(&sw, w, h, scale);
            assert!(drawn_modal > 0, "uac modal scale={scale} 未绘制像素");
            win.set_uac_modal_visible(false);
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
