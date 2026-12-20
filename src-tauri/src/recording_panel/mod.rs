//! 主窗口拥有录音状态和结束操作。浮窗只接收展示快照,不持有笔记或转写内容。
pub(crate) mod screen;

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

const LABEL: &str = "recording-panel";
const WIDTH: f64 = 254.0;
const COMPACT: f64 = 52.0;
const EXPANDED: f64 = 84.0;

// 没有托盘时关主窗口即退出，不能让隐藏的浮窗把进程留在后台。
pub fn destroy(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.destroy();
    }
}

#[derive(Serialize)]
pub struct Sample {
    locked: Option<bool>,
    unlocks: u32,
    audio: &'static str,
}

#[tauri::command]
pub async fn sample_recording_presence(
    window: WebviewWindow,
    state: State<'_, crate::AppState>,
) -> Result<Sample, String> {
    if window.label() != "main" {
        return Err("main window only".into());
    }
    let (locked, unlocks) = screen::sample();
    let session = state.session.lock().map_err(|e| e.to_string())?;
    let audio = session
        .as_ref()
        .map_or("missing", |s| s.handle.speech_activity.take());
    Ok(Sample {
        locked,
        unlocks,
        audio,
    })
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    token: String,
    elapsed_ms: u64,
    paused: bool,
    display: String,
}

static CURRENT: Mutex<Option<Panel>> = Mutex::new(None);

// 第一次建窗时脚本还没加载,先订阅事件再读取这份快照。
#[tauri::command]
pub fn recording_panel_state() -> Option<Panel> {
    CURRENT.lock().unwrap().clone()
}

fn build(app: &AppHandle, height: f64) -> tauri::Result<WebviewWindow> {
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(LABEL.into()))
        .title("Voice Notes")
        .inner_size(WIDTH, height)
        .decorations(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .accept_first_mouse(true)
        .visible(false);
    if let Some(monitor) = app.primary_monitor()? {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let origin = area.position.to_logical::<f64>(scale);
        let size = area.size.to_logical::<f64>(scale);
        builder = builder.position(origin.x + (size.width - WIDTH - 20.).max(0.), origin.y + 52.);
    }
    builder.build()
}

// async 避免 Windows 在同步 IPC 回调内创建 WebView2 窗口。主窗口串行提交展示变化。
#[tauri::command]
pub async fn sync_recording_panel(
    app: AppHandle,
    window: WebviewWindow,
    panel: Option<Panel>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("main window only".into());
    }
    *CURRENT.lock().unwrap() = panel.clone();
    let existing = app.get_webview_window(LABEL);
    let Some(data) = panel else {
        if let Some(w) = existing {
            w.hide().map_err(|e| e.to_string())?;
            w.emit_to(LABEL, "recording-panel-update", None::<Panel>)
                .map_err(|e| e.to_string())?;
        }
        return Ok(());
    };
    let height = if data.display == "compact" {
        COMPACT
    } else {
        EXPANDED
    };
    let w = match existing {
        Some(w) => {
            w.set_size(LogicalSize::new(WIDTH, height))
                .map_err(|e| e.to_string())?;
            w
        }
        None => build(&app, height).map_err(|e| e.to_string())?,
    };
    w.emit_to(LABEL, "recording-panel-update", data)
        .map_err(|e| e.to_string())?;
    if !w.is_visible().map_err(|e| e.to_string())? {
        w.show().map_err(|e| e.to_string())?;
    }
    Ok(())
}
