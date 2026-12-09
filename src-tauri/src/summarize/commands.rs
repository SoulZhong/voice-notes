//! AI 梳理的 Tauri 命令。不往上游的 `AppState` 里加字段:每次按需打开 skill 库、
//! 现读设置,以后同步上游时冲突最少。调模型的命令放阻塞线程池。

use super::{RunMeta, SkillInfo, SkillLib, NEW_SKILL_TEMPLATE};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

fn e<E: std::fmt::Display>(err: E) -> String {
    format!("{err:#}")
}

fn lib(app: &AppHandle) -> Result<SkillLib, String> {
    Ok(SkillLib::new(&crate::data_root(app).map_err(e)?))
}

fn note_dir(app: &AppHandle, note_id: &str) -> Result<PathBuf, String> {
    crate::store::validate_note_id(note_id).map_err(e)?;
    let d = crate::notes_dir(app).map_err(e)?.join(note_id);
    if !d.is_dir() {
        return Err(format!("没有这篇笔记: {note_id}"));
    }
    Ok(d)
}

/// 梳理用哪个模型:与「AI 整理」同一个执行体(settings.refine_executor),只支持在线模型。
/// 返回 (请求配置, 给用户看的名字)。
fn executor(app: &AppHandle) -> Result<(crate::refine::llm::LlmConfig, String), String> {
    use crate::settings::{resolve_executor, AiFeature, ResolvedExecutor};
    let s = app.path().app_data_dir().map(|d| crate::settings::load(&d)).unwrap_or_default();
    let label = s
        .refine_executor
        .trim()
        .strip_prefix("llm:")
        .and_then(|id| s.llm_profiles.iter().find(|p| p.id == id))
        .map(|p| p.label.trim().to_string())
        .unwrap_or_default();
    match resolve_executor(&s, AiFeature::Refine) {
        Some(ResolvedExecutor::Http { base_url, model, api_key })
            if !base_url.is_empty() && !model.is_empty() && !api_key.is_empty() =>
        {
            let shown = if label.is_empty() { model.clone() } else { format!("{label} · {model}") };
            Ok((crate::refine::llm::LlmConfig { base_url, model, api_key }, shown))
        }
        Some(ResolvedExecutor::Agent { .. }) => {
            Err("AI 梳理目前只支持在线模型:请在「AI」页把 AI 整理的执行体换成在线模型".into())
        }
        _ => Err("还没有可用的在线模型:请先在「AI」页配置,并选为 AI 整理的执行体".into()),
    }
}

// ------------------------------------------------------------------ skill 管理

#[tauri::command]
pub fn summarize_skill_list(app: AppHandle) -> Result<Vec<SkillInfo>, String> {
    lib(&app)?.list().map_err(e)
}

#[tauri::command]
pub fn summarize_skill_get(app: AppHandle, id: String) -> Result<String, String> {
    lib(&app)?.get(&id).map_err(e)
}

#[tauri::command]
pub fn summarize_skill_save(app: AppHandle, id: String, raw: String) -> Result<(), String> {
    lib(&app)?.save(&id, &raw).map_err(e)
}

/// 新建;`raw` 为空就用模板。返回新 id。
#[tauri::command]
pub fn summarize_skill_create(app: AppHandle, raw: Option<String>) -> Result<String, String> {
    let raw = raw.filter(|r| !r.trim().is_empty()).unwrap_or_else(|| NEW_SKILL_TEMPLATE.to_string());
    lib(&app)?.create(&raw).map_err(e)
}

/// 导入 SKILL.md 文件或 skill 目录(只取 SKILL.md 文本)。返回新 id。
#[tauri::command]
pub fn summarize_skill_import(app: AppHandle, path: String) -> Result<String, String> {
    lib(&app)?.import(Path::new(&path)).map_err(e)
}

#[tauri::command]
pub fn summarize_skill_delete(app: AppHandle, id: String) -> Result<(), String> {
    lib(&app)?.delete(&id).map_err(e)
}

#[tauri::command]
pub fn summarize_skill_history(app: AppHandle, id: String) -> Result<Vec<String>, String> {
    lib(&app)?.history(&id).map_err(e)
}

#[tauri::command]
pub fn summarize_skill_version(app: AppHandle, id: String, version: String) -> Result<String, String> {
    lib(&app)?.version(&id, &version).map_err(e)
}

#[tauri::command]
pub fn summarize_skill_restore(app: AppHandle, id: String, version: String) -> Result<(), String> {
    lib(&app)?.restore(&id, &version).map_err(e)
}

// ------------------------------------------------------------------ 笔记梳理

#[derive(serde::Serialize)]
pub struct NoteSummaries {
    /// 将要使用的模型(给用户看);未配置时为 None,原因在 executor_error。
    pub executor: Option<String>,
    pub executor_error: Option<String>,
    pub runs: Vec<RunMeta>,
    /// 上一次写的思路,打开弹窗时预填。
    pub last_guidance: String,
}

#[tauri::command]
pub fn summarize_status(app: AppHandle, note_id: String) -> Result<NoteSummaries, String> {
    let d = note_dir(&app, &note_id)?;
    let runs = super::list_runs(&d);
    let last_guidance = runs.first().map(|r| r.guidance.clone()).unwrap_or_default();
    let (executor, executor_error) = match executor(&app) {
        Ok((_, shown)) => (Some(shown), None),
        Err(msg) => (None, Some(msg)),
    };
    Ok(NoteSummaries { executor, executor_error, runs, last_guidance })
}

#[tauri::command]
pub async fn summarize_run(
    app: AppHandle,
    note_id: String,
    skill_id: String,
    guidance: String,
) -> Result<RunMeta, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let d = note_dir(&app, &note_id)?;
        let raw = lib(&app)?.get(&skill_id).map_err(e)?;
        let (cfg, shown) = executor(&app)?;
        let ctx = crate::ailog::Ctx { data_root: crate::data_root(&app).map_err(e)?, note_id: note_id.clone() };
        let model = cfg.model.clone();
        super::run_with(&d, &skill_id, &raw, &guidance, &model, &shown, |system, user| {
            super::call_llm(&cfg, system, user, Some(&ctx))
        })
        .map_err(e)
    })
    .await
    .map_err(|err| format!("梳理后台任务异常: {err}"))?
}

#[derive(serde::Serialize)]
pub struct RunDetail {
    pub meta: RunMeta,
    pub markdown: String,
}

#[tauri::command]
pub fn summarize_get(app: AppHandle, note_id: String, run_id: String) -> Result<RunDetail, String> {
    let d = note_dir(&app, &note_id)?;
    let (meta, markdown) = super::get_run(&d, &run_id).map_err(e)?;
    Ok(RunDetail { meta, markdown })
}

/// 保存人工修改(第一次修改前保留模型原文)。
#[tauri::command]
pub fn summarize_save(
    app: AppHandle,
    note_id: String,
    run_id: String,
    markdown: String,
) -> Result<RunMeta, String> {
    let d = note_dir(&app, &note_id)?;
    super::save_run(&d, &run_id, &markdown).map_err(e)
}

#[tauri::command]
pub fn summarize_delete(app: AppHandle, note_id: String, run_id: String) -> Result<(), String> {
    let d = note_dir(&app, &note_id)?;
    super::delete_run(&d, &run_id).map_err(e)
}
