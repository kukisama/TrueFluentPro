//! 报表与状态栏文本格式化工具（与原 Web 版 `api.js` 口径完全一致）。

use chrono::{DateTime, Local, TimeZone};

pub fn format_number(value: i64) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_duration(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours} 小时 {mins} 分")
    } else if mins > 0 {
        format!("{mins} 分 {secs} 秒")
    } else {
        format!("{secs} 秒")
    }
}

pub fn now_hms() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_epoch_local(epoch_secs: Option<u64>) -> String {
    let Some(secs) = epoch_secs else {
        return "—".into();
    };
    let Ok(secs_i64) = i64::try_from(secs) else {
        return "—".into();
    };
    match Local.timestamp_opt(secs_i64, 0).single() {
        Some(dt) => {
            let dt: DateTime<Local> = dt;
            dt.format("%Y-%m-%d %H:%M:%S").to_string()
        }
        None => "—".into(),
    }
}
