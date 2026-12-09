//! AI 梳理:按用户选的「整理方式」(skill)把一篇笔记梳理成要点。
//!
//! 与上游的「AI 整理」(Aing,产出修订稿)是两件事:Aing 只改错字、删口头语,
//! 提示词明令禁止概括;梳理是在转写之上**提炼**——结论、待办、问题、知识点。
//! 二者互不读写对方的产物。
//!
//! # skill
//!
//! 一个 skill = 一份 `SKILL.md`,沿用 Claude Code 的格式:开头 `---` 包住的元信息
//! (`name` 必填,`description`/`order` 可选),下面是正文。这样用户已有的 skill
//! 能直接导入,在这里改好的也能放回 Claude Code 用。
//!
//! - 库在 `<数据根>/skills/<id>/SKILL.md`;每次保存把旧内容存进同目录 `history/`。
//! - 首次使用写入内置的几份(见 `builtin/`),之后就是用户自己的,可改可删;
//!   删掉的不会再被写回(`.seeded` 标记)。
//! - **导入只取 SKILL.md 的文本**:skill 目录里的脚本、附件一律不复制、不执行。
//!   在这里 skill 只是一段提示词。
//!
//! # 梳理结果
//!
//! 存在笔记目录 `summaries/<run_id>.md`,旁边 `<run_id>.json` 记着用了哪个 skill、
//! 哪个版本(内容哈希)、哪个模型、用户当时写的思路。

pub mod commands;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 所有 skill 共用的硬规则(不编造、标待确认、每条带时间点……),放在 skill 正文之前。
pub const RULES: &str = include_str!("rules.md");

/// 内置 skill:(id, SKILL.md)。顺序即默认排序:工作讨论 → 调研反馈 → 语音备忘 → 学习笔记,
/// 文件里的 `order` 与之一致。
pub const BUILTINS: &[(&str, &str)] = &[
    ("work-meeting", include_str!("builtin/work-meeting.md")),
    ("research-feedback", include_str!("builtin/research-feedback.md")),
    ("voice-memo", include_str!("builtin/voice-memo.md")),
    ("study-notes", include_str!("builtin/study-notes.md")),
];

/// 新建 skill 时给的模板。
pub const NEW_SKILL_TEMPLATE: &str = "---\nname: 新的整理方式\ndescription: 一句话说明什么录音用它、产出什么。\n---\n\n# 新的整理方式\n\n## 适用\n什么样的录音用这个整理方式。\n\n## 输出结构\n\n### 一句话概要\n……\n\n### 要点\n- ……\n\n## 注意\n- ……\n";

/// 单个 SKILL.md 的大小上限:导入网上的文件时挡住误选的大文件。
const MAX_SKILL_BYTES: u64 = 200 * 1024;
/// 单次梳理送进模型的转写上限(字符)。约 3 小时的中文会议;超出给明确提示,不静默截断。
pub const MAX_TRANSCRIPT_CHARS: usize = 120_000;
/// 备注合计上限(字符)。
const MAX_MEMO_CHARS: usize = 3_000;

// ------------------------------------------------------------------ skill 解析

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkill {
    pub name: String,
    pub description: String,
    pub order: i64,
    pub body: String,
}

/// 解析 SKILL.md。只认最常见的单行 `key: value` 元信息(Claude Code 的 skill 基本都是这样);
/// 不认识的键忽略。`name` 与正文必须有。
pub fn parse_skill(raw: &str) -> Result<ParsedSkill> {
    let text = raw.trim_start_matches('\u{feff}').trim_start();
    let Some(rest) = text.strip_prefix("---") else {
        bail!("缺少开头的 --- 元信息(至少要有 name)");
    };
    let rest = rest.trim_start_matches(['\r', ' ', '\t']).strip_prefix('\n').unwrap_or(rest);
    let Some(end) = rest.find("\n---") else {
        bail!("元信息没有用 --- 结束");
    };
    let (front, after) = rest.split_at(end);
    let body = after["\n---".len()..].trim_start_matches(['-']).trim().to_string();
    let (mut name, mut description, mut order) = (String::new(), String::new(), 1000i64);
    for line in front.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().trim_matches('"').trim_matches('\'').trim();
        match k.trim() {
            "name" => name = v.to_string(),
            "description" => description = v.to_string(),
            "order" => order = v.parse().unwrap_or(1000),
            _ => {}
        }
    }
    if name.is_empty() {
        bail!("元信息里缺少 name");
    }
    if body.is_empty() {
        bail!("正文为空:skill 至少要写清输出什么");
    }
    Ok(ParsedSkill { name, description, order, body })
}

