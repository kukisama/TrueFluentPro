// Windows 发布构建隐藏控制台黑框
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing_subscriber::{filter::Targets, prelude::*};

use voice_ime_config::{ConfigStore, RuntimeConfigCache};
use voice_ime_daemon::{
    serve_duplex_peer, OnDemandTauriToolsLauncher, SharedDaemonActor, ToolsWindowLauncher,
};
use voice_ime_protocol::StandaloneIdentityContract;
use voice_ime_speech::UspSpeechEngineFactory;
use voice_ime_storage::{default_usage_db_path, UsageWriterService};
use voice_ime_win32::{
    current_process_identity, execute_elevated_worker_from_cli, maintenance_lock_path,
    standalone_local_data_dir, ExclusiveFileLock, HostReceipt, MaintenanceGate, NoopToolbarDriver,
    ToolbarDriver, VoiceImeInstaller, Win32NativeToolbarDriver, Win32PeerVerifier,
};

// The actor is serial. Keep capacity for concurrent pipe/TLS work without
// allocating an idle worker per logical CPU; WASAPI and SQLite have their own threads.
#[tokio::main(worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // 1. 管理员维护提权子进程分流（不初始化日志/语音/管道，执行完立即退出）
    if args.first().map(|s| s.as_str()) == Some("--maintenance-worker") {
        let code = execute_elevated_worker_from_cli(&args).await;
        std::process::exit(code);
    }

    let config_store = ConfigStore::default_store();
    let debug_enabled = config_store
        .load_readonly()
        .map(|config| config.enable_debug_logging)
        .unwrap_or(true);
    let data_dir = standalone_local_data_dir();
    let log_path = prepare_diagnostic_log(&data_dir, debug_enabled);
    let debug_config_path = config_store.path().to_path_buf();
    let filter = std::env::var("RUST_LOG").ok()
        .and_then(|value| value.parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(tracing::Level::WARN)
            .with_target("TrueFluentVoiceImeHost", tracing::Level::INFO)
            .with_target("voice_ime_daemon", tracing::Level::INFO)
            .with_target("voice_ime_win32", tracing::Level::INFO));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || DiagnosticWriter::open(&debug_config_path, &log_path)))
        .with(filter)
        .init();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), pid = std::process::id(), "语音输入法后台启动");

    // 2. 标准共享语音守护进程模式 (`--daemon` 或默认无参启动)
    if !args.is_empty() && !(args.len() == 1 && args[0] == "--daemon") {
        std::process::exit(2);
    }

    let code = run_shared_daemon().await;
    std::process::exit(code);
}

async fn run_shared_daemon() -> i32 {
    let Ok(identity) = current_process_identity() else {
        return 1;
    };
    let Ok(gate_path) = maintenance_lock_path() else {
        return 1;
    };
    let maintenance = MaintenanceGate::new(gate_path);
    if maintenance.is_active() {
        tracing::info!("检测到维护锁，后台正常退出");
        return 0;
    }

    let data_dir = standalone_local_data_dir();
    let owner_lock_path = data_dir.join(format!("owner-{}.lock", identity.session_id));
    let owner_lock = match ExclusiveFileLock::try_acquire(&owner_lock_path) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            tracing::info!(session_id = identity.session_id, "同一会话已有后台实例");
            return 0;
        }
        Err(error) => {
            tracing::error!(%error, "无法获取后台单实例锁");
            return 1;
        }
    };

    if maintenance.is_active() {
        drop(owner_lock);
        return 0;
    }

    let receipt_path = match HostReceipt::record_current(&data_dir) {
        Ok(path) => path,
        Err(error) => {
            tracing::error!(%error, "无法创建后台回执");
            return 1;
        }
    };
    if maintenance.is_active() {
        let _ = std::fs::remove_file(receipt_path);
        return 0;
    }

    let config_cache = Arc::new(RuntimeConfigCache::new(ConfigStore::default_store()));
    let speech_factory = Arc::new(UspSpeechEngineFactory::default());
    let verifier = Arc::new(Win32PeerVerifier::new(
        identity.session_id,
        identity.sid.clone(),
    ));
    let tools_launcher: Arc<dyn ToolsWindowLauncher> =
        Arc::new(OnDemandTauriToolsLauncher::from_current_exe());

    let usage = Arc::new(UsageWriterService::spawn(
        default_usage_db_path(),
        identity.session_id.to_string(),
    ));

    let (toolbar_tx, toolbar_rx) = mpsc::unbounded_channel();
    let installer = VoiceImeInstaller::from_current_exe();
    let dll_path = installer.packaged_native_dll(VoiceImeInstaller::current_arch_folder());

    let toolbar: Arc<dyn ToolbarDriver> = if dll_path.exists() {
        tracing::info!(dll = %dll_path.display(), "发现原生悬浮条组件");
        match Win32NativeToolbarDriver::spawn_nonblocking(dll_path, toolbar_tx) {
            Ok((driver, ready_rx)) => {
                tokio::spawn(async move {
                    if let Ok(Err(e)) = ready_rx.await {
                        tracing::warn!(%e, "原生悬浮条后台初始化失败，保持无窗口后台模式");
                    }
                });
                Arc::new(driver)
            }
            Err(e) => {
                tracing::warn!(%e, "原生悬浮条启动失败，回退无窗口后台模式");
                Arc::new(NoopToolbarDriver)
            }
        }
    } else {
        tracing::error!(dll = %dll_path.display(), "未找到原生悬浮条组件，进入无窗口后台模式");
        Arc::new(NoopToolbarDriver)
    };

    let (daemon_handle, mut actor_join) = SharedDaemonActor::spawn(
        config_cache,
        speech_factory,
        verifier,
        toolbar,
        tools_launcher,
        Some(usage),
        maintenance,
        Some(data_dir.join("microphone.lock")),
        toolbar_rx,
    );

    let pipe_name = StandaloneIdentityContract::shared_pipe_name(identity.session_id, &identity.sid);
    tracing::info!(session_id = identity.session_id, "后台初始化完成，开始监听输入法客户端");
    let mut accept_task = spawn_pipe_accept_loop(pipe_name, identity.sid, daemon_handle.clone());

    tokio::select! {
        _ = &mut actor_join => accept_task.abort(),
        _ = &mut accept_task => {
            daemon_handle.shutdown().await;
            let _ = actor_join.await;
        }
    }

    let _ = std::fs::remove_file(receipt_path);
    drop(owner_lock);
    0
}

