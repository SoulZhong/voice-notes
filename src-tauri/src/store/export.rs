use super::edits::CutRange;
use super::memos::ExportLine as Memo;
use super::{Note, NoteStore, RefinedDoc, SegmentRecord, SpeakerMeta};
use std::collections::BTreeMap;

impl NoteStore {
    /// 导出到用户选定路径(保存对话框流程),渲染与 render/render_refined 同源。
    /// 守卫:dest 须为绝对路径且不落在笔记数据目录内(防误选/被误传毁库);
    /// 父目录不代建——保存对话框保证父目录存在,ENOENT 直接报错。
    /// 写入走同目录临时文件 + rename 原子替换:覆盖已有文件时,磁盘满/拔盘/中途
    /// 被杀不会留下被截断的半成品,原文件要么完好要么已被完整新内容替换。
    /// range:播放器游标圈定的时间段(毫秒,半开区间),只导与之**重叠**的段/段落
    /// (跨界段整段保留,不切句——文字切半句没有意义);None = 导整篇。
    pub fn export_to(
        &self,
        id: &str,
        format: &str,
        refined: Option<&RefinedDoc>,
        dest: &std::path::Path,
        range: Option<(u64, u64)>,
    ) -> anyhow::Result<()> {
        if format != "md" && format != "txt" {
            anyhow::bail!("未知导出格式: {format}");
        }
        if let Some((s, e)) = range {
            if e <= s {
                anyhow::bail!("圈定范围为空");
            }
        }
        self.validate_export_dest(id, dest)?;
        let file_name = dest
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("导出路径缺少文件名"))?;
        // 剪辑表(非破坏性删减):完全落在被删区间内的段/段落不导出;跨界的保留
        // (段里还有没被删的话音,文字不切半句——与圈选范围同一条整段纪律)。
        let cuts = super::edits::load_edits(&self.note_dir(id)?).cuts;
        let fully_cut = |s: u64, e: u64| cuts.iter().any(|c| s >= c.start_ms && e <= c.end_ms);
        // 备注整篇作为一个小节放在正文前;圈选范围只带范围内的行(点判定 start ≤ t < end)。
        // 落在删减时段里的照样导出并标注(与界面一致)——备注永远属于用户,删减不动它。
        // 附件的相对路径换成本机绝对地址:导出的文件不在笔记目录里,相对路径会断。
        let note_dir = self.note_dir(id)?;
        let mut memos = super::memos::export_lines_in(&super::memos::load_doc(&note_dir).text, Some(&note_dir));
        if let Some((s, e)) = range {
            memos.retain(|m| s <= m.at_ms && m.at_ms < e);
        }
        let content = match refined {
            Some(doc) => {
                let title = self.load(id)?.meta.title;
                let mut clipped = doc.clone();
                // 无音频跨度的自由块(用户在笔记页插入的标题/手写段,start==end==0)
                // 不参与时间过滤:它们不属于任何时间段,按范围/删减掐掉会把用户
                // 手写的内容丢掉(Codex 审出:从 0 开始的删减会命中 fully_cut(0,0))。
                let has_span = |p: &super::RefinedParagraph| p.end_ms > p.start_ms;
                if let Some((s, e)) = range {
                    clipped.paragraphs.retain(|p| !has_span(p) || (p.end_ms > s && p.start_ms < e));
                }
                clipped.paragraphs.retain(|p| !has_span(p) || !fully_cut(p.start_ms, p.end_ms));
                render_refined_with_memos(&title, &clipped, format == "md", &memos, &cuts)
            }
            None => {
                let mut note = self.load(id)?;
                if let Some((s, e)) = range {
                    note.segments.retain(|sg| sg.end_ms > s && sg.start_ms < e);
                }
                note.segments.retain(|sg| !fully_cut(sg.start_ms, sg.end_ms));
                render_note_with_memos(&note, format, &memos, &cuts)?
            }
        };
        let tmp = dest.with_file_name(format!(
            ".{}.tmp-{}",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        if let Err(e) = std::fs::write(&tmp, &content) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        if let Err(e) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// export_to / export_audio_to 共用的 dest 守卫:必须绝对路径,且不得落在
    /// 笔记数据目录内(防误选/被误传毁库——那里放着 meta.json/segments.jsonl 等
    /// 笔记本体,原子替换一旦命中会静默摧毁笔记)。父目录不代建,由调用方各自处理
    /// ENOENT。
    fn validate_export_dest(&self, id: &str, dest: &std::path::Path) -> anyhow::Result<()> {
        if !dest.is_absolute() {
            anyhow::bail!("导出路径必须是绝对路径");
        }
        let note_dir = self.note_dir(id)?;
        let data_root = note_dir
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| note_dir.clone());
        let canon_root = data_root.canonicalize().unwrap_or(data_root);
        let dest_parent = dest
            .parent()
            .ok_or_else(|| anyhow::anyhow!("导出路径缺少父目录"))?;
        let canon_parent = dest_parent
            .canonicalize()
            .unwrap_or_else(|_| dest_parent.to_path_buf());
        if canon_parent.starts_with(&canon_root) {
            anyhow::bail!("导出目标不能位于笔记数据目录内");
        }
        Ok(())
    }

    /// 导出成品轨音频到用户选定路径(保存对话框流程)。守卫与 export_to 同源
    /// (validate_export_dest);源文件由 mixed_track 解析,无成品轨报错。
    /// 拷贝/拼接走同目录临时文件 + rename 原子替换,与 export_to 同款崩溃纪律。
    /// range:时间轴毫秒半开区间(None=全程);再减去剪辑表(edits.json 的非破坏性
    /// 删减)得到保留区间列表:无范围无删减 = 整轨原样拷贝(不重编码);否则按区间
    /// 拼接——WAV 纯字节拼接,m4a 先解回 WAV 拼完再重编码(有损代际,但掐段导出
    /// 的场景 32kbps 语音再压一代听感无碍)。
    pub fn export_audio_to(
        &self,
        id: &str,
        dest: &std::path::Path,
        range: Option<(u64, u64)>,
    ) -> anyhow::Result<()> {
        self.validate_export_dest(id, dest)?;
        let note_dir = self.note_dir(id)?;
        let track = super::audio::mixed_track(&note_dir)
            .ok_or_else(|| anyhow::anyhow!("此笔记没有成品轨"))?;
        if let Some((s, e)) = range {
            if e <= s {
                anyhow::bail!("圈定范围为空");
            }
        }
        // 时间轴 → 轨内时刻:轨 0 点对应时间轴 offset_ms(成品轨通常 0,续录不为 0)。
        let cuts = super::edits::load_edits(&note_dir).cuts;
        let keeps: Option<Vec<(u64, u64)>> = match (range, cuts.is_empty()) {
            (None, true) => None, // 无范围无删减:整轨原样拷贝
            _ => {
                let base = match range {
                    Some((s, e)) => {
                        let (ls, le) = (s.saturating_sub(track.offset_ms), e.saturating_sub(track.offset_ms));
                        if le <= ls {
                            anyhow::bail!("圈定范围不与成品轨重叠");
                        }
                        (ls, le)
                    }
                    None => (0, u64::MAX),
                };
                let local_cuts: Vec<super::edits::CutRange> = cuts
                    .iter()
                    .map(|c| super::edits::CutRange {
                        start_ms: c.start_ms.saturating_sub(track.offset_ms),
                        end_ms: c.end_ms.saturating_sub(track.offset_ms),
                    })
                    .filter(|c| c.end_ms > c.start_ms)
                    .collect();
                let ks = super::edits::subtract_cuts(base, &local_cuts);
                if ks.is_empty() {
                    anyhow::bail!("圈定范围已被全部删减,没有可导出的音频");
                }
                Some(ks)
            }
        };
        let file_name = dest
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("导出路径缺少文件名"))?;
        let tmp = dest.with_file_name(format!(
            ".{}.tmp-{}",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        let produced = match &keeps {
            None => std::fs::copy(&track.path, &tmp).map(|_| ()).map_err(anyhow::Error::from),
            Some(ks) => splice_track_to(std::path::Path::new(&track.path), &tmp, ks),
        };
        if let Err(e) = produced {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// 渲染导出内容字符串(不落盘)。MCP get_note 与 export 共用同一渲染,防两处漂移。
    pub fn render(&self, id: &str, format: &str) -> anyhow::Result<String> {
        let note = self.load(id)?;
        render_note(&note, format)
    }

    /// 渲染一个已经在内存里的 `Note`,跳过磁盘 load。给 MCP get_note 用——它
    /// 自己已经 load 过同一笔记,再调 `render(id, ..)` 会对同一笔记二次磁盘读取。
    /// export 模块本身是私有 `mod export;`,外部拿不到 `render_note`,所以在
    /// NoteStore 上开一个转发方法。
    pub fn render_loaded(&self, note: &Note, format: &str) -> anyhow::Result<String> {
        render_note(note, format)
    }

    /// 同 [`render_loaded`],备注按时间插入(MCP get_note markdown/text 用,与 GUI 导出同口径)。
    pub fn render_loaded_with_memos(&self, note: &Note, format: &str, memos: &[Memo], cuts: &[CutRange]) -> anyhow::Result<String> {
        render_note_with_memos(note, format, memos, cuts)
    }
}

/// 渲染逻辑本体,供 `render`(先 load 再渲染)与 `render_loaded`(已有 Note,直接渲染)共用。
pub(crate) fn render_note(note: &Note, format: &str) -> anyhow::Result<String> {
    render_note_with_memos(note, format, &[], &[])
}

/// 带备注的原始稿渲染:备注按 `at_ms` 归并插入(见 [`MemoCursor`])。
pub(crate) fn render_note_with_memos(
    note: &Note,
    format: &str,
    memos: &[Memo],
    cuts: &[CutRange],
) -> anyhow::Result<String> {
    Ok(match format {
        "md" => render_markdown(note, memos, cuts),
        "txt" => render_text(note, memos, cuts),
        _ => anyhow::bail!("未知导出格式: {format}"),
    })
}

/// 备注小节的插入游标:整篇备注(按文档顺序、每行带时间)作为一个「备注」小节,放在第一个
/// 有时间跨度的块之前——也就是标题/头信息/实体清单之后、正文之前。没有块时由
/// [`MemoCursor::rest`] 放在末尾。没有备注时什么都不输出(与旧导出逐字节一致)。
struct MemoCursor {
    section: String,
}

impl MemoCursor {
    fn new(memos: &[Memo], cuts: &[CutRange], md: bool) -> Self {
        Self { section: memo_section(memos, cuts, md) }
    }

    fn before(&mut self, _start_ms: u64, out: &mut String) {
        out.push_str(&std::mem::take(&mut self.section));
    }

    fn rest(&mut self, out: &mut String) {
        out.push_str(&std::mem::take(&mut self.section));
    }
}

/// 「备注」小节:整篇备注按文档原样(保留缩进、列表层级、代码块、表格等),带时间点的行在
/// 行首记号之后插入 `` `mm:ss` ``;用户写的标题降两级,免得与导出自己的标题层级打架。
/// 纯文本:带时间点的行 `[hh:mm:ss] 文字`,其余非空行缩进原样。落在删减时段里的行照样
/// 导出并标注(备注永远属于用户,删减不动它)。连续空行并成一个。
fn memo_section(lines: &[Memo], cuts: &[CutRange], md: bool) -> String {
    if !lines.iter().any(|l| !l.md.trim().is_empty()) {
        return String::new();
    }
    let mut body = String::new();
    let mut blank = true;
    for l in lines {
        if l.md.trim().is_empty() {
            if !blank {
                body.push('\n');
            }
            blank = true;
            continue;
        }
        blank = false;
        let cut_tag = if l.stamped && super::memos::in_cut(l.at_ms, cuts) { "(该时段已删减)" } else { "" };
        let indent_len = l.md.len() - l.md.trim_start().len();
        let (indent, rest) = l.md.split_at(indent_len);
        let text = super::memos::strip_md_prefix(rest);
        let prefix = rest.strip_suffix(text).unwrap_or("").trim_end();
        let shown = if text == super::memos::MARKER { "🔖 时间标记" } else { text };
        let line = if !l.stamped {
            // 纯文本:原样保留行首空白(代码缩进有语义,Codex 审出),整体再缩进四格
            if md { l.md.clone() } else { format!("    {}", super::memo_files::humanize(l.md.trim_end())) }
        } else if md {
            let clock = format!("`{}`", super::memos::fmt_clock(l.at_ms));
            if prefix.starts_with('#') {
                let level = (prefix.len() + 2).min(6);
                format!("{indent}{} {clock} {shown}{cut_tag}", "#".repeat(level))
            } else if prefix.is_empty() {
                format!("{indent}{clock} {shown}{cut_tag}")
            } else {
                format!("{indent}{prefix} {clock} {shown}{cut_tag}")
            }
        } else {
            let plain = if text == super::memos::MARKER { "时间标记".to_string() } else { super::memos::unescape_md(&super::memo_files::humanize(text)) };
            format!("[{}] {plain}{cut_tag}", format_ts(l.at_ms))
        };
        body.push_str(&line);
        body.push('\n');
    }
    let body = body.trim_end();
    if md {
        format!("## 备注\n\n{body}\n\n---\n\n")
    } else {
        format!("备注:\n{body}\n\n")
    }
}

/// 把成品轨轨内若干保留区间(毫秒,有序不重叠)拼接写到 tmp。WAV 直接按字节拼
/// (录制格式 16k 单声道 s16,毫秒→字节走 audio.rs 的同一换算);m4a 借系统
/// afconvert 解回同格式 WAV 再拼、再重编码(afconvert 是 macOS 内建,而 m4a
/// 成品轨本就只在 macOS 由它产出,非 macOS 走不到这个分支)。中间产物与 tmp
/// 同目录,收尾必删。
fn splice_track_to(
    src: &std::path::Path,
    tmp: &std::path::Path,
    keeps_ms: &[(u64, u64)],
) -> anyhow::Result<()> {
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case("wav") {
        return splice_wav(src, tmp, keeps_ms);
    }
    let wav_full = tmp.with_extension("clipsrc.wav");
    let wav_cut = tmp.with_extension("clipcut.wav");
    let result = (|| {
        super::transcode::afconvert_decode(src, &wav_full)?;
        splice_wav(&wav_full, &wav_cut, keeps_ms)?;
        super::transcode::afconvert_encode(&wav_cut, tmp)
    })();
    let _ = std::fs::remove_file(&wav_full);
    let _ = std::fs::remove_file(&wav_cut);
    result
}

/// 录制口径 WAV(16k 单声道 s16)按毫秒区间拼接:逐块定位 `data` 块(不可假设
/// 44 字节标准头——afconvert 解出的 WAV 带 40 字节 fmt 块与 FLLR 填充块,按固定
/// 偏移裁会把元数据当音频,Codex 审出),各保留区间在块内切片顺序拼接、重写标准头,
/// 零重编码、流式拷贝。整体落在音频末尾之外报错;个别区间越过末尾钳到数据尾/丢弃
/// (游标停在音频略短于时间轴的尾巴之外属正常)。
fn splice_wav(src: &std::path::Path, dest: &std::path::Path, keeps_ms: &[(u64, u64)]) -> anyhow::Result<()> {
    use super::audio::{ms_to_bytes, wav_header};
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::File::open(src)?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head)?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        anyhow::bail!("非 WAV 数据: {}", src.display());
    }
    let file_len = f.metadata()?.len();
    // 块遍历与 transcode::read_wav_f32_slice 同款口径:size 以文件长度为上限,
    // 块尾按 RIFF 规则补齐到偶数,溢出即报错(坏块不死循环)。
    let mut pos = 12u64;
    let (data_start, data_len) = loop {
        if pos + 8 > file_len {
            anyhow::bail!("WAV 无 data 块: {}", src.display());
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut ch = [0u8; 8];
        f.read_exact(&mut ch)?;
        let size = u64::from(u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]));
        let start = pos + 8;
        if &ch[0..4] == b"data" {
            break (start, size.min(file_len.saturating_sub(start)));
        }
        pos = start.saturating_add(size).saturating_add(size & 1);
    };
    // 先把毫秒区间换算成 data 块内的字节区间并钳位,算出总长写头
    let spans: Vec<(u64, u64)> = keeps_ms
        .iter()
        .map(|&(s, e)| (ms_to_bytes(s).min(data_len), ms_to_bytes(e).min(data_len)))
        .filter(|(a, b)| b > a)
        .collect();
    if spans.is_empty() {
        anyhow::bail!("圈定范围在音频末尾之外");
    }
    let total: u64 = spans.iter().map(|(a, b)| b - a).sum();
    let mut out = std::io::BufWriter::new(std::fs::File::create(dest)?);
    out.write_all(&wav_header(u32::try_from(total)?))?;
    let mut buf = [0u8; 64 * 1024];
    for (a, b) in spans {
        f.seek(SeekFrom::Start(data_start + a))?;
        let mut remaining = b - a;
        while remaining > 0 {
            let take = remaining.min(buf.len() as u64) as usize;
            let read = f.read(&mut buf[..take])?;
            if read == 0 {
                anyhow::bail!("音频比头部标称的短(读到 EOF)");
            }
            out.write_all(&buf[..read])?;
            remaining -= read as u64;
        }
    }
    out.flush()?;
    Ok(())
}

/// 修订稿的 md/txt 渲染(原始稿渲染在下方 render_note,Aing 段形状不同单独渲染;
/// GUI 导出与 MCP get_note 共用本函数,防两处漂移)。
/// 段落标签兜底与前端 speakerLabel 同序:名字 > 关联人物全局编号 > R 簇号。
pub fn render_refined(title: &str, doc: &RefinedDoc, md: bool) -> String {
    render_refined_with_memos(title, doc, md, &[], &[])
}

/// 带备注的修订稿渲染(备注小节放在第一个有时间跨度的段落之前,见 [`MemoCursor`])。
/// 无时间跨度的自由块(用户手写段,start==end==0)不触发游标。
pub fn render_refined_with_memos(title: &str, doc: &RefinedDoc, md: bool, memos: &[Memo], cuts: &[CutRange]) -> String {
    let mut cursor = MemoCursor::new(memos, cuts, md);
    let mut out = String::new();
    if md {
        out.push_str(&format!("# {title}\n\n"));
    } else {
        out.push_str(&format!("{title}\n\n"));
    }
    // 关键实体一节(2026-09-17 设计):按提及数降序,类型加中文标签;人/组织/项目/
    // 术语之外的类型(date/task 等)不进导出——与笔记页清单同口径。
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    for p in &doc.paragraphs {
        for m in &p.mentions {
            *counts.entry(m.entity.as_str()).or_default() += 1;
        }
    }
    let kind_label = |k: &str| match k {
        "person" => Some("人物"),
        "org" => Some("组织"),
        "project" => Some("产品/项目"),
        "term" | "concept" => Some("术语"),
        _ => None,
    };
    let mut listed: Vec<(&crate::store::Entity, usize, &str)> = doc
        .entities
        .iter()
        .filter(|e| !e.name.trim().is_empty())
        .filter_map(|e| kind_label(&e.kind).map(|kl| (e, counts.get(e.id.as_str()).copied().unwrap_or(0), kl)))
        .collect();
    if !listed.is_empty() {
        listed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
        if md {
            out.push_str("## 关键实体\n\n");
        } else {
            out.push_str("关键实体\n");
        }
        for (e, n, kl) in listed {
            let times = if n > 0 { format!("(提及 {n} 次)") } else { String::new() };
            if md {
                out.push_str(&format!("- **{}** · {kl}{times}\n", e.name));
            } else {
                out.push_str(&format!("- {} · {kl}{times}\n", e.name));
            }
        }
        out.push('\n');
    }
    for p in &doc.paragraphs {
        if p.end_ms > p.start_ms {
            cursor.before(p.start_ms, &mut out);
        }
        // 用户在笔记页插入的自由 markdown 块(空 speaker、无关联人物):只出正文。
        let speakerless =
            p.speaker.is_empty() && p.name.as_deref().unwrap_or("").is_empty() && p.person_id.is_none();
        if speakerless {
            out.push_str(&format!("{}\n\n", p.text));
            continue;
        }
        let label = p
            .name
            .clone()
            .filter(|n| !n.is_empty())
            .or_else(|| {
                p.person_id
                    .as_ref()
                    .map(|pid| format!("说话人 {}", pid.trim_start_matches('P')))
            })
            .unwrap_or_else(|| {
                // 一波说话人后段落是 S 键(与 label() 的段口径一致);旧文档残留 R 键
                // 同样按「说话人 N」兜底。
                let n = p.speaker.trim_start_matches(['R', 'S']);
                if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                    format!("说话人 {n}")
                } else {
                    p.speaker.clone()
                }
            });
        let ts = format_ts(p.start_ms);
        if md {
            out.push_str(&format!("**{label}** `[{ts}]`\n\n{}\n\n", p.text));
        } else {
            out.push_str(&format!("{label} [{ts}]\n{}\n\n", p.text));
        }
    }
    cursor.rest(&mut out);
    out
}