/// id 只允许小写字母、数字和连字符:它直接拼成目录名,挡住 `..`、`/` 之类。
pub fn validate_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !id.starts_with('-');
    if !ok {
        bail!("非法的 id: {id:?}");
    }
    Ok(())
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// 由名字生成 id:取其中的 ASCII 字母数字;中文名没有可用字符时用名字哈希的前 8 位。
fn slug_of(name: &str) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_matches('-').to_string();
    if s.len() >= 3 {
        s.chars().take(40).collect()
    } else {
        format!("skill-{}", &sha256_hex(name)[..8])
    }
}

fn now_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// 带毫秒:历史版本名按字典序就是时间序,同一秒保存两次也不会排乱。
fn now_stamp_ms() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string()
}

fn write_atomic(path: &Path, content: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// ------------------------------------------------------------------ skill 库

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SkillInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub order: i64,
    /// 来自内置模板(仍可修改)。
    pub builtin: bool,
    /// 历史版本数。
    pub versions: usize,
}

pub struct SkillLib {
    root: PathBuf,
}

impl SkillLib {
    pub fn new(data_root: &Path) -> Self {
        Self { root: data_root.join("skills") }
    }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        Ok(self.root.join(id))
    }

    fn file(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir(id)?.join("SKILL.md"))
    }

    /// 首次使用时写入内置 skill;之后用户删掉的不再写回。
    fn ensure_seeded(&self) -> Result<()> {
        let mark = self.root.join(".seeded");
        if mark.exists() {
            return Ok(());
        }
        for (id, raw) in BUILTINS {
            let f = self.file(id)?;
            if !f.exists() {
                write_atomic(&f, raw)?;
            }
        }
        write_atomic(&mark, "")?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<SkillInfo>> {
        self.ensure_seeded()?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.root)?.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.starts_with('.') || validate_id(&id).is_err() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(entry.path().join("SKILL.md")) else { continue };
            let Ok(p) = parse_skill(&raw) else {
                eprintln!("skill {id}: SKILL.md 格式有误,列表里跳过");
                continue;
            };
            out.push(SkillInfo {
                builtin: BUILTINS.iter().any(|(b, _)| *b == id),
                versions: self.history(&id).map(|h| h.len()).unwrap_or(0),
                id,
                name: p.name,
                description: p.description,
                order: p.order,
            });
        }
        out.sort_by(|a, b| a.order.cmp(&b.order).then(a.name.cmp(&b.name)));
        Ok(out)
    }

    pub fn get(&self, id: &str) -> Result<String> {
        std::fs::read_to_string(self.file(id)?).with_context(|| format!("没有这个 skill: {id}"))
    }

    /// 保存修改。内容先校验;旧内容进 history/,所以随时能退回。
    pub fn save(&self, id: &str, raw: &str) -> Result<()> {
        parse_skill(raw)?;
        let f = self.file(id)?;
        if let Ok(old) = std::fs::read_to_string(&f) {
            if old == raw {
                return Ok(());
            }
            let hist = self.dir(id)?.join("history");
            std::fs::create_dir_all(&hist)?;
            let mut name = format!("{}.md", now_stamp_ms());
            while hist.join(&name).exists() {
                std::thread::sleep(std::time::Duration::from_millis(2));
                name = format!("{}.md", now_stamp_ms());
            }
            std::fs::write(hist.join(name), old)?;
        }
        write_atomic(&f, raw)
    }

    /// 新建,返回 id(由名字生成,重名自动加后缀)。
    pub fn create(&self, raw: &str) -> Result<String> {
        self.ensure_seeded()?;
        let p = parse_skill(raw)?;
        let base = slug_of(&p.name);
        let mut id = base.clone();
        let mut n = 2;
        while self.dir(&id)?.exists() {
            id = format!("{base}-{n}");
            n += 1;
        }
        write_atomic(&self.file(&id)?, raw)?;
        Ok(id)
    }

    /// 导入:可以选 SKILL.md(或任意 .md)文件,也可以选 skill 目录(取其中的 SKILL.md)。
    /// 只读这一份文本,目录里的其他文件不碰。
    pub fn import(&self, path: &Path) -> Result<String> {
        let file = if path.is_dir() { path.join("SKILL.md") } else { path.to_path_buf() };
        let meta = std::fs::metadata(&file).with_context(|| format!("找不到 {}", file.display()))?;
        if meta.len() > MAX_SKILL_BYTES {
            bail!("文件太大({} KB),不像是一份 SKILL.md", meta.len() / 1024);
        }
        let raw = std::fs::read_to_string(&file).with_context(|| format!("读取 {} 失败", file.display()))?;
        self.create(&raw)
    }

    /// 删除:整个目录挪进 `.trash/`(不真删,误删能从磁盘找回)。
    pub fn delete(&self, id: &str) -> Result<()> {
        let d = self.dir(id)?;
        if !d.exists() {
            return Ok(());
        }
        let trash = self.root.join(".trash");
        std::fs::create_dir_all(&trash)?;
        std::fs::rename(&d, trash.join(format!("{id}-{}", now_stamp())))?;
        Ok(())
    }

    /// 历史版本名(新的在前)。
    pub fn history(&self, id: &str) -> Result<Vec<String>> {
        let hist = self.dir(id)?.join("history");
        let mut v: Vec<String> = match std::fs::read_dir(&hist) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".md"))
                .collect(),
            Err(_) => vec![],
        };
        v.sort();
        v.reverse();
        Ok(v)
    }

    pub fn version(&self, id: &str, version: &str) -> Result<String> {
        if version.contains('/') || version.contains("..") || !version.ends_with(".md") {
            bail!("非法的版本名: {version:?}");
        }
        std::fs::read_to_string(self.dir(id)?.join("history").join(version))
            .with_context(|| format!("没有这个版本: {version}"))
    }

    /// 退回某个历史版本(当前内容也会先进 history,所以退回本身可撤销)。
    pub fn restore(&self, id: &str, version: &str) -> Result<()> {
        let raw = self.version(id, version)?;
        self.save(id, &raw)
    }
}

