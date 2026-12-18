//! Slint 工具窗状态协调器：直接复用 `voice-ime-controller`，所有阻塞/异步 I/O 走 Tokio 后台线程并安全回传 UI 线程。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use slint::winit_030::{winit::window::ResizeDirection, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use voice_ime_config::LanguageDraft;
use voice_ime_controller::install_ctrl::{query_installation_status, run_installation_action};
use voice_ime_controller::language_ctrl::{
    load_language_snapshot, save_language_draft, LanguagePageSnapshot,
};
use voice_ime_controller::settings_ctrl::{
    delete_subscription, import_legacy_subscriptions, load_settings_snapshot,
    preview_speech_endpoint, save_general_settings, test_subscription, upsert_subscription,
    GeneralSettingsUpdate, SettingsPageSnapshot, UpsertSubscriptionInput,
};
use voice_ime_controller::usage_ctrl::{load_session_text_page, load_usage_report};
use voice_ime_controller::ToolsAppContext;
use voice_ime_speech::AudioDeviceItem;
use voice_ime_storage::{ReportAvailability, UsageReport};

use crate::format::{format_bytes, format_duration, format_epoch_local, format_number, now_hms};
use crate::markdown::{load_changelog_markdown, parse_markdown_blocks};
use crate::single_instance::{open_external_url, open_local_directory};
use crate::{
    BarItem, DeployedFileRow, DistItem, MdBlockRow, SessionRow, SubscriptionRow, ToolsWindow,
    UtteranceRow,
};

pub struct UiState {
    pub ctx: Arc<ToolsAppContext>,
    pub rt: Arc<tokio::runtime::Runtime>,

    // 设置页状态
    pub snapshot: Option<SettingsPageSnapshot>,
    pub editing_sub_id: Option<String>,
    pub sub_ids: Vec<String>,
    pub mic_ids: Vec<String>,
    pub microphones: Option<Vec<AudioDeviceItem>>,
    pub loading_mics: bool,
    pub testing_sub: bool,
    pub pending_install_mode: Option<bool>,
    pub install_busy: bool,
    pub suppress_general: bool,

    // 语言页状态
    pub source_codes: Vec<String>,
    pub target_codes: Vec<String>,
    pub suppress_language: bool,

    // 用量页状态
    pub latest_report: Option<UsageReport>,
    pub selected_session_id: Option<String>,
    pub next_sequence: i64,
    pub utterances_acc: Vec<UtteranceRow>,
}

impl UiState {
    pub fn new(ctx: Arc<ToolsAppContext>, rt: Arc<tokio::runtime::Runtime>) -> Self {
        Self {
            ctx,
            rt,
            snapshot: None,
            editing_sub_id: None,
            sub_ids: Vec::new(),
            mic_ids: Vec::new(),
            microphones: None,
            loading_mics: false,
            testing_sub: false,
            pending_install_mode: None,
            install_busy: false,
            suppress_general: false,
            source_codes: Vec::new(),
            target_codes: Vec::new(),
            suppress_language: false,
            latest_report: None,
            selected_session_id: None,
            next_sequence: 0,
            utterances_acc: Vec::new(),
        }
    }
}