/// 毫秒 → hh:mm:ss。
pub fn format_ts(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// 秒 → 人读时长："1 小时 8 分" / "12 分 3 秒" / "45 秒"。
pub(super) fn human_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h} 小时 {m} 分")
    } else if m > 0 {
        format!("{m} 分 {s} 秒")
    } else {
        format!("{s} 秒")
    }
}

/// 段落标签：有说话人 id 且 speakers 表里有非空名字 → 用名字；
/// 有 id 但表里无名（或名为空）→ 「说话人 N」（N 取 id 去掉前导 'S'）；
/// 无 id（未跑声纹/降级）→ 按来源 我/对方。
fn label<'a>(seg: &'a SegmentRecord, speakers: &'a BTreeMap<String, SpeakerMeta>) -> String {
    match &seg.speaker {
        Some(id) => {
            if let Some(name) = speakers.get(id).map(|m| &m.name).filter(|n| !n.is_empty()) {
                name.clone()
            } else {
                format!("说话人 {}", id.trim_start_matches('S'))
            }
        }
        None if seg.source == "mic" => "我".to_string(),
        None => "对方".to_string(),
    }
}

/// 头部第二行："2026-07-03 15:04 – 16:12(1 小时 8 分)"；中断会议结束时间标「中断」。
fn header_line(note: &Note) -> Option<String> {
    let start = chrono::DateTime::parse_from_rfc3339(&note.meta.started_at).ok()?;
    let start_str = start.format("%Y-%m-%d %H:%M").to_string();
    match note
        .meta
        .ended_at
        .as_deref()
        .and_then(|e| chrono::DateTime::parse_from_rfc3339(e).ok())
    {
        Some(end) => {
            let dur = human_duration((end - start).num_seconds().max(0) as u64);
            Some(format!("{start_str} – {}({dur})", end.format("%H:%M")))
        }
        None => Some(format!("{start_str} – 中断")),
    }
}