// ------------------------------------------------------------------ 输入组装

/// 把原始稿排成「[mm:ss] 说话人：内容」逐行文本。原始稿的时间颗粒比修订稿细(几秒一段),
/// 要点引用的时间点点下去更准;口语和错字交给模型按上下文理解(规则第 4 条)。
/// 说话人优先用用户起的名字,没有就用 S1/S2,没区分出来的写「未区分」。
pub fn build_transcript(note_dir: &Path) -> Result<String> {
    let speakers: serde_json::Value = std::fs::read_to_string(note_dir.join("speakers.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let raw = std::fs::read_to_string(note_dir.join("segments.jsonl"))
        .context("这篇笔记还没有转写内容")?;
    let mut out = String::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(seg) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let text = seg["text"].as_str().unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let start = seg["start_ms"].as_u64().unwrap_or(0);
        let who = match seg["speaker"].as_str() {
            Some(id) => speakers[id]["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(id)
                .to_string(),
            None => "未区分".to_string(),
        };
        out.push_str(&format!("[{}] {who}：{text}\n", crate::store::memos::fmt_clock(start)));
    }
    if out.trim().is_empty() {
        bail!("这篇笔记还没有转写内容");
    }
    Ok(out)
}

/// 用户在会中/会后写的备注(只取有文字的行),带时间点。
pub fn build_memos(note_dir: &Path) -> String {
    let list = crate::store::memos::load_memos(note_dir);
    let mut out = String::new();
    for m in list.memos.iter().filter(|m| !m.text.trim().is_empty()) {
        let line = format!("[{}] {}\n", crate::store::memos::fmt_clock(m.at_ms), m.text.trim());
        if out.chars().count() + line.chars().count() > MAX_MEMO_CHARS {
            break;
        }
        out.push_str(&line);
    }
    out
}

/// 组装 (system, user)。system = 通用规则 + skill 正文;user = 思路 + 备注 + 转写稿。
pub fn build_messages(skill: &ParsedSkill, guidance: &str, memos: &str, transcript: &str) -> (String, String) {
    let system = format!("{}\n\n# 整理方式:{}\n\n{}", RULES.trim(), skill.name, skill.body.trim());
    let or_none = |s: &str| if s.trim().is_empty() { "无".to_string() } else { s.trim().to_string() };
    let user = format!(
        "## 用户思路\n{}\n\n## 备注\n{}\n\n## 转写稿\n{}",
        or_none(guidance),
        or_none(memos),
        transcript.trim_end()
    );
    (system, user)
}

/// 模型偶尔会把整篇包进 ```markdown 围栏,剥掉。
fn strip_fence(s: &str) -> String {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        return rest.trim_end().trim_end_matches("```").trim().to_string();
    }
    t.to_string()
}

// ------------------------------------------------------------------ 调用与存储

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RunMeta {
    pub id: String,
    pub skill_id: String,
    pub skill_name: String,
    /// 当时那份 SKILL.md 的哈希:skill 之后改过,就知道这份结果出自旧版本。
    pub skill_sha256: String,
    pub model: String,
    pub executor_label: String,
    pub created_at: String,
    /// 用户当时写的思路(原样保存,结果页一起显示)。
    pub guidance: String,
    pub transcript_chars: usize,
    pub duration_ms: u64,
    /// 人工改过的时间;None = 仍是模型原文。旧记录没有这个字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
}

fn summaries_dir(note_dir: &Path) -> PathBuf {
    note_dir.join("summaries")
}

fn run_file(note_dir: &Path, run_id: &str, ext: &str) -> Result<PathBuf> {
    let ok = !run_id.is_empty()
        && run_id.len() <= 100
        && run_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !ok {
        bail!("非法的结果 id: {run_id:?}");
    }
    Ok(summaries_dir(note_dir).join(format!("{run_id}.{ext}")))
}

/// 调一次模型。照上游起标题的写法:同一个 HTTP 客户端与代理规则,请求记进 AI 日志。
pub fn call_llm(
    cfg: &crate::refine::llm::LlmConfig,
    system: &str,
    user: &str,
    log: Option<&crate::ailog::Ctx>,
) -> Result<String> {
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let mut body = serde_json::json!({
        "model": cfg.model,
        "temperature": 0.2,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user },
        ],
    });
    crate::refine::llm::apply_thinking_off(&cfg.base_url, &mut body);
    let started = std::time::Instant::now();
    let resp: Result<String> = (|| {
        Ok(crate::netproxy::agent_for(&url)
            .post(&url)
            .timeout(std::time::Duration::from_secs(600))
            .set("authorization", &format!("Bearer {}", cfg.api_key))
            .set("content-type", "application/json")
            .send_string(&body.to_string())?
            .into_string()?)
    })();
    if let Some(ctx) = log {
        let (response, status, error) = match &resp {
            Ok(raw) => (serde_json::Value::String(raw.clone()), "ok", None),
            Err(e) => (serde_json::Value::Null, "error", Some(e.to_string())),
        };
        crate::ailog::record(
            ctx,
            crate::ailog::Draft {
                kind: "summary",
                provider: "openai".into(),
                model: Some(cfg.model.clone()),
                endpoint: Some(url.clone()),
                request: body,
                response,
                status,
                error,
                duration_ms: started.elapsed().as_millis() as u64,
            },
        );
    }
    let text = resp.map_err(|e| anyhow::anyhow!("调用模型失败: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).context("模型返回的不是 JSON")?;
    let content = v["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("模型返回缺少正文"))?;
    let md = strip_fence(content);
    if md.is_empty() {
        bail!("模型返回了空内容");
    }
    Ok(md)
}

/// 生成一份梳理并落盘。`llm` 由调用方注入(测试用桩,正式走 [`call_llm`])。
pub fn run_with(
    note_dir: &Path,
    skill_id: &str,
    skill_raw: &str,
    guidance: &str,
    model: &str,
    executor_label: &str,
    llm: impl FnOnce(&str, &str) -> Result<String>,
) -> Result<RunMeta> {
    let skill = parse_skill(skill_raw)?;
    let transcript = build_transcript(note_dir)?;
    let chars = transcript.chars().count();
    if chars > MAX_TRANSCRIPT_CHARS {
        bail!("录音太长(约 {chars} 字),目前单次最多 {MAX_TRANSCRIPT_CHARS} 字");
    }
    let (system, user) = build_messages(&skill, guidance, &build_memos(note_dir), &transcript);
    let started = std::time::Instant::now();
    // 统一在落盘前清理(不管 llm 是真模型还是别的实现):剥掉整篇的代码围栏,空内容不存。
    let md = strip_fence(&llm(&system, &user)?);
    if md.is_empty() {
        bail!("模型返回了空内容");
    }
    let base = format!("{}-{}", now_stamp(), skill_id);
    let mut id = base.clone();
    let mut n = 2;
    while run_file(note_dir, &id, "md")?.exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    let meta = RunMeta {
        id: id.clone(),
        skill_id: skill_id.to_string(),
        skill_name: skill.name,
        skill_sha256: sha256_hex(skill_raw),
        model: model.to_string(),
        executor_label: executor_label.to_string(),
        created_at: chrono::Local::now().to_rfc3339(),
        guidance: guidance.trim().to_string(),
        transcript_chars: chars,
        duration_ms: started.elapsed().as_millis() as u64,
        edited_at: None,
    };
    write_atomic(&run_file(note_dir, &id, "md")?, &md)?;
    write_atomic(&run_file(note_dir, &id, "json")?, &serde_json::to_string_pretty(&meta)?)?;
    Ok(meta)
}

/// 这篇笔记的全部梳理(新的在前)。坏掉的元信息文件跳过。
pub fn list_runs(note_dir: &Path) -> Vec<RunMeta> {
    let mut v: Vec<RunMeta> = std::fs::read_dir(summaries_dir(note_dir))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
                .filter_map(|e| std::fs::read_to_string(e.path()).ok())
                .filter_map(|s| serde_json::from_str::<RunMeta>(&s).ok())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    v
}

pub fn get_run(note_dir: &Path, run_id: &str) -> Result<(RunMeta, String)> {
    let meta: RunMeta = serde_json::from_str(&std::fs::read_to_string(run_file(note_dir, run_id, "json")?)?)?;
    let md = std::fs::read_to_string(run_file(note_dir, run_id, "md")?)?;
    Ok((meta, md))
}

/// 保存人工修改。第一次修改前把模型原文另存为 `<id>.orig.md`,之后不再覆盖它——
/// 模型原文与用户改后的版本之差,是以后改进 skill 的依据。
pub fn save_run(note_dir: &Path, run_id: &str, markdown: &str) -> Result<RunMeta> {
    if markdown.trim().is_empty() {
        bail!("内容为空,没有保存");
    }
    let md_path = run_file(note_dir, run_id, "md")?;
    let json_path = run_file(note_dir, run_id, "json")?;
    let mut meta: RunMeta = serde_json::from_str(
        &std::fs::read_to_string(&json_path).with_context(|| format!("没有这份梳理: {run_id}"))?,
    )?;
    let current = std::fs::read_to_string(&md_path)?;
    if current == markdown {
        return Ok(meta);
    }
    let orig = run_file(note_dir, run_id, "orig.md")?;
    if !orig.exists() {
        std::fs::write(&orig, &current)?;
    }
    write_atomic(&md_path, markdown)?;
    meta.edited_at = Some(chrono::Local::now().to_rfc3339());
    write_atomic(&json_path, &serde_json::to_string_pretty(&meta)?)?;
    Ok(meta)
}

/// 模型原文(没改过就是当前内容)。
pub fn original_of(note_dir: &Path, run_id: &str) -> Result<String> {
    let orig = run_file(note_dir, run_id, "orig.md")?;
    let path = if orig.exists() { orig } else { run_file(note_dir, run_id, "md")? };
    Ok(std::fs::read_to_string(path)?)
}

pub fn delete_run(note_dir: &Path, run_id: &str) -> Result<()> {
    for ext in ["md", "json", "orig.md"] {
        let f = run_file(note_dir, run_id, ext)?;
        if f.exists() {
            std::fs::remove_file(f)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "---\nname: 测试方式\ndescription: 说明\norder: 5\n---\n\n# 正文\n- 要点\n";

    #[test]
    fn builtins_and_template_all_parse_in_the_user_chosen_order() {
        let orders: Vec<i64> = BUILTINS.iter().map(|(_, raw)| parse_skill(raw).unwrap().order).collect();
        let mut sorted = orders.clone();
        sorted.sort();
        assert_eq!(orders, sorted, "内置顺序须与 order 一致");
        assert_eq!(parse_skill(BUILTINS[0].1).unwrap().name, "工作讨论纪要");
        parse_skill(NEW_SKILL_TEMPLATE).unwrap();
        assert!(RULES.contains("[mm:ss]") && RULES.contains("待确认"));
    }

    #[test]
    fn parse_reads_front_matter_and_rejects_bad_files() {
        let p = parse_skill(OK).unwrap();
        assert_eq!((p.name.as_str(), p.description.as_str(), p.order), ("测试方式", "说明", 5));
        assert!(p.body.starts_with("# 正文"));
        // Claude Code 风格:带引号、带未知键、开头有 BOM。
        let cc = "\u{feff}---\nname: \"meeting-notes\"\ndescription: 'Turn transcripts into minutes'\nallowed-tools: Read\n---\nBody";
        let p = parse_skill(cc).unwrap();
        assert_eq!((p.name.as_str(), p.description.as_str(), p.order), ("meeting-notes", "Turn transcripts into minutes", 1000));
        assert!(parse_skill("# 没有元信息").is_err());
        assert!(parse_skill("---\ndescription: x\n---\nbody").is_err(), "缺 name");
        assert!(parse_skill("---\nname: x\n---\n   ").is_err(), "正文空");
        assert!(parse_skill("---\nname: x\nbody").is_err(), "元信息没结束");
    }

    #[test]
    fn ids_reject_path_tricks() {
        let long = "a".repeat(65);
        for bad in ["", "..", "../x", "a/b", "A", "x.y", "-x", long.as_str()] {
            assert!(validate_id(bad).is_err(), "{bad:?} 应被拒");
        }
        validate_id("work-meeting").unwrap();
        assert_eq!(slug_of("Meeting Notes!"), "meeting-notes");
        assert!(slug_of("会议纪要").starts_with("skill-"), "中文名用哈希");
    }

    #[test]
    fn library_seeds_once_saves_history_and_restores() {
        let d = tempfile::tempdir().unwrap();
        let lib = SkillLib::new(d.path());
        let list = lib.list().unwrap();
        assert_eq!(list.len(), BUILTINS.len());
        assert_eq!(list[0].id, "work-meeting");
        assert!(list.iter().all(|s| s.builtin));

        // 删掉的内置不会被写回。
        lib.delete("voice-memo").unwrap();
        assert_eq!(lib.list().unwrap().len(), BUILTINS.len() - 1);

        // 保存留历史;内容没变不记历史;非法内容拒收且不动原文件。
        let before = lib.get("work-meeting").unwrap();
        lib.save("work-meeting", OK).unwrap();
        lib.save("work-meeting", OK).unwrap();
        assert_eq!(lib.history("work-meeting").unwrap().len(), 1);
        assert!(lib.save("work-meeting", "坏内容").is_err());
        assert_eq!(lib.get("work-meeting").unwrap(), OK);
        // 退回旧版本,退回本身也进历史。
        let v = lib.history("work-meeting").unwrap()[0].clone();
        lib.restore("work-meeting", &v).unwrap();
        assert_eq!(lib.get("work-meeting").unwrap(), before);
        assert_eq!(lib.history("work-meeting").unwrap().len(), 2);
        assert!(lib.version("work-meeting", "../SKILL.md").is_err());
    }

    #[test]
    fn create_and_import_take_only_the_skill_text() {
        let d = tempfile::tempdir().unwrap();
        let lib = SkillLib::new(d.path());
        let id1 = lib.create(OK).unwrap();
        let id2 = lib.create(OK).unwrap();
        assert_ne!(id1, id2, "重名要自动加后缀");

        // 导入一个带脚本的 skill 目录:只取 SKILL.md。
        let src = d.path().join("downloaded-skill");
        std::fs::create_dir_all(src.join("scripts")).unwrap();
        std::fs::write(src.join("SKILL.md"), "---\nname: Imported Skill\n---\nDo it").unwrap();
        std::fs::write(src.join("scripts/run.sh"), "rm -rf /").unwrap();
        let id = lib.import(&src).unwrap();
        assert_eq!(id, "imported-skill");
        let copied: Vec<_> = std::fs::read_dir(lib.dir(&id).unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(copied, vec![std::ffi::OsString::from("SKILL.md")], "脚本不得被复制");

        let big = d.path().join("big.md");
        std::fs::write(&big, "x".repeat(300 * 1024)).unwrap();
        assert!(lib.import(&big).is_err());
    }

    fn note_with(segments: &str, speakers: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("segments.jsonl"), segments).unwrap();
        std::fs::write(d.path().join("speakers.json"), speakers).unwrap();
        d
    }

    #[test]
    fn transcript_uses_names_ids_and_marks_unknown_speakers() {
        let d = note_with(
            concat!(
                r#"{"seq":1,"source":"mic","text":"开场","start_ms":1178,"end_ms":5000,"speaker":"S1"}"#, "\n",
                r#"{"seq":2,"source":"mic","text":"  ","start_ms":6000,"end_ms":7000,"speaker":"S1"}"#, "\n",
                r#"{"seq":3,"source":"mic","text":"回应","start_ms":65000,"end_ms":70000,"speaker":"S2"}"#, "\n",
                r#"{"seq":4,"source":"mic","text":"插话","start_ms":3725000,"end_ms":3726000,"speaker":null}"#, "\n",
            ),
            r#"{"S1":{"name":"建哥"},"S2":{"name":""}}"#,
        );
        let t = build_transcript(d.path()).unwrap();
        assert_eq!(t, "[00:01] 建哥：开场\n[01:05] S2：回应\n[1:02:05] 未区分：插话\n");
        let empty = note_with("", "{}");
        assert!(build_transcript(empty.path()).is_err());
    }

    /// 真实调用模型的端到端检查,默认跳过。用法:
    /// VN_LIVE_NOTE=<笔记目录> VN_LIVE_API_KEY=<key> VN_LIVE_BASE=<OpenAI 兼容 base_url>
    /// VN_LIVE_MODEL=<模型> cargo test --lib live_summarize -- --ignored --nocapture
    /// 只复制原始稿和说话人表到临时目录,结果写在临时目录里,不碰真实笔记。
    #[test]
    #[ignore = "真实调用模型,需要环境变量"]
    fn live_summarize_real_note() {
        let (Ok(note), Ok(api_key), Ok(base), Ok(model)) = (
            std::env::var("VN_LIVE_NOTE"),
            std::env::var("VN_LIVE_API_KEY"),
            std::env::var("VN_LIVE_BASE"),
            std::env::var("VN_LIVE_MODEL"),
        ) else {
            eprintln!("缺环境变量,跳过");
            return;
        };
        let d = tempfile::tempdir().unwrap();
        for f in ["segments.jsonl", "speakers.json"] {
            std::fs::copy(Path::new(&note).join(f), d.path().join(f)).unwrap();
        }
        let cfg = crate::refine::llm::LlmConfig {
            base_url: base,
            model: model.clone(),
            api_key,
        };
        let meta = run_with(d.path(), "research-feedback", BUILTINS[1].1, "重点看对方对调研的要求", &model, "live", |s, u| {
            call_llm(&cfg, s, u, None)
        })
        .unwrap();
        let (_, md) = get_run(d.path(), &meta.id).unwrap();
        let cites = md.matches('[').count();
        eprintln!("用时 {} ms,{} 字,约 {cites} 处方括号\n{}", meta.duration_ms, md.chars().count(), md.chars().take(400).collect::<String>());
        assert!(md.contains("###") && cites > 5);
    }

    #[test]
    fn manual_edits_keep_the_model_original_once() {
        let d = note_with(r#"{"seq":1,"source":"mic","text":"周五上线","start_ms":0,"end_ms":3000,"speaker":"S1"}"#, "{}");
        let meta = run_with(d.path(), "work-meeting", BUILTINS[0].1, "", "m", "l", |_, _| Ok("- 模型原文 [00:00]".into())).unwrap();
        assert!(meta.edited_at.is_none());
        // 内容没变:不算修改,不留原文副本。
        assert!(save_run(d.path(), &meta.id, "- 模型原文 [00:00]").unwrap().edited_at.is_none());
        assert!(save_run(d.path(), &meta.id, "  \n ").is_err(), "空内容拒收");

        let m1 = save_run(d.path(), &meta.id, "- 我改的第一版 [00:00]").unwrap();
        assert!(m1.edited_at.is_some());
        save_run(d.path(), &meta.id, "- 我改的第二版").unwrap();
        let (m2, md) = get_run(d.path(), &meta.id).unwrap();
        assert_eq!(md, "- 我改的第二版");
        assert!(m2.edited_at.is_some());
        assert_eq!(original_of(d.path(), &meta.id).unwrap(), "- 模型原文 [00:00]", "原文只在第一次修改前保存");
        assert_eq!(list_runs(d.path()).len(), 1, "原文副本不算一份梳理");

        delete_run(d.path(), &meta.id).unwrap();
        assert!(std::fs::read_dir(d.path().join("summaries")).unwrap().next().is_none(), "删除要连原文副本一起删");
        assert!(save_run(d.path(), "nope", "x").is_err());
    }

    #[test]
    fn run_saves_result_and_metadata_and_lists_newest_first() {
        let d = note_with(r#"{"seq":1,"source":"mic","text":"我们决定周五上线","start_ms":0,"end_ms":3000,"speaker":"S1"}"#, "{}");
        let meta = run_with(d.path(), "work-meeting", BUILTINS[0].1, "  重点看上线时间 ", "m", "DeepSeek", |sys, user| {
            assert!(sys.starts_with(RULES.trim()) && sys.contains("整理方式:工作讨论纪要"));
            assert!(user.contains("## 用户思路\n重点看上线时间") && user.contains("[00:00] S1：我们决定周五上线"));
            Ok("```markdown\n### 结论\n- 周五上线 [00:00]\n```".into())
        })
        .unwrap();
        assert_eq!(meta.guidance, "重点看上线时间");
        let (m2, md) = get_run(d.path(), &meta.id).unwrap();
        assert_eq!(m2, meta);
        assert_eq!(md, "### 结论\n- 周五上线 [00:00]", "围栏要剥掉");
        assert_eq!(list_runs(d.path()).len(), 1);
        // 模型失败:不留半成品。
        assert!(run_with(d.path(), "x", BUILTINS[0].1, "", "m", "l", |_, _| bail!("boom")).is_err());
        assert_eq!(list_runs(d.path()).len(), 1);
        delete_run(d.path(), &meta.id).unwrap();
        assert!(list_runs(d.path()).is_empty());
        assert!(get_run(d.path(), "../meta").is_err());
    }
}
