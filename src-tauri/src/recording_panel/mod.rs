//! 录音控制由主窗口执行。仅用户展开时传递最近两句转写，收起或隐藏即清除。
pub(crate) mod screen;

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

const LABEL: &str = "recording-panel";
// 和 recording-panel 页面一致，四周各留 12px 的透明阴影区。
const PADDING: f64 = 24.0;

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
    lines: Option<Vec<PanelLine>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PanelLine {
    speaker: String,
    start_ms: Option<u64>,
    text: String,
}

impl Panel {
    fn size(&self) -> LogicalSize<f64> {
        let (mut width, mut height): (f64, f64) = if self.lines.is_some() {
            (410., 222.)
        } else {
            let hours = self.elapsed_ms / 3_600_000;
            let extra = if hours == 0 {
                0.
            } else {
                22. + 10. * hours.ilog10() as f64
            };
            (168. + extra, 44.)
        };
        // 提醒独立放在下方，不移动录音按钮或自动展开转写。
        if self.display != "compact" {
            width = width.max(300.);
            height += 40.;
        }
        LogicalSize::new(width + PADDING, height + PADDING)
    }
}

static CURRENT: Mutex<Option<Panel>> = Mutex::new(None);

// 第一次建窗时脚本还没加载,先订阅事件再读取这份快照。
#[tauri::command]
pub fn recording_panel_state() -> Option<Panel> {
    CURRENT.lock().unwrap().clone()
}

fn build(app: &AppHandle, size: LogicalSize<f64>) -> tauri::Result<WebviewWindow> {
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(LABEL.into()))
        .title("Voice Notes")
        .inner_size(size.width, size.height)
        .decorations(false)
        .transparent(true)
        .shadow(false)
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
        let work = area.size.to_logical::<f64>(scale);
        builder = builder.position(
            origin.x + (work.width - size.width - 20.).max(0.),
            origin.y + 52.,
        );
    }
    builder.build()
}

// 展开/收起以右上角为锚点。拖到屏幕边缘后也保证操作区在当前屏幕内。
fn resize(window: &WebviewWindow, size: LogicalSize<f64>) -> tauri::Result<()> {
    let before = window.outer_size()?;
    let after = size.to_physical::<u32>(window.scale_factor()?);
    if before == after {
        return Ok(());
    }
    let pos = window.outer_position()?;
    let mut x = pos.x + before.width as i32 - after.width as i32;
    let mut y = pos.y;
    if let Some(monitor) = window.current_monitor()? {
        let area = monitor.work_area();
        let left = area.position.x;
        let top = area.position.y;
        x = x.clamp(
            left,
            left + area.size.width.saturating_sub(after.width) as i32,
        );
        y = y.clamp(
            top,
            top + area.size.height.saturating_sub(after.height) as i32,
        );
    }
    window.set_size(after)?;
    window.set_position(PhysicalPosition::new(x, y))
}

// 仅在用户点「返回主窗口」时恢复原窗口。
#[tauri::command]
pub async fn show_recording_main(window: WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("main window only".into());
    }
    #[cfg(target_os = "macos")]
    let was_minimized = window.is_minimized().map_err(|e| e.to_string())?;
    window.unminimize().map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    // macOS 从 Dock 恢复有异步动画。窗口仍处于最小化或不可见时，Tao 会忽略焦点请求。
    #[cfg(target_os = "macos")]
    if was_minimized {
        for _ in 0..24 {
            if !window.is_minimized().map_err(|e| e.to_string())?
                && window.is_visible().map_err(|e| e.to_string())?
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
    window.set_focus().map_err(|e| e.to_string())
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
    let size = data.size();
    let w = match existing {
        Some(w) => {
            resize(&w, size).map_err(|e| e.to_string())?;
            w
        }
        None => build(&app, size).map_err(|e| e.to_string())?,
    };
    w.emit_to(LABEL, "recording-panel-update", data)
        .map_err(|e| e.to_string())?;
    if !w.is_visible().map_err(|e| e.to_string())? {
        w.show().map_err(|e| e.to_string())?;
    }
    Ok(())
}