pub(super) fn render_markdown(note: &Note, memos: &[Memo], cuts: &[CutRange]) -> String {
    let mut cursor = MemoCursor::new(memos, cuts, true);
    let mut out = format!("# {}\n\n", note.meta.title);
    if let Some(h) = header_line(note) {
        out.push_str(&h);
        out.push_str("\n\n");
    }
    for seg in &note.segments {
        cursor.before(seg.start_ms, &mut out);
        out.push_str(&format!(
            "**[{}] {}** {}\n\n",
            label(seg, &note.speakers),
            format_ts(seg.start_ms),
            seg.text
        ));
    }
    cursor.rest(&mut out);
    out
}

pub(super) fn render_text(note: &Note, memos: &[Memo], cuts: &[CutRange]) -> String {
    let mut cursor = MemoCursor::new(memos, cuts, false);
    let mut out = format!("{}\n\n", note.meta.title);
    if let Some(h) = header_line(note) {
        out.push_str(&h);
        out.push_str("\n\n");
    }
    for seg in &note.segments {
        cursor.before(seg.start_ms, &mut out);
        out.push_str(&format!(
            "[{}] {} {}\n",
            label(seg, &note.speakers),
            format_ts(seg.start_ms),
            seg.text
        ));
    }
    cursor.rest(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::writer::NoteWriter;
    use crate::store::NoteStore;
    use serde_json;

    fn memo_note() -> Note {
        let seg = |seq: u64, s: u64, text: &str| crate::store::SegmentRecord {
            seq, source: "mic".into(), text: text.into(), start_ms: s, end_ms: s + 1000,
            speaker: None, rms: None, multi: None,
        };
        Note {
            meta: crate::store::NoteMeta {
                schema_version: 1, id: "x".into(), title: "t".into(), started_at: String::new(),
                ended_at: None, state: "complete".into(), calendar: None, calendar_cleared: false,
                attendees: vec![], attendees_removed: vec![], asr_engine: None, imported_from: None,
            },
            segments: vec![seg(0, 0, "一"), seg(1, 10_000, "二")],
            suppressed_segments: vec![],
            skipped_lines: 0,
            speakers: Default::default(),
        }
    }

    #[test]
    fn memo_section_goes_before_body_and_keeps_structure() {
        let note = memo_note();
        let doc = "## 决议 <!-- 00:16 -->\n\n- 周二上线 <!-- 00:16 -->\n  - [ ] 回滚 <!-- 00:31 -->\n\n```\nkubectl rollout\n```\n\n📍 <!-- 00:10 -->\n\n\n\n定了 周一封版 <!-- 00:05 -->\n";
        let memos = crate::store::memos::export_lines(doc);
        let cuts = [CutRange { start_ms: 9_000, end_ms: 11_000 }];
        let md = render_markdown(&note, &memos, &cuts);
        let want = "## 备注\n\n#### `00:16` 决议\n\n- `00:16` 周二上线\n  - [ ] `00:31` 回滚\n\n```\nkubectl rollout\n```\n\n`00:10` 🔖 时间标记(该时段已删减)\n\n`00:05` 定了 周一封版\n\n---\n\n";
        assert!(md.contains(want), "{md}");
        assert!(md.find("## 备注").unwrap() < md.find("] 00:00:00** 一").unwrap(), "{md}");
        let txt = render_text(&note, &memos, &cuts);
        let py = render_text(&note, &crate::store::memos::export_lines("代码 <!-- 00:01 -->\n```\nif ok:\n    run()\n```\n"), &[]);
        assert!(py.contains("    if ok:\n        run()\n"), "{py}");
        assert!(txt.contains("备注:\n[00:00:16] 决议\n\n[00:00:16] 周二上线\n[00:00:31] 回滚\n\n    ```\n    kubectl rollout\n    ```\n\n[00:00:10] 时间标记(该时段已删减)\n\n[00:00:05] 定了 周一封版\n\n"), "{txt}");
        // 无备注时与旧输出逐字节一致
        assert_eq!(render_markdown(&note, &[], &[]), render_note(&note, "md").unwrap());
    }

    #[test]
    fn refined_memo_section_skips_freeform_blocks() {
        let doc: RefinedDoc = serde_json::from_value(serde_json::json!({
            "schema_version": 2,
            "generated_at": "2026-07-30T00:00:00Z",
            "stages": { "filter": "done", "recluster": "done", "llm": "done" },
            "discarded_seqs": [],
            "paragraphs": [
                { "speaker": "", "start_ms": 0, "end_ms": 0, "text": "## 手写", "source_seqs": [] },
                { "speaker": "S1", "name": "张三", "start_ms": 0, "end_ms": 4000, "text": "甲", "source_seqs": [0] }
            ]
        }))
        .unwrap();
        let md = render_refined_with_memos("标题", &doc, true, &crate::store::memos::export_lines("中间 <!-- 00:06 -->\n"), &[]);
        let (h, m, a) = (md.find("## 手写").unwrap(), md.find("`00:06` 中间").unwrap(), md.find("甲").unwrap());
        assert!(h < m && m < a, "{md}");
        assert_eq!(render_refined("标题", &doc, true), render_refined_with_memos("标题", &doc, true, &[], &[]));
    }

    #[test]
    fn format_ts_is_hhmmss() {
        assert_eq!(format_ts(0), "00:00:00");
        assert_eq!(format_ts(83_000), "00:01:23");
        assert_eq!(format_ts(4_083_000), "01:08:03");
    }

    #[test]
    fn human_duration_formats() {
        assert_eq!(human_duration(4080), "1 小时 8 分");
        assert_eq!(human_duration(723), "12 分 3 秒");
        assert_eq!(human_duration(45), "45 秒");
    }

    #[test]
    fn export_md_and_txt() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "今天开会讨论项目进度。", 83_000, 86_000, None, None)
            .unwrap();
        w.append_final(
            "system",
            "好的，先看上周的问题。",
            91_000,
            94_000,
            None,
            None,
        )
        .unwrap();
        w.finalize(chrono::Local::now()).unwrap();

        let store = NoteStore::new(tmp.path().to_path_buf());
        let md_path = out.path().join("out.md");
        store.export_to(&id, "md", None, &md_path, None).unwrap();
        let md = std::fs::read_to_string(&md_path).unwrap();
        let title = store.load(&id).unwrap().meta.title;
        assert!(md.starts_with(&format!("# {title}\n")), "首行为标题: {md}");
        assert!(
            md.contains("**[我] 00:01:23** 今天开会讨论项目进度。"),
            "{md}"
        );
        assert!(
            md.contains("**[对方] 00:01:31** 好的，先看上周的问题。"),
            "{md}"
        );

        let txt_path = out.path().join("out.txt");
        store.export_to(&id, "txt", None, &txt_path, None).unwrap();
        let txt = std::fs::read_to_string(&txt_path).unwrap();
        assert!(
            txt.contains("[我] 00:01:23 今天开会讨论项目进度。"),
            "{txt}"
        );
        assert!(!txt.contains("**"), "纯文本无 markdown 记号");

        assert!(
            store
                .export_to(&id, "pdf", None, &out.path().join("out.pdf"), None)
                .is_err(),
            "未知格式报错"
        );
    }

    /// 圈定范围只导重叠段:整段保留不切句;两头都不沾的段被滤掉;空范围报错。
    #[test]
    fn export_range_keeps_overlapping_segments_only() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "第一段。", 83_000, 86_000, None, None).unwrap();
        w.append_final("system", "第二段。", 91_000, 94_000, None, None).unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());

        // 范围只罩住第二段
        let dest = out.path().join("late.md");
        store.export_to(&id, "md", None, &dest, Some((90_000, 95_000))).unwrap();
        let md = std::fs::read_to_string(&dest).unwrap();
        assert!(!md.contains("第一段。"), "{md}");
        assert!(md.contains("第二段。"), "{md}");

        // 范围压着第一段尾巴(85s):跨界段整段保留
        let dest2 = out.path().join("both.md");
        store.export_to(&id, "md", None, &dest2, Some((85_000, 95_000))).unwrap();
        let md2 = std::fs::read_to_string(&dest2).unwrap();
        assert!(md2.contains("第一段。") && md2.contains("第二段。"), "{md2}");

        // 空范围报错
        assert!(store.export_to(&id, "md", None, &out.path().join("z.md"), Some((5_000, 5_000))).is_err());

        // 剪辑表:完全罩住第一段的删减 → 文字导出剔除;跨界删减(只压住第二段开头)→ 保留
        let note_dir = store.note_dir(&id).unwrap();
        crate::store::edits::add_cut(&note_dir, 82_000, 87_000, 200_000).unwrap();
        crate::store::edits::add_cut(&note_dir, 90_000, 92_000, 200_000).unwrap();
        let dest3 = out.path().join("cutaway.md");
        store.export_to(&id, "md", None, &dest3, None).unwrap();
        let md3 = std::fs::read_to_string(&dest3).unwrap();
        assert!(!md3.contains("第一段。"), "整段被删减的文字不导出: {md3}");
        assert!(md3.contains("第二段。"), "跨界段整段保留: {md3}");
    }

    /// 修订稿同样按重叠过滤段落。
    #[test]
    fn export_range_filters_refined_paragraphs() {
        use crate::store::{RefineStages, RefinedDoc, RefinedParagraph};
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "占位。", 0, 1_000, None, None).unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let para = |start: u64, end: u64, text: &str| RefinedParagraph {
            speaker: "S1".into(),
            name: Some("甲".into()),
            person_id: None,
            start_ms: start,
            end_ms: end,
            text: text.into(),
            source_seqs: vec![],
            mentions: vec![],
        };
        let doc = RefinedDoc {
            llm_failed_paragraphs: Vec::new(),
            schema_version: 1,
            generated_at: String::new(),
            written_at: String::new(),
            writer_pid: 0,
            finished_at: String::new(),
            writer_run: String::new(),
            llm_model: None,
            stages: RefineStages {
                filter: "done".into(),
                recluster: "done".into(),
                llm: "done".into(),
                entities: "off".into(),
                relations: "off".into(),
            },
            discarded_seqs: vec![],
            entities: vec![],
            graph_extraction: None,
            relations: vec![],
            graph_support_mentions: vec![],
            revision: 0,
            stale: false,
            paragraphs: vec![para(0, 10_000, "开场。"), para(60_000, 70_000, "中段。"), para(120_000, 130_000, "收尾。")],
        };
        let dest = out.path().join("mid.md");
        store.export_to(&id, "md", Some(&doc), &dest, Some((50_000, 80_000))).unwrap();
        let md = std::fs::read_to_string(&dest).unwrap();
        assert!(md.contains("中段。"), "{md}");
        assert!(!md.contains("开场。") && !md.contains("收尾。"), "{md}");
    }

    /// 关键实体一节:有白名单类型实体才出现,按提及数降序,带中文类型标签;
    /// date/task 等类型不进导出(与笔记页清单同口径)。
    #[test]
    fn export_refined_renders_entity_section() {
        use crate::store::{Entity, Mention, RefineStages, RefinedDoc, RefinedParagraph};
        let para = RefinedParagraph {
            speaker: "S1".into(),
            name: Some("甲".into()),
            person_id: None,
            start_ms: 0,
            end_ms: 5_000,
            text: "巨凡科技聊足球数据,巨凡科技很感兴趣".into(),
            source_seqs: vec![],
            mentions: vec![
                Mention { id: "m1".into(), entity: "ent_1".into(), start: 0, end: 4 },
                Mention { id: "m2".into(), entity: "ent_1".into(), start: 11, end: 15 },
            ],
        };
        let doc = RefinedDoc {
            llm_failed_paragraphs: vec![],
            schema_version: 2,
            generated_at: "t".into(),
            written_at: String::new(),
            writer_pid: 0,
            finished_at: String::new(),
            writer_run: String::new(),
            llm_model: None,
            stages: RefineStages { filter: "done".into(), recluster: "done".into(), llm: "done".into(), entities: "done".into(), relations: "off".into() },
            discarded_seqs: vec![],
            entities: vec![
                Entity { id: "ent_1".into(), kind: "org".into(), name: "巨凡科技".into(), aliases: vec![] },
                Entity { id: "ent_2".into(), kind: "date".into(), name: "9月30日".into(), aliases: vec![] },
            ],
            graph_extraction: None,
            relations: vec![],
            graph_support_mentions: vec![],
            revision: 0,
            stale: false,
            paragraphs: vec![para],
        };
        let md = render_refined("标题", &doc, true);
        assert!(md.contains("## 关键实体"), "{md}");
        assert!(md.contains("**巨凡科技** · 组织(提及 2 次)"), "{md}");
        assert!(!md.contains("9月30日"), "date 类型不进导出: {md}");
    }

    /// 用户插入的自由块(无说话人,start==end==0)不参与范围/删减过滤:从 0 开始的
    /// 删减曾把它当成"完全落在删减内"一并抹掉(Codex 审出)。
    #[test]
    fn export_keeps_speakerless_free_blocks_despite_range_and_cuts() {
        use crate::store::{RefineStages, RefinedDoc, RefinedParagraph};
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "占位。", 0, 1_000, None, None).unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let free = RefinedParagraph {
            speaker: String::new(),
            name: None,
            person_id: None,
            start_ms: 0,
            end_ms: 0,
            text: "# 我的手写标题".into(),
            source_seqs: vec![],
            mentions: vec![],
        };
        let spoken = RefinedParagraph {
            speaker: "S1".into(),
            name: Some("甲".into()),
            person_id: None,
            start_ms: 60_000,
            end_ms: 70_000,
            text: "有声段。".into(),
            source_seqs: vec![],
            mentions: vec![],
        };
        let doc = RefinedDoc {
            llm_failed_paragraphs: Vec::new(),
            schema_version: 1,
            generated_at: String::new(),
            written_at: String::new(),
            writer_pid: 0,
            finished_at: String::new(),
            writer_run: String::new(),
            llm_model: None,
            stages: RefineStages {
                filter: "done".into(),
                recluster: "done".into(),
                llm: "done".into(),
                entities: "off".into(),
                relations: "off".into(),
            },
            discarded_seqs: vec![],
            entities: vec![],
            graph_extraction: None,
            relations: vec![],
            graph_support_mentions: vec![],
            revision: 0,
            stale: false,
            paragraphs: vec![free, spoken],
        };
        // 从 0 开始的删减 + 只罩住后半的范围:自由块两关都要活下来
        let note_dir = store.note_dir(&id).unwrap();
        crate::store::edits::add_cut(&note_dir, 0, 5_000, 100_000).unwrap();
        let dest = out.path().join("free.md");
        store.export_to(&id, "md", Some(&doc), &dest, Some((50_000, 90_000))).unwrap();
        let md = std::fs::read_to_string(&dest).unwrap();
        assert!(md.contains("我的手写标题"), "自由块不被范围/删减掐掉: {md}");
        assert!(md.contains("有声段。"), "{md}");
    }

    #[test]
    fn export_refined_renders_paragraphs_with_label_fallbacks() {
        use crate::store::{RefineStages, RefinedDoc, RefinedParagraph};
        let tmp = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "原始句。", 0, 2000, Some("S1"), None)
            .unwrap();
        w.finalize(chrono::Local::now()).unwrap();

        let para = |speaker: &str, name: Option<&str>, person: Option<&str>, text: &str| {
            RefinedParagraph {
                speaker: speaker.into(),
                name: name.map(str::to_string),
                person_id: person.map(str::to_string),
                start_ms: 0,
                end_ms: 2000,
                text: text.into(),
                source_seqs: vec![0],
                mentions: vec![],
            }
        };
        let doc = RefinedDoc {
            llm_failed_paragraphs: Vec::new(),
            schema_version: 1,
            generated_at: "t".into(),
            written_at: String::new(),
            writer_pid: 0,
            finished_at: String::new(),
            writer_run: String::new(),
            llm_model: None,
            stages: RefineStages {
                filter: "done".into(),
                recluster: "done".into(),
                llm: "done".into(),
                entities: "off".into(),
                relations: "off".into(),
            },
            discarded_seqs: vec![],
            entities: vec![],
            graph_extraction: None,
            relations: vec![],
            graph_support_mentions: vec![],
            revision: 0,
            stale: false,
            paragraphs: vec![
                para("R1", Some("张三"), Some("P1"), "有名字用名字。"),
                para("R2", None, Some("P4"), "无名有关联用全局编号。"),
                para("R3", None, None, "全无按 R 簇号兜底。"),
            ],
        };
        let store = NoteStore::new(tmp.path().to_path_buf());
        let out = tempfile::tempdir().unwrap();
        let dest = out.path().join("refined.md");
        store.export_to(&id, "md", Some(&doc), &dest, None).unwrap();
        let md = std::fs::read_to_string(&dest).unwrap();
        assert!(md.contains("**张三** `[00:00:00]`"), "{md}");
        assert!(md.contains("**说话人 4**"), "关联人物按 P 号: {md}");
        assert!(md.contains("**说话人 3**"), "未关联按 R 号: {md}");
        assert!(md.contains("有名字用名字。"), "{md}");
        assert!(!md.contains("原始句。"), "Aing 导出不含原始段: {md}");
        // 同一目标再按原始稿导出:原子替换覆盖为原始内容(所见即所得,后导为准)。
        store.export_to(&id, "md", None, &dest, None).unwrap();
        let md2 = std::fs::read_to_string(&dest).unwrap();
        assert!(md2.contains("原始句。"), "{md2}");
    }

    #[test]
    fn export_uses_speaker_name_when_present() {
        let mut speakers = std::collections::BTreeMap::new();
        speakers.insert(
            "S1".to_string(),
            crate::store::SpeakerMeta {
                name: "张三".into(),
                sources: vec![],
                centroid: None,
                count: 0,
                person_id: None, multi_speaker: false, reserved_by: None, split_born: false, hint_person: None,
            },
        );
        let note = crate::store::Note {
            meta: crate::store::NoteMeta {
                schema_version: 1,
                id: "x".into(),
                title: "t".into(),
                started_at: String::new(),
                ended_at: None,
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
            },
            segments: vec![
                crate::store::SegmentRecord {
                    seq: 0,
                    source: "mic".into(),
                    text: "hi".into(),
                    start_ms: 0,
                    end_ms: 1000,
                    speaker: Some("S1".into()),
                    rms: None, multi: None,
                },
                crate::store::SegmentRecord {
                    seq: 1,
                    source: "system".into(),
                    text: "yo".into(),
                    start_ms: 1000,
                    end_ms: 2000,
                    speaker: Some("S2".into()), // 表中无此 id
                    rms: None, multi: None,
                },
                crate::store::SegmentRecord {
                    seq: 2,
                    source: "mic".into(),
                    text: "plain".into(),
                    start_ms: 2000,
                    end_ms: 3000,
                    speaker: None,
                    rms: None, multi: None,
                },
            ],
            suppressed_segments: vec![],
            skipped_lines: 0,
            speakers,
        };
        let md = render_markdown(&note, &[], &[]);
        assert!(md.contains("**[张三] 00:00:00** hi"), "{md}");
        assert!(
            md.contains("**[说话人 2] 00:00:01** yo"),
            "无名兜底为「说话人 N」: {md}"
        );
        assert!(
            md.contains("**[我] 00:00:02** plain"),
            "speaker null 仍走 我/对方: {md}"
        );
    }

    #[test]
    fn header_line_covers_normal_interrupted_and_corrupt() {
        // Test normal case: both started_at and ended_at are valid
        let note_normal = crate::store::Note {
            meta: crate::store::NoteMeta {
                schema_version: 1,
                id: "x".into(),
                title: "t".into(),
                started_at: "2026-07-03T15:04:00+08:00".into(),
                ended_at: Some("2026-07-03T16:12:00+08:00".into()),
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
            },
            segments: vec![],
            suppressed_segments: vec![],
            skipped_lines: 0,
            speakers: Default::default(),
        };
        let md_normal = render_markdown(&note_normal, &[], &[]);
        assert!(
            md_normal.contains("2026-07-03 15:04 – 16:12(1 小时 8 分)"),
            "normal case should contain time range with half-width brackets: {md_normal}"
        );

        // Test interrupted case: ended_at is None
        let note_interrupted = crate::store::Note {
            meta: crate::store::NoteMeta {
                schema_version: 1,
                id: "x".into(),
                title: "t".into(),
                started_at: "2026-07-03T15:04:00+08:00".into(),
                ended_at: None,
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
            },
            segments: vec![],
            suppressed_segments: vec![],
            skipped_lines: 0,
            speakers: Default::default(),
        };
        let md_interrupted = render_markdown(&note_interrupted, &[], &[]);
        assert!(
            md_interrupted.contains("2026-07-03 15:04 – 中断"),
            "interrupted case should contain 中断: {md_interrupted}"
        );

        // Test corrupt case: started_at is empty
        let note_corrupt = crate::store::Note {
            meta: crate::store::NoteMeta {
                schema_version: 1,
                id: "x".into(),
                title: "t".into(),
                started_at: String::new(),
                ended_at: None,
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
            },
            segments: vec![],
            suppressed_segments: vec![],
            skipped_lines: 0,
            speakers: Default::default(),
        };
        let md_corrupt = render_markdown(&note_corrupt, &[], &[]);
        assert!(
            !md_corrupt.contains(" – "),
            "corrupt case should not contain ` – ` (header_line skipped): {md_corrupt}"
        );
        assert!(
            md_corrupt.contains("# t"),
            "corrupt case should still contain title: {md_corrupt}"
        );
    }

    #[test]
    fn export_inherits_display_order_and_blank_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "后说的", 5000, 6000, None, None)
            .unwrap();
        w.append_final("system", "  ", 500, 900, None, None)
            .unwrap();
        w.append_final("mic", "先说的", 1000, 1500, None, None)
            .unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let out = tempfile::tempdir().unwrap();
        let dest = out.path().join("order.txt");
        store.export_to(&id, "txt", None, &dest, None).unwrap();
        let txt = std::fs::read_to_string(&dest).unwrap();
        let (i_first, i_later) = (txt.find("先说的").unwrap(), txt.find("后说的").unwrap());
        assert!(i_first < i_later, "导出按 start_ms 序而非落盘序: {txt}");
        assert_eq!(
            txt.lines().filter(|l| l.starts_with('[')).count(),
            2,
            "空白段被过滤,只剩两段: {txt}"
        );
    }

    #[test]
    fn render_refined_skips_prefix_for_speakerless_blocks() {
        let doc: RefinedDoc = serde_json::from_value(serde_json::json!({
            "schema_version": 2,
            "generated_at": "2026-07-30T00:00:00Z",
            "stages": { "filter": "done", "recluster": "done", "llm": "done" },
            "discarded_seqs": [],
            "paragraphs": [
                { "speaker": "", "start_ms": 0, "end_ms": 0, "text": "## 会议纪要", "source_seqs": [] },
                { "speaker": "R1", "start_ms": 0, "end_ms": 1000, "text": "正文", "source_seqs": [1] }
            ]
        }))
        .unwrap();
        let md = render_refined("标题", &doc, true);
        assert!(md.contains("## 会议纪要\n\n"), "无说话人块只出正文: {md}");
        assert!(!md.contains("****"), "不得出现空名加粗前缀: {md}");
        assert!(md.contains("**说话人 1** `[00:00:00]`"), "有说话人的段保持原格式: {md}");
        let txt = render_refined("标题", &doc, false);
        assert!(txt.contains("\n## 会议纪要\n"), "txt 同样跳过前缀: {txt}");
    }
}