pub fn bind_window(
    window: &ToolsWindow,
    ctx: Arc<ToolsAppContext>,
    rt: Arc<tokio::runtime::Runtime>,
    initial_tab: i32,
) -> Rc<RefCell<UiState>> {
    let state = Rc::new(RefCell::new(UiState::new(ctx, rt)));
    window.set_active_tab(initial_tab);
    window.set_version_label(format!("独立版 v{}", env!("CARGO_PKG_VERSION")).into());

    // 自绘无边框标题栏窗口控制（拖动 / 缩放 / 最小化 / 最大化还原 / 关闭）
    {
        let w = window.as_weak();
        window.on_window_drag(move || {
            if let Some(win) = w.upgrade() {
                if !win.window().is_maximized() {
                    let _ = win.window().with_winit_window(|ww| {
                        let _ = ww.drag_window();
                    });
                }
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_window_resize_se(move || {
            if let Some(win) = w.upgrade() {
                if !win.window().is_maximized() {
                    let _ = win.window().with_winit_window(|ww| {
                        let _ = ww.drag_resize_window(ResizeDirection::SouthEast);
                    });
                }
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_window_minimize(move || {
            if let Some(win) = w.upgrade() {
                win.window().set_minimized(true);
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_window_toggle_maximize(move || {
            if let Some(win) = w.upgrade() {
                let next = !win.window().is_maximized();
                win.window().set_maximized(next);
                win.set_is_maximized(next);
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_window_close(move || {
            if let Some(win) = w.upgrade() {
                // 仅隐藏窗体并驻留后台，下次通过安全命名管道秒速恢复
                let _ = win.window().hide();
            }
        });
    }
    window
        .window()
        .on_close_requested(|| slint::CloseRequestResponse::HideWindow);

    window.on_app_quit(|| {
        let _ = slint::quit_event_loop();
    });

    // 关于页回调
    {
        let w = window.as_weak();
        window.on_about_open_repo(move || {
            if let Some(win) = w.upgrade() {
                open_external_url(win.get_about_repo_url().as_str());
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_about_reload_changelog(move || {
            if let Some(win) = w.upgrade() {
                load_about_changelog(&win);
            }
        });
    }

    // 主页签切换
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_main_tab_changed(move |tab| {
            let Some(win) = w.upgrade() else { return };
            match tab {
                0 => refresh_usage(&win, &st, win.get_usage_days().max(1) as u32),
                1 => load_language(&win, &st),
                3 => load_about_changelog(&win),
                _ => load_settings(&win, &st),
            }
        });
    }

    // 设置子页签切换
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_settings_sheet_changed(move |sheet| {
            let Some(win) = w.upgrade() else { return };
            if sheet == 1 && st.borrow().microphones.is_none() {
                load_microphones_async(&win, &st);
            }
            if sheet == 3 {
                refresh_install_status_async(&win, &st);
            }
        });
    }

    // 21V / Global 快速预设
    {
        let w = window.as_weak();
        window.on_preset_21v(move || {
            let Some(win) = w.upgrade() else { return };
            if win.get_sub_name().trim().is_empty() {
                win.set_sub_name("微软语音 · 中国区 21V".into());
            }
            let url = "https://chinanorth3.api.cognitive.azure.cn/sts/v1.0/issuetoken";
            win.set_sub_endpoint(url.into());
            apply_endpoint_preview(&win, url);
        });
    }
    {
        let w = window.as_weak();
        window.on_preset_global(move || {
            let Some(win) = w.upgrade() else { return };
            if win.get_sub_name().trim().is_empty() {
                win.set_sub_name("微软语音 · 国际版 Global".into());
            }
            let url = "https://southeastasia.api.cognitive.microsoft.com";
            win.set_sub_endpoint(url.into());
            apply_endpoint_preview(&win, url);
        });
    }

    // 实时预览终结点 URL
    {
        let w = window.as_weak();
        window.on_endpoint_edited(move |raw| {
            if let Some(win) = w.upgrade() {
                apply_endpoint_preview(&win, raw.as_str());
            }
        });
    }

    // 清空终结点表单
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_reset_subscription_form(move || {
            if let Some(win) = w.upgrade() {
                clear_sub_editor(&win, &st);
            }
        });
    }

    // 保存/更新终结点
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_save_subscription(move || {
            let Some(win) = w.upgrade() else { return };
            let (store, edit_id) = {
                let s = st.borrow();
                (s.ctx.config_store.clone(), s.editing_sub_id.clone())
            };
            let input = UpsertSubscriptionInput {
                id: edit_id,
                name: win.get_sub_name().to_string(),
                endpoint: win.get_sub_endpoint().to_string(),
                subscription_key: win.get_sub_key().to_string(),
                is_enabled: true,
            };
            match upsert_subscription(&store, input) {
                Ok(snap) => {
                    apply_settings_snapshot(&win, &st, snap);
                    clear_sub_editor(&win, &st);
                    win.set_sub_feedback("✓ 微软 Speech 终结点已加密保存。".into());
                    win.set_sub_feedback_kind(1);
                    win.set_settings_save_status("终结点配置已保存".into());
                }
                Err(err) => {
                    win.set_sub_feedback(format!("✗ {err}").into());
                    win.set_sub_feedback_kind(2);
                }
            }
        });
    }

    // 从主程序导入订阅
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_import_legacy(move || {
            let Some(win) = w.upgrade() else { return };
            let store = st.borrow().ctx.config_store.clone();
            match import_legacy_subscriptions(&store) {
                Ok((summary, snap)) => {
                    apply_settings_snapshot(&win, &st, snap);
                    win.set_sub_feedback(
                        format!(
                            "✓ 已从主程序导入 {} 条微软 Speech 订阅（跳过重复 {} 条）。",
                            summary.imported_count, summary.skipped_duplicates
                        )
                        .into(),
                    );
                    win.set_sub_feedback_kind(1);
                }
                Err(err) => {
                    win.set_sub_feedback(format!("✗ {err}").into());
                    win.set_sub_feedback_kind(2);
                }
            }
        });
    }

    // 验证表单终结点
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_test_form_subscription(move || {
            if let Some(win) = w.upgrade() {
                test_subscription_async(&win, &st, None);
            }
        });
    }

    // 列表按钮：启用 / 验证 / 编辑 / 删除
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_use_subscription(move |id| {
            let Some(win) = w.upgrade() else { return };
            let target = id.to_string();
            let idx = st.borrow().sub_ids.iter().position(|x| x == &target);
            if let Some(i) = idx {
                win.set_active_sub_index(i as i32);
                save_general_now(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_test_list_subscription(move |id| {
            if let Some(win) = w.upgrade() {
                test_subscription_async(&win, &st, Some(id.to_string()));
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_edit_subscription(move |id| {
            let Some(win) = w.upgrade() else { return };
            let sub = st
                .borrow()
                .snapshot
                .as_ref()
                .and_then(|s| s.subscriptions.iter().find(|x| x.id == id.as_str()).cloned());
            if let Some(sub) = sub {
                st.borrow_mut().editing_sub_id = Some(sub.id.clone());
                win.set_sub_name(sub.name.into());
                win.set_sub_endpoint(sub.endpoint.clone().into());
                win.set_sub_key("".into());
                win.set_sub_key_placeholder(format!("留空保持原密钥 ({})", sub.masked_key).into());
                win.set_sub_save_label("更新终结点".into());
                apply_endpoint_preview(&win, &sub.endpoint);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_delete_subscription(move |id| {
            let Some(win) = w.upgrade() else { return };
            let store = st.borrow().ctx.config_store.clone();
            let id_str = id.to_string();
            match delete_subscription(&store, &id_str) {
                Ok(snap) => {
                    apply_settings_snapshot(&win, &st, snap);
                    if st.borrow().editing_sub_id.as_deref() == Some(id_str.as_str()) {
                        clear_sub_editor(&win, &st);
                    }
                    win.set_settings_save_status("已删除指定语音终结点".into());
                }
                Err(err) => {
                    win.set_sub_feedback(format!("✗ {err}").into());
                    win.set_sub_feedback_kind(2);
                }
            }
        });
    }

    // 刷新订阅 / 麦克风 / 通用设置保存 / 断句步进
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_refresh_subscriptions(move || {
            if let Some(win) = w.upgrade() {
                load_settings(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_refresh_microphones(move || {
            if let Some(win) = w.upgrade() {
                load_microphones_async(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        window.on_open_debug_log_folder(move || {
            let Some(win) = w.upgrade() else { return };
            let log_dir = voice_ime_config::store::default_standalone_data_dir().join("logs");
            let result = std::fs::create_dir_all(&log_dir)
                .map_err(|error| error.to_string())
                .and_then(|_| {
                    open_local_directory(&log_dir)
                        .then_some(())
                        .ok_or_else(|| "系统未能打开日志目录".to_string())
                });
            win.set_settings_save_status(match result {
                Ok(()) => format!("已打开日志目录：{}", log_dir.display()).into(),
                Err(error) => format!("打开日志目录失败：{error}").into(),
            });
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_general_settings_changed(move || {
            if let Some(win) = w.upgrade() {
                save_general_now(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_step_end_silence(move |delta| {
            let Some(win) = w.upgrade() else { return };
            let cur = win.get_end_silence_text().trim().parse::<f64>().unwrap_or(0.8);
            let next = ((cur + delta as f64) * 10.0).round() / 10.0;
            let clamped = next.clamp(0.2, 3.0);
            win.set_end_silence_text(format!("{clamped:.1}").into());
            save_general_now(&win, &st);
        });
    }

    // 输入法安装 / 卸载 / 刷新 / UAC 确认
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_request_install(move |install| {
            if let Some(win) = w.upgrade() {
                run_install_async(&win, &st, install, false);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_refresh_install_status(move || {
            if let Some(win) = w.upgrade() {
                refresh_install_status_async(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_uac_cancelled(move || {
            if let Some(win) = w.upgrade() {
                st.borrow_mut().pending_install_mode = None;
                win.set_uac_modal_visible(false);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_uac_confirmed(move || {
            let Some(win) = w.upgrade() else { return };
            let mode = st.borrow_mut().pending_install_mode.take();
            win.set_uac_modal_visible(false);
            if let Some(install) = mode {
                run_install_async(&win, &st, install, true);
            }
        });
    }

    // 语言与翻译回调
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_language_changed(move || {
            if let Some(win) = w.upgrade() {
                save_language_now(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_language_reload(move || {
            if let Some(win) = w.upgrade() {
                load_language(&win, &st);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_language_retry_save(move || {
            if let Some(win) = w.upgrade() {
                save_language_now(&win, &st);
            }
        });
    }

    // 用量统计回调
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_days_changed(move |days| {
            if let Some(win) = w.upgrade() {
                refresh_usage(&win, &st, days.max(1) as u32);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_refresh(move || {
            if let Some(win) = w.upgrade() {
                let d = win.get_usage_days().max(1) as u32;
                refresh_usage(&win, &st, d);
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_hourly_mode_changed(move |by_sentences| {
            if let Some(win) = w.upgrade() {
                if let Some(report) = st.borrow().latest_report.clone() {
                    apply_hourly_chart(&win, &report, by_sentences);
                }
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_session_clicked(move |sid, created| {
            if let Some(win) = w.upgrade() {
                toggle_session_drawer(&win, &st, sid.to_string(), created.to_string());
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_reload_session_text(move || {
            if let Some(win) = w.upgrade() {
                if let Some(sid) = st.borrow().selected_session_id.clone() {
                    load_session_text_page_now(&win, &st, sid, 0);
                }
            }
        });
    }
    {
        let w = window.as_weak();
        let st = Rc::clone(&state);
        window.on_usage_load_more_session_text(move || {
            if let Some(win) = w.upgrade() {
                let (sid, next) = {
                    let s = st.borrow();
                    (s.selected_session_id.clone(), s.next_sequence)
                };
                if let Some(sid) = sid {
                    load_session_text_page_now(&win, &st, sid, next);
                }
            }
        });
    }

    // 触发初始页签数据加载
    apply_endpoint_preview(window, "");
    load_about_changelog(window);
    match initial_tab {
        0 => refresh_usage(window, &state, 7),
        1 => load_language(window, &state),
        3 => load_about_changelog(window),
        _ => load_settings(window, &state),
    }

    state
}

/// 从后台隐藏态瞬间唤醒并切换到指定页签（由安全命名管道唤醒回调在 UI 主线程触发）。
pub fn wake_window_to_tab(win: &ToolsWindow, tab: i32) {
    let clamped = tab.clamp(0, 3);
    win.set_active_tab(clamped);
    win.invoke_main_tab_changed(clamped);
    let _ = win.show();
    win.window().set_minimized(false);
    let _ = win.window().with_winit_window(|ww| {
        ww.focus_window();
    });
}

pub fn load_about_changelog(win: &ToolsWindow) {
    let (raw, source) = load_changelog_markdown();
    let rows: Vec<MdBlockRow> = parse_markdown_blocks(&raw)
        .into_iter()
        .map(|b| MdBlockRow {
            kind: b.kind,
            prefix: b.prefix.into(),
            text: b.text.into(),
        })
        .collect();
    win.set_about_changelog_source(source.into());
    win.set_about_changelog_blocks(ModelRc::new(VecModel::from(rows)));
}

fn apply_endpoint_preview(win: &ToolsWindow, raw: &str) {
    let preview = preview_speech_endpoint(raw);
    win.set_sub_region_hint(preview.hint_text.into());
    let kind = if preview.valid {
        1
    } else if !raw.trim().is_empty() {
        2
    } else {
        0
    };
    win.set_sub_region_hint_kind(kind);
}

fn clear_sub_editor(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    state.borrow_mut().editing_sub_id = None;
    win.set_sub_name("".into());
    win.set_sub_endpoint("".into());
    win.set_sub_key("".into());
    win.set_sub_key_placeholder("填写 Azure Speech 订阅密钥（Windows DPAPI 自动加密存储）".into());
    win.set_sub_save_label("保存终结点".into());
    win.set_sub_feedback("".into());
    apply_endpoint_preview(win, "");
}

pub fn load_settings(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    let store = state.borrow().ctx.config_store.clone();
    match load_settings_snapshot(&store) {
        Ok(snap) => {
            apply_settings_snapshot(win, state, snap);
            win.set_settings_save_status("已加载当前配置（修改后自动保存）".into());
        }
        Err(err) => {
            win.set_settings_save_status(format!("加载配置失败：{err}").into());
        }
    }
    let sheet = win.get_settings_sheet();
    if sheet == 1 && state.borrow().microphones.is_none() {
        load_microphones_async(win, state);
    }
    if sheet == 3 {
        refresh_install_status_async(win, state);
    }
}

fn apply_settings_snapshot(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    snap: SettingsPageSnapshot,
) {
    state.borrow_mut().suppress_general = true;

    let rows: Vec<SubscriptionRow> = snap
        .subscriptions
        .iter()
        .map(|s| SubscriptionRow {
            id: s.id.clone().into(),
            name: s.name.clone().into(),
            endpoint: s.endpoint.clone().into(),
            region: s.region.clone().into(),
            cloud_label: s.cloud_label.clone().into(),
            masked_key: s.masked_key.clone().into(),
            is_active: s.id == snap.active_subscription_id,
            is_china: s.cloud_label.contains("21V"),
        })
        .collect();
    win.set_subscriptions(ModelRc::new(VecModel::from(rows)));

    let (sub_ids, sub_labels, active_idx) = if snap.subscriptions.is_empty() {
        (
            vec![String::new()],
            vec![SharedString::from("尚未添加语音终结点")],
            0i32,
        )
    } else {
        let ids: Vec<String> = snap.subscriptions.iter().map(|s| s.id.clone()).collect();
        let labels: Vec<SharedString> = snap
            .subscriptions
            .iter()
            .map(|s| SharedString::from(s.display_title.as_str()))
            .collect();
        let idx = ids
            .iter()
            .position(|id| id == &snap.active_subscription_id)
            .unwrap_or(0) as i32;
        (ids, labels, idx)
    };
    state.borrow_mut().sub_ids = sub_ids;
    win.set_active_sub_options(ModelRc::new(VecModel::from(sub_labels)));
    win.set_active_sub_index(active_idx);

    render_microphones(win, state, &snap.microphone_device_id);

    win.set_enable_prewarm(snap.enable_prewarm);
    win.set_enable_debug_logging(snap.enable_debug_logging);
    win.set_end_silence_text(format!("{:.1}", snap.end_silence_timeout_seconds).into());
    win.set_filter_particles(snap.filter_modal_particles);
    win.set_can_import_legacy(snap.can_import_legacy);

    state.borrow_mut().snapshot = Some(snap);
    state.borrow_mut().suppress_general = false;
}

fn render_microphones(win: &ToolsWindow, state: &Rc<RefCell<UiState>>, saved_id: &str) {
    let mut devices = state.borrow().microphones.clone().unwrap_or_else(|| {
        vec![AudioDeviceItem {
            device_id: String::new(),
            display_name: "系统默认麦克风".into(),
        }]
    });
    let has_detected = state.borrow().microphones.is_some();
    if !saved_id.is_empty() && !devices.iter().any(|d| d.device_id == saved_id) {
        devices.push(AudioDeviceItem {
            device_id: saved_id.to_string(),
            display_name: if has_detected {
                format!("{saved_id}（当前未连接）")
            } else {
                saved_id.to_string()
            },
        });
    }
    let ids: Vec<String> = devices.iter().map(|d| d.device_id.clone()).collect();
    let labels: Vec<SharedString> = devices
        .iter()
        .map(|d| SharedString::from(d.display_name.as_str()))
        .collect();
    let idx = ids.iter().position(|id| id == saved_id).unwrap_or(0) as i32;
    state.borrow_mut().mic_ids = ids;
    win.set_mic_options(ModelRc::new(VecModel::from(labels)));
    win.set_mic_index(idx);
    if has_detected {
        let phys = state
            .borrow()
            .microphones
            .as_ref()
            .map(|m| m.len().saturating_sub(1))
            .unwrap_or(0);
        win.set_mic_count_status(format!("已检测到 {phys} 个物理输入设备。").into());
    }
}

fn load_microphones_async(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    if state.borrow().loading_mics {
        return;
    }
    state.borrow_mut().loading_mics = true;
    win.set_loading_mics(true);
    win.set_mic_count_status("正在检测麦克风…".into());

    let rt = Arc::clone(&state.borrow().rt);
    let weak = win.as_weak();
    let st_ptr = Rc::downgrade(state);
    // 回到主线程用 Weak<ToolsWindow> + 局部同步更新，跨线程只传 Vec<AudioDeviceItem>
    let _ = st_ptr;
    let saved_mic = state
        .borrow()
        .snapshot
        .as_ref()
        .map(|s| s.microphone_device_id.clone())
        .unwrap_or_default();

    rt.spawn_blocking(move || {
        let list = voice_ime_speech::list_microphone_devices();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = weak.upgrade() {
                let mut devices = list.clone();
                if !saved_mic.is_empty() && !devices.iter().any(|d| d.device_id == saved_mic) {
                    devices.push(AudioDeviceItem {
                        device_id: saved_mic.clone(),
                        display_name: format!("{saved_mic}（当前未连接）"),
                    });
                }
                let labels: Vec<SharedString> = devices
                    .iter()
                    .map(|d| SharedString::from(d.display_name.as_str()))
                    .collect();
                let idx = devices
                    .iter()
                    .position(|d| d.device_id == saved_mic)
                    .unwrap_or(0) as i32;
                win.set_mic_options(ModelRc::new(VecModel::from(labels)));
                win.set_mic_index(idx);
                win.set_mic_count_status(
                    format!("已检测到 {} 个物理输入设备。", list.len().saturating_sub(1)).into(),
                );
                win.set_loading_mics(false);
            }
        });
    });
    state.borrow_mut().loading_mics = false;
}

fn save_general_now(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    if state.borrow().suppress_general {
        return;
    }
    let (store, active_sub_id, mic_id) = {
        let s = state.borrow();
        let sub_idx = win.get_active_sub_index().max(0) as usize;
        let mic_idx = win.get_mic_index().max(0) as usize;
        let active = s.sub_ids.get(sub_idx).cloned().unwrap_or_default();
        let mic = s.mic_ids.get(mic_idx).cloned().unwrap_or_default();
        (s.ctx.config_store.clone(), active, mic)
    };
    let raw_silence = win.get_end_silence_text().trim().parse::<f64>().unwrap_or(0.8);
    let silence = if raw_silence.is_finite() {
        raw_silence.clamp(0.2, 3.0)
    } else {
        0.8
    };
    let update = GeneralSettingsUpdate {
        active_subscription_id: active_sub_id,
        microphone_device_id: mic_id,
        enable_prewarm: win.get_enable_prewarm(),
        enable_debug_logging: win.get_enable_debug_logging(),
        end_silence_timeout_seconds: silence,
        filter_modal_particles: win.get_filter_particles(),
    };
    match save_general_settings(&store, update) {
        Ok(snap) => {
            apply_settings_snapshot(win, state, snap);
            win.set_settings_save_status(format!("已自动保存（{}）", now_hms()).into());
        }
        Err(err) => {
            win.set_settings_save_status(format!("保存失败：{err}").into());
        }
    }
}

fn test_subscription_async(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    list_id: Option<String>,
) {
    if win.get_testing_subscription() {
        return;
    }
    let endpoint = if list_id.is_some() {
        String::new()
    } else {
        win.get_sub_endpoint().to_string()
    };
    let key = if list_id.is_some() {
        String::new()
    } else {
        win.get_sub_key().to_string()
    };
    let name = win.get_sub_name().to_string();
    let saved_id = list_id.or_else(|| state.borrow().editing_sub_id.clone()).or_else(|| {
        if endpoint.trim().is_empty() && key.trim().is_empty() && name.trim().is_empty() {
            state
                .borrow()
                .snapshot
                .as_ref()
                .map(|s| s.active_subscription_id.clone())
                .filter(|id| !id.is_empty())
        } else {
            None
        }
    });

    win.set_testing_subscription(true);
    win.set_sub_feedback("正在请求 STS issueToken 接口验证密钥与区域连通性…".into());
    win.set_sub_feedback_kind(0);

    let ctx = Arc::clone(&state.borrow().ctx);
    let rt = Arc::clone(&state.borrow().rt);
    let weak = win.as_weak();
    rt.spawn(async move {
        let result = test_subscription(
            &ctx.config_store,
            ctx.sts_cache(),
            saved_id,
            endpoint,
            key,
        )
        .await;
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = weak.upgrade() {
                match result {
                    Ok(res) => {
                        let prefix = if res.valid { "✓" } else { "✗" };
                        win.set_sub_feedback(format!("{prefix} {}", res.message).into());
                        win.set_sub_feedback_kind(if res.valid { 1 } else { 2 });
                    }
                    Err(err) => {
                        win.set_sub_feedback(format!("✗ {err}").into());
                        win.set_sub_feedback_kind(2);
                    }
                }
                win.set_testing_subscription(false);
            }
        });
    });
}

fn apply_install_summary(
    win: &ToolsWindow,
    summary: voice_ime_win32::InstallStateSummary,
    op_feedback: Option<(String, i32)>,
) {
    win.set_install_status_text(summary.status_text.into());
    win.set_version_label(summary.version_text.into());
    win.set_can_manage_install(summary.is_windows);
    win.set_install_dir_text(summary.install_dir.into());
    let short_hash = if summary.package_hash.len() > 24 {
        format!("{}…", &summary.package_hash[..16])
    } else {
        summary.package_hash
    };
    win.set_install_hash_text(short_hash.into());
    win.set_install_autostart_enabled(summary.autostart_enabled);
    win.set_install_autostart_text(summary.autostart_command.into());
    win.set_install_last_checked(format!("更新于 {}", now_hms()).into());

    let files: Vec<DeployedFileRow> = summary
        .files
        .into_iter()
        .map(|f| DeployedFileRow {
            name: f.name.into(),
            status_text: if f.exists { "正常" } else { "缺失" }.into(),
            exists: f.exists,
            size_text: if f.exists {
                format_bytes(f.size_bytes)
            } else {
                "—".into()
            }
            .into(),
            modified_text: format_epoch_local(f.modified_epoch_secs).into(),
        })
        .collect();
    win.set_deployed_files(ModelRc::new(VecModel::from(files)));

    if let Some((msg, kind)) = op_feedback {
        win.set_install_op_message(msg.into());
        win.set_install_op_kind(kind);
    }
}

fn refresh_install_status_async(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    win.set_install_op_message("正在查询本机注册状态与组件文件…".into());
    win.set_install_op_kind(0);
    let installer = state.borrow().ctx.installer.clone();
    let rt = Arc::clone(&state.borrow().rt);
    let weak = win.as_weak();
    rt.spawn_blocking(move || {
        let summary = query_installation_status(&installer);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = weak.upgrade() {
                let total = summary.files.len();
                let ok_count = summary.files.iter().filter(|f| f.exists).count();
                let msg = format!(
                    "已刷新（{}）· 检测到 {ok_count}/{total} 个核心文件，登录静默自启：{}。",
                    now_hms(),
                    if summary.autostart_enabled { "已开启" } else { "未开启" }
                );
                apply_install_summary(&win, summary, Some((msg, 1)));
            }
        });
    });
}

fn run_install_async(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    install: bool,
    confirmed_elevation: bool,
) {
    if win.get_install_busy() {
        return;
    }
    win.set_install_busy(true);
    win.set_install_op_message("".into());
    win.set_install_op_kind(0);
    state.borrow_mut().pending_install_mode = Some(install);

    let installer = state.borrow().ctx.installer.clone();
    let rt = Arc::clone(&state.borrow().rt);
    let weak = win.as_weak();
    rt.spawn(async move {
        let res = run_installation_action(&installer, install, confirmed_elevation).await;
        let summary = if !res.requires_elevation {
            Some(query_installation_status(&installer))
        } else {
            None
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = weak.upgrade() {
                win.set_install_busy(false);
                if res.requires_elevation {
                    win.set_uac_modal_title(
                        if install {
                            "安装 / 修复输入法需要管理员权限"
                        } else {
                            "卸载输入法需要管理员权限"
                        }
                        .into(),
                    );
                    win.set_uac_modal_visible(true);
                    return;
                }
                let kind = if res.succeeded { 1 } else { 2 };
                let msg = format!(
                    "{} {}（{}）",
                    if res.succeeded { "✓" } else { "✗" },
                    res.message,
                    now_hms()
                );
                if let Some(st) = summary {
                    apply_install_summary(&win, st, Some((msg, kind)));
                } else {
                    win.set_install_op_message(msg.into());
                    win.set_install_op_kind(kind);
                }
            }
        });
    });
}

// ==================== 语言与翻译页 ====================

pub fn load_language(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    let store = state.borrow().ctx.config_store.clone();
    match load_language_snapshot(&store) {
        Ok(snap) => {
            apply_language_snapshot(win, state, snap);
            win.set_lang_show_retry(false);
            win.set_lang_save_status("已加载已保存设置 · 修改后自动保存，下次录音生效".into());
        }
        Err(err) => {
            win.set_lang_save_status(format!("读取语言配置失败：{err}").into());
        }
    }
}

fn apply_language_snapshot(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    snap: LanguagePageSnapshot,
) {
    state.borrow_mut().suppress_language = true;
    let src_codes: Vec<String> = snap.source_languages.iter().map(|o| o.code.clone()).collect();
    let src_labels: Vec<SharedString> = snap
        .source_languages
        .iter()
        .map(|o| SharedString::from(o.name.as_str()))
        .collect();
    let tgt_codes: Vec<String> = snap.target_languages.iter().map(|o| o.code.clone()).collect();
    let tgt_labels: Vec<SharedString> = snap
        .target_languages
        .iter()
        .map(|o| SharedString::from(o.name.as_str()))
        .collect();

    let src_idx = src_codes
        .iter()
        .position(|c| c.eq_ignore_ascii_case(&snap.recognition_language))
        .unwrap_or(0) as i32;
    let tgt_idx = tgt_codes
        .iter()
        .position(|c| c.eq_ignore_ascii_case(&snap.target_language))
        .unwrap_or(0) as i32;

    state.borrow_mut().source_codes = src_codes;
    state.borrow_mut().target_codes = tgt_codes;

    win.set_lang_source_options(ModelRc::new(VecModel::from(src_labels)));
    win.set_lang_target_options(ModelRc::new(VecModel::from(tgt_labels)));
    win.set_lang_source_index(src_idx);
    win.set_lang_enable_translation(snap.enable_translation);
    win.set_lang_target_index(tgt_idx);
    state.borrow_mut().suppress_language = false;
}

fn save_language_now(win: &ToolsWindow, state: &Rc<RefCell<UiState>>) {
    if state.borrow().suppress_language {
        return;
    }
    let (store, draft) = {
        let s = state.borrow();
        let src_idx = win.get_lang_source_index().max(0) as usize;
        let tgt_idx = win.get_lang_target_index().max(0) as usize;
        let draft = LanguageDraft {
            recognition_language: s
                .source_codes
                .get(src_idx)
                .cloned()
                .unwrap_or_else(|| "auto".into()),
            enable_translation: win.get_lang_enable_translation(),
            target_language: s
                .target_codes
                .get(tgt_idx)
                .cloned()
                .unwrap_or_else(|| "en-US".into()),
        };
        (s.ctx.config_store.clone(), draft)
    };
    match save_language_draft(&store, draft) {
        Ok(_) => {
            win.set_lang_show_retry(false);
            win.set_lang_save_status(format!("已自动保存（{}）· 下次录音生效", now_hms()).into());
        }
        Err(err) => {
            win.set_lang_show_retry(true);
            win.set_lang_save_status(format!("保存失败：{err}").into());
        }
    }
}

// ==================== 用量统计页 ====================

pub fn refresh_usage(win: &ToolsWindow, state: &Rc<RefCell<UiState>>, days: u32) {
    state.borrow_mut().selected_session_id = None;
    state.borrow_mut().next_sequence = 0;
    state.borrow_mut().utterances_acc.clear();
    win.set_usage_selected_session_id("".into());

    let svc = state.borrow().ctx.report_service.clone();
    match load_usage_report(&svc, days) {
        Ok(report) => {
            apply_usage_report(win, state, report);
        }
        Err(err) => {
            win.set_usage_report_ready(false);
            win.set_usage_status_banner(err.into());
            win.set_usage_status_is_error(true);
            win.set_usage_footer_status("读取失败 · 未修改数据，也未中断语音会话".into());
        }
    }
}

fn apply_usage_report(win: &ToolsWindow, state: &Rc<RefCell<UiState>>, report: UsageReport) {
    win.set_usage_range_caption(
        format!(
            "{} — {}",
            report.start_date.replace('-', "."),
            report.end_date.replace('-', ".")
        )
        .into(),
    );
    win.set_usage_footer_status(
        format!(
            "更新于 {} · 汇总不读取正文 · 选中会话自动展开已保存原文",
            report.captured_at_time
        )
        .into(),
    );

    match report.availability {
        ReportAvailability::DatabaseMissing => {
            win.set_usage_report_ready(false);
            win.set_usage_status_is_error(false);
            win.set_usage_status_banner(
                "还没有本地用量数据库。使用语音输入后，点击刷新即可查看；报表不会主动创建数据库。"
                    .into(),
            );
            state.borrow_mut().latest_report = Some(report);
            return;
        }
        ReportAvailability::SchemaMissing => {
            win.set_usage_report_ready(false);
            win.set_usage_status_is_error(false);
            win.set_usage_status_banner(
                "当前数据库尚未包含输入法用量表。请使用语音输入后刷新；报表不会主动迁移数据库。"
                    .into(),
            );
            state.borrow_mut().latest_report = Some(report);
            return;
        }
        ReportAvailability::Ready => {}
    }

    if report.matching_sessions == 0 && report.utterances == 0 {
        win.set_usage_status_is_error(false);
        win.set_usage_status_banner(
            "这段时间还没有语音输入记录。按 F8 开始一次语音输入，让表达留下刻度。".into(),
        );
    } else {
        win.set_usage_status_banner("".into());
    }
    win.set_usage_report_ready(true);

    // 概览指标
    win.set_usage_chars_value(format_number(report.characters).into());
    win.set_usage_duration_value(format_duration(report.recording_milliseconds).into());
    win.set_usage_sessions_value(format_number(report.session_count).into());
    win.set_usage_utterances_value(format_number(report.utterances).into());

    if let Some(ref prev) = report.previous_period {
        win.set_usage_chars_compare(prev.characters_change_label.clone().into());
        win.set_usage_chars_up(report.characters > prev.characters);
        win.set_usage_duration_compare(prev.recording_change_label.clone().into());
        win.set_usage_duration_up(report.recording_milliseconds > prev.recording_milliseconds);
        win.set_usage_sessions_compare(prev.sessions_change_label.clone().into());
        win.set_usage_sessions_up(report.session_count > prev.sessions);
        win.set_usage_compare_caption(
            format!(
                "对比上期 {} — {} · 等长完整自然日",
                prev.start_date, prev.end_date
            )
            .into(),
        );
    } else {
        win.set_usage_chars_compare("".into());
        win.set_usage_duration_compare("".into());
        win.set_usage_sessions_compare("".into());
        win.set_usage_compare_caption("".into());
    }

    let cols = report.days.len();
    win.set_usage_active_days_text(format!("{} / {} 天", report.active_days, cols).into());
    win.set_usage_longest_streak_text(format!("{} 天", report.longest_active_streak).into());
    win.set_usage_daily_avg_text(format!("{:.1} 字", report.daily_average_characters).into());
    win.set_usage_daily_streak_runs_text(
        format!(
            "{} 天 · {} 段",
            report.longest_active_streak,
            report.active_runs.len()
        )
        .into(),
    );

    // 每日趋势柱状图
    let peak = report.days.iter().map(|d| d.characters).max().unwrap_or(0);
    win.set_usage_daily_peak_label(format!("最高 {} 字 / 天", format_number(peak)).into());
    win.set_usage_daily_show_top_values(cols <= 7);
    let daily_bars: Vec<BarItem> = report
        .days
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let show_label = cols <= 7 || idx % 5 == 0 || idx + 1 == cols;
            let ratio = if peak == 0 {
                0.0
            } else {
                (d.characters as f32 / peak as f32).clamp(0.0, 1.0)
            };
            BarItem {
                label: if show_label {
                    d.short_date.clone().into()
                } else {
                    "".into()
                },
                top_value: format_number(d.characters).into(),
                ratio,
                has_value: d.characters > 0,
                tooltip: format!(
                    "{} · 定稿 {} 字 / {} 句 · 会话 {} 次",
                    d.date,
                    format_number(d.characters),
                    format_number(d.utterances),
                    format_number(d.sessions)
                )
                .into(),
            }
        })
        .collect();
    win.set_usage_daily_bars(ModelRc::new(VecModel::from(daily_bars)));

    // 24 小时分布
    apply_hourly_chart(win, &report, win.get_usage_hourly_by_sentences());

    // 统计分布
    win.set_usage_length_buckets(build_dist_model(&report.sentence_lengths, report.utterances));
    win.set_usage_outcome_buckets(build_dist_model(&report.outcomes, report.session_count));

    // 会话列表
    let count_label = if report.matching_sessions > report.sessions.len() as i64 {
        format!(
            "最近 {} / 共 {} 条",
            report.sessions.len(),
            format_number(report.matching_sessions)
        )
    } else {
        format!("共 {} 条", format_number(report.matching_sessions))
    };
    win.set_usage_sessions_count_label(count_label.into());
    apply_sessions_model(win, &report, None);

    state.borrow_mut().latest_report = Some(report);
}

fn apply_hourly_chart(win: &ToolsWindow, report: &UsageReport, by_sentences: bool) {
    let peak = report
        .hours
        .iter()
        .map(|h| if by_sentences { h.utterances } else { h.characters })
        .max()
        .unwrap_or(0);
    let bars: Vec<BarItem> = report
        .hours
        .iter()
        .map(|h| {
            let val = if by_sentences { h.utterances } else { h.characters };
            let ratio = if peak == 0 {
                0.0
            } else {
                (val as f32 / peak as f32).clamp(0.0, 1.0)
            };
            let label = if h.hour % 3 == 0 || h.hour == 23 {
                format!("{:02}", h.hour)
            } else {
                String::new()
            };
            BarItem {
                label: label.into(),
                top_value: "".into(),
                ratio,
                has_value: val > 0,
                tooltip: format!(
                    "{:02}:00–{:02}:59 · {} 字 / {} 句",
                    h.hour,
                    h.hour,
                    format_number(h.characters),
                    format_number(h.utterances)
                )
                .into(),
            }
        })
        .collect();
    win.set_usage_hourly_bars(ModelRc::new(VecModel::from(bars)));
    win.set_usage_hourly_peak_hint(
        format!(
            "最高 {} {} / 小时 · 悬停同时查看字数与句数",
            format_number(peak),
            if by_sentences { "句" } else { "字" }
        )
        .into(),
    );
}

fn build_dist_model(
    buckets: &[voice_ime_storage::ReportBucket],
    total: i64,
) -> ModelRc<DistItem> {
    let items: Vec<DistItem> = buckets
        .iter()
        .filter(|b| {
            !(b.count == 0 && matches!(b.key.as_str(), "zero" | "interrupted" | "other"))
        })
        .map(|b| {
            let ratio = if total == 0 {
                0.0
            } else {
                (b.count as f32 / total as f32).clamp(0.0, 1.0)
            };
            let pct = (ratio * 100.0).round() as i64;
            DistItem {
                label: b.label.clone().into(),
                value_text: format!("{} · {}%", format_number(b.count), pct).into(),
                ratio,
            }
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

fn apply_sessions_model(win: &ToolsWindow, report: &UsageReport, selected_id: Option<&str>) {
    let rows: Vec<SessionRow> = report
        .sessions
        .iter()
        .map(|s| SessionRow {
            session_id: s.session_id.clone().into(),
            created_display: s.created_at_display.clone().into(),
            created_full: s.created_at_full.clone().into(),
            characters_text: format_number(s.characters).into(),
            utterances_text: format_number(s.utterances).into(),
            duration_text: if s.duration_belongs_to_range {
                format_duration(s.recording_milliseconds).into()
            } else {
                "—（范围外）".into()
            },
            state_label: s.state_label.clone().into(),
            is_selected: selected_id == Some(s.session_id.as_str()),
        })
        .collect();
    win.set_usage_sessions(ModelRc::new(VecModel::from(rows)));
}

fn toggle_session_drawer(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    sid: String,
    created_full: String,
) {
    let already_selected = state.borrow().selected_session_id.as_deref() == Some(sid.as_str());
    if already_selected {
        state.borrow_mut().selected_session_id = None;
        state.borrow_mut().utterances_acc.clear();
        win.set_usage_selected_session_id("".into());
        if let Some(report) = state.borrow().latest_report.clone() {
            apply_sessions_model(win, &report, None);
        }
        return;
    }

    state.borrow_mut().selected_session_id = Some(sid.clone());
    state.borrow_mut().next_sequence = 0;
    state.borrow_mut().utterances_acc.clear();
    win.set_usage_selected_session_id(sid.clone().into());
    win.set_usage_selected_session_created(created_full.into());
    if let Some(report) = state.borrow().latest_report.clone() {
        apply_sessions_model(win, &report, Some(&sid));
    }
    load_session_text_page_now(win, state, sid, 0);
}

fn load_session_text_page_now(
    win: &ToolsWindow,
    state: &Rc<RefCell<UiState>>,
    sid: String,
    after_seq: i64,
) {
    let svc = state.borrow().ctx.report_service.clone();
    if after_seq == 0 {
        state.borrow_mut().utterances_acc.clear();
    }
    match load_session_text_page(&svc, &sid, after_seq) {
        Ok(page) => {
            state.borrow_mut().next_sequence = page.next_sequence;
            win.set_usage_session_has_more(page.has_more);
            if page.entries.is_empty() {
                win.set_usage_session_text_status(
                    if after_seq == 0 {
                        "此会话暂无识别定稿记录。"
                    } else {
                        "此会话已没有更多识别记录。"
                    }
                    .into(),
                );
            } else {
                win.set_usage_session_text_status("".into());
                let mut s = state.borrow_mut();
                for entry in page.entries {
                    let (body, is_missing) = match entry.original_text {
                        None => (
                            "当时未保存识别原文；现在开启保存也无法补回。".to_string(),
                            true,
                        ),
                        Some(t) if t.is_empty() => ("（空文本）".to_string(), false),
                        Some(t) => (t, false),
                    };
                    s.utterances_acc.push(UtteranceRow {
                        meta: format!(
                            "第 {} 句 · {} · 定稿 {} 字",
                            entry.sequence,
                            entry.finalized_at_full,
                            format_number(entry.characters)
                        )
                        .into(),
                        body: body.into(),
                        is_missing,
                    });
                }
                let list = s.utterances_acc.clone();
                drop(s);
                win.set_usage_session_utterances(ModelRc::new(VecModel::from(list)));
            }
        }
        Err(err) => {
            win.set_usage_session_text_status(format!("读取原文失败：{err}").into());
            win.set_usage_session_has_more(false);
        }
    }
}