const MAX_DIAGNOSTIC_LOG_BYTES: u64 = 4 * 1024 * 1024;

fn prepare_diagnostic_log(data_dir: &Path, enabled: bool) -> PathBuf {
    let log_dir = data_dir.join("logs");
    let log_path = log_dir.join("host.log");
    if !enabled {
        return log_path;
    }
    let _ = fs::create_dir_all(&log_dir);
    if fs::metadata(&log_path).map(|meta| meta.len()).unwrap_or(0) >= MAX_DIAGNOSTIC_LOG_BYTES {
        let previous = log_dir.join("host.previous.log");
        let _ = fs::remove_file(&previous);
        let _ = fs::rename(&log_path, previous);
    }
    log_path
}

struct DiagnosticWriter(Option<File>);

impl DiagnosticWriter {
    fn open(config_path: &Path, path: &Path) -> Self {
        if !diagnostic_logging_enabled(config_path) {
            return Self(None);
        }
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        Self(OpenOptions::new().create(true).append(true).open(path).ok())
    }
}

fn diagnostic_logging_enabled(config_path: &Path) -> bool {
    fs::read(config_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value.get("enableDebugLogging").and_then(|flag| flag.as_bool()))
        .unwrap_or(true)
}

impl Write for DiagnosticWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.0.as_mut() {
            Some(file) => file.write(buf),
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(windows)]
fn spawn_pipe_accept_loop(
    pipe_name: String,
    user_sid: String,
    daemon: voice_ime_daemon::SharedDaemonHandle,
) -> tokio::task::JoinHandle<()> {
    use voice_ime_win32::pipe_server::windows_pipe::{
        create_secure_pipe_instance, query_pipe_client_pid,
    };

    tokio::spawn(async move {
        let mut first = true;
        loop {
            let Ok(permit) = Arc::clone(daemon.slots()).acquire_owned().await else {
                break;
            };
            let server = match create_secure_pipe_instance(&pipe_name, &user_sid, first) {
                Ok(s) => {
                    first = false;
                    s
                }
                Err(_) => break,
            };
            if server.connect().await.is_err() {
                drop(permit);
                continue;
            }
            let Some(client_pid) = query_pipe_client_pid(&server) else {
                drop(permit);
                continue;
            };
            let (reader, writer) = tokio::io::split(server);
            let h = daemon.clone();
            tokio::spawn(async move {
                serve_duplex_peer(reader, writer, client_pid, h).await;
                drop(permit);
            });
        }
    })
}

#[cfg(not(windows))]
fn spawn_pipe_accept_loop(
    _pipe_name: String,
    _user_sid: String,
    _daemon: voice_ime_daemon::SharedDaemonHandle,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        std::future::pending::<()>().await;
    })
}