#[cfg(test)]
mod export_to_tests {
    use crate::store::writer::NoteWriter;
    use crate::store::NoteStore;

    /// 建一条单段笔记,返回 (notes 根目录, 导出目录, store, id)。
    fn setup() -> (tempfile::TempDir, tempfile::TempDir, NoteStore, String) {
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "保存对话框导出。", 1_000, 2_000, None, None).unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        (tmp, out, store, id)
    }

    /// 导出到用户选定路径(保存对话框流程):内容与 render 完全一致,写到任意 dest,
    /// 不再往笔记数据目录塞 transcript.md(那是旧"导出后开文件夹"流程的产物)。
    #[test]
    fn export_to_writes_rendered_content_at_dest() {
        let (_tmp, out, store, id) = setup();
        let dest = out.path().join("我的会议-20260729-1630.md");
        store.export_to(&id, "md", None, &dest, None).unwrap();
        let written = std::fs::read_to_string(&dest).unwrap();
        assert_eq!(written, store.render(&id, "md").unwrap(), "内容须与 render 同源");
        assert!(!store.note_dir(&id).unwrap().join("transcript.md").exists(),
            "export_to 不应在笔记目录残留 transcript.md");
        let leftovers: Vec<_> = std::fs::read_dir(out.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "原子写入不应残留临时文件");
    }

    /// 覆盖已有文件:成功后为完整新内容(临时文件 + rename,不经过截断态)。
    #[test]
    fn export_to_atomically_overwrites_existing_file() {
        let (_tmp, out, store, id) = setup();
        let dest = out.path().join("已有.md");
        std::fs::write(&dest, "用户原有的重要内容").unwrap();
        store.export_to(&id, "md", None, &dest, None).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), store.render(&id, "md").unwrap());
    }

    #[test]
    fn export_to_rejects_unknown_format() {
        let (_tmp, out, store, id) = setup();
        assert!(store.export_to(&id, "pdf", None, &out.path().join("x.pdf"), None).is_err());
    }

    /// 相对路径解析随进程 CWD 漂移,UI 报告的路径会与实际落盘不符 → 直接拒绝。
    #[test]
    fn export_to_rejects_relative_dest() {
        let (_tmp, _out, store, id) = setup();
        let err = store
            .export_to(&id, "md", None, std::path::Path::new("相对.md"), None)
            .unwrap_err();
        assert!(err.to_string().contains("绝对路径"), "{err}");
    }

    /// 兜底守卫:目标落在笔记数据目录内会毁掉笔记本体(segments.jsonl/meta.json),拒绝。
    #[test]
    fn export_to_rejects_dest_inside_notes_dir() {
        let (tmp, _out, store, id) = setup();
        let inside = store.note_dir(&id).unwrap().join("meta.json");
        let err = store.export_to(&id, "md", None, &inside, None).unwrap_err();
        assert!(err.to_string().contains("笔记数据目录"), "{err}");
        let root_level = tmp.path().join("x.md");
        assert!(store.export_to(&id, "md", None, &root_level, None).is_err());
    }

    /// 父目录不存在不再代建(保存对话框保证父目录存在),ENOENT 直接报错。
    #[test]
    fn export_to_errors_on_missing_parent() {
        let (_tmp, out, store, id) = setup();
        let dest = out.path().join("不存在的目录/x.md");
        assert!(store.export_to(&id, "md", None, &dest, None).is_err());
    }
}

#[cfg(test)]
mod export_audio_to_tests {
    use crate::pipeline::recording_sink::MIXED_TRACK;
    use crate::store::audio::AudioTrackWriter;
    use crate::store::writer::NoteWriter;
    use crate::store::NoteStore;

    /// 建一条单段笔记,返回 (notes 根目录, 导出目录, store, id)——与 export_to_tests::setup
    /// 同款建档辅助。
    fn fixture_note() -> (tempfile::TempDir, tempfile::TempDir, NoteStore, String) {
        let tmp = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), chrono::Local::now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "音频导出。", 1_000, 2_000, None, None).unwrap();
        w.finalize(chrono::Local::now()).unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        (tmp, out, store, id)
    }

    /// 在 note_dir 下落一条真实可被 mixed_track 识别的成品轨(与 audio.rs
    /// mixed_track_returns_the_mixed_source_with_consistent_semantics 同款写法:
    /// 走 AudioTrackWriter 而非手写字节,保证 WAV 头合法、字节数超过 HEADER_LEN,
    /// mixed_track 才认得出这条轨)。
    fn write_mixed_track(note_dir: &std::path::Path) {
        let mut w = AudioTrackWriter::new(note_dir, MIXED_TRACK, 0);
        let _ = w.append(&vec![0.2f32; 8_000]); // 0.5s @ 16kHz，足够超过 44 字节头
        drop(w);
    }

    #[test]
    fn export_audio_to_copies_mixed_track_to_dest() {
        let (_tmp, out, store, id) = fixture_note();
        let note_dir = store.note_dir(&id).unwrap();
        write_mixed_track(&note_dir);
        let source_bytes = std::fs::read(note_dir.join("mixed.wav")).unwrap();
        let dest = out.path().join("a.wav");
        store.export_audio_to(&id, &dest, None).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), source_bytes);
    }

    /// 圈定范围裁剪 WAV:字节精确——头重写为切片长,数据区与源文件同位切片逐字节相等;
    /// 终点越过音频末尾按钳到末尾处理(游标停在时间轴尾巴之外属正常)。
    #[test]
    fn export_audio_to_clips_wav_byte_exact_and_clamps_tail() {
        use crate::store::audio::ms_to_bytes;
        const HEADER: usize = 44;
        let (_tmp, out, store, id) = fixture_note();
        let note_dir = store.note_dir(&id).unwrap();
        write_mixed_track(&note_dir); // 0.5s @16k s16 = 16000 字节数据
        let source = std::fs::read(note_dir.join("mixed.wav")).unwrap();

        let dest = out.path().join("clip.wav");
        store.export_audio_to(&id, &dest, Some((100, 300))).unwrap();
        let clipped = std::fs::read(&dest).unwrap();
        let (from, to) = (ms_to_bytes(100) as usize, ms_to_bytes(300) as usize);
        assert_eq!(clipped.len(), HEADER + (to - from));
        assert_eq!(&clipped[HEADER..], &source[HEADER + from..HEADER + to], "数据区同位切片");
        let declared = u32::from_le_bytes(clipped[40..44].try_into().unwrap()) as usize;
        assert_eq!(declared, to - from, "头部 data 尺寸与切片一致");

        // 终点越界:钳到末尾而非报错
        let dest2 = out.path().join("clip-tail.wav");
        store.export_audio_to(&id, &dest2, Some((100, 999_000))).unwrap();
        let tail = std::fs::read(&dest2).unwrap();
        assert_eq!(tail.len(), HEADER + (source.len() - HEADER - from));

        // 起点已在音频末尾之外:报错且不留半成品
        assert!(store.export_audio_to(&id, &out.path().join("x.wav"), Some((600_000, 700_000))).is_err());
        assert!(!out.path().join("x.wav").exists());

        // 空范围:报错
        assert!(store.export_audio_to(&id, &out.path().join("y.wav"), Some((300, 300))).is_err());
    }

    /// afconvert 解出的 WAV 不是 44 字节标准头(40 字节 fmt 块 + FLLR 填充块):
    /// clip_wav 必须逐块定位 data,按固定偏移裁会把元数据当音频(Codex 审出)。
    #[test]
    fn clip_wav_handles_afconvert_style_headers() {
        use crate::store::audio::ms_to_bytes;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("weird.wav");
        let pcm: Vec<u8> = (0u16..8000).flat_map(|i| (i as i16).to_le_bytes()).collect(); // 0.5s @16k s16
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0u32.to_le_bytes()); // 总长占位:解析按块走
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 40]);
        bytes.extend_from_slice(b"FLLR");
        bytes.extend_from_slice(&100u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 100]);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&pcm);
        std::fs::write(&src, &bytes).unwrap();

        let dest = dir.path().join("cut.wav");
        super::splice_wav(&src, &dest, &[(100, 300)]).unwrap();
        let cut = std::fs::read(&dest).unwrap();
        let (from, to) = (ms_to_bytes(100) as usize, ms_to_bytes(300) as usize);
        assert_eq!(&cut[44..], &pcm[from..to], "data 从块内正确偏移取出");
        let declared = u32::from_le_bytes(cut[40..44].try_into().unwrap()) as usize;
        assert_eq!(declared, to - from);
    }

    /// 剪辑表参与音频导出:无圈选范围但有删减 → 拼接掉被删段;字节级核对两段
    /// 保留区拼接的连续性与头部总长。
    #[test]
    fn export_audio_to_splices_out_cuts() {
        use crate::store::audio::ms_to_bytes;
        const HEADER: usize = 44;
        let (_tmp, out, store, id) = fixture_note();
        let note_dir = store.note_dir(&id).unwrap();
        write_mixed_track(&note_dir); // 0.5s
        let source = std::fs::read(note_dir.join("mixed.wav")).unwrap();
        crate::store::edits::add_cut(&note_dir, 200, 300, 500).unwrap();

        let dest = out.path().join("spliced.wav");
        store.export_audio_to(&id, &dest, None).unwrap();
        let got = std::fs::read(&dest).unwrap();
        let (c0, c1) = (ms_to_bytes(200) as usize, ms_to_bytes(300) as usize);
        let mut want = Vec::new();
        want.extend_from_slice(&source[HEADER..HEADER + c0]);
        want.extend_from_slice(&source[HEADER + c1..]);
        assert_eq!(&got[HEADER..], &want[..], "被删段之外逐字节保留、顺序拼接");
        let declared = u32::from_le_bytes(got[40..44].try_into().unwrap()) as usize;
        assert_eq!(declared, want.len());

        // 圈选范围与删减叠加:范围 [100,400) 再抠掉 [200,300)
        let dest2 = out.path().join("range-and-cut.wav");
        store.export_audio_to(&id, &dest2, Some((100, 400))).unwrap();
        let got2 = std::fs::read(&dest2).unwrap();
        let (r0, r1) = (ms_to_bytes(100) as usize, ms_to_bytes(400) as usize);
        let mut want2 = Vec::new();
        want2.extend_from_slice(&source[HEADER + r0..HEADER + c0]);
        want2.extend_from_slice(&source[HEADER + c1..HEADER + r1]);
        assert_eq!(&got2[HEADER..], &want2[..]);

        // 范围整个落在删减里 → 报错不留半成品
        crate::store::edits::add_cut(&note_dir, 0, 500, 500).unwrap();
        assert!(store.export_audio_to(&id, &out.path().join("z.wav"), None).is_err());
        assert!(!out.path().join("z.wav").exists());
    }

    #[test]
    fn export_audio_to_errors_when_no_mixed_track() {
        let (_tmp, out, store, id) = fixture_note();
        assert!(store.export_audio_to(&id, &out.path().join("a.wav"), None).is_err());
    }

    #[test]
    fn export_audio_to_rejects_dest_inside_notes_dir() {
        let (_tmp, _out, store, id) = fixture_note();
        let note_dir = store.note_dir(&id).unwrap();
        write_mixed_track(&note_dir);
        assert!(store.export_audio_to(&id, &note_dir.join("a.wav"), None).is_err());
    }
}
