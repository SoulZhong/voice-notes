//! 备注附件:图片与文件拷进笔记目录的 `attachments/`,备注正文用普通 Markdown 引用它们。
//!
//! ```text
//! ![白板](attachments/白板.png) <!-- 03:12 -->
//!
//! 方案见 [报价单.pdf](attachments/报价单.pdf) <!-- 05:40 -->
//! ```
//!
//! - **相对路径**:`memo.md` 与 `attachments/` 同在笔记目录,整个目录搬走(数据目录迁移、
//!   手工备份)引用不断;在应用外用别的 Markdown 软件打开 `memo.md` 图片也能显示。
//! - **拷贝而不是引用原文件**:原文件被挪走/删掉不影响备注。
//! - **只增不删**:从备注里删掉引用不删文件——⌘Z 撤销要能把它找回来;文件随笔记一起删。
//! - 文件名尽量保留原名(人能认得),只把会破坏 Markdown 链接或路径的字符换成 `-`;
//!   重名且内容不同才加 `-2`、`-3`,内容相同直接复用(同一张图贴两次不占两份)。
//!
//! 附件不进 `memo.md` 的版本号与三方合并:它们是只增的独立文件,不需要锁。

use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const ATTACH_DIR: &str = "attachments";
/// 单个附件上限。备注附件是截图、文档这类东西,不是放大文件的地方。
pub const MAX_ATTACH_BYTES: u64 = 200 * 1024 * 1024;
/// 文件名(含扩展名)上限,按字符计。
const MAX_NAME_CHARS: usize = 80;

const IMAGE_EXTS: [&str; 9] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif", "heic"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attachment {
    /// 盘上的文件名(已净化、已去重)。
    pub name: String,
    /// 写进备注的相对路径:`attachments/<name>`。
    pub rel: String,
    /// 按图片内嵌显示(看扩展名)。
    pub image: bool,
    pub size: u64,
}

impl Attachment {
    fn of(name: String, size: u64) -> Self {
        Self { rel: format!("{ATTACH_DIR}/{name}"), image: is_image(&name), name, size }
    }
}

fn ext_of(name: &str) -> Option<String> {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase())
}

pub fn is_image(name: &str) -> bool {
    ext_of(name).is_some_and(|e| IMAGE_EXTS.contains(&e.as_str()))
}

/// 原始文件名 → 能安全放进路径与 Markdown 链接的文件名。保留中文与常见标点;空白、路径
/// 分隔符、Markdown/URL 里有含义的字符换成 `-`;不留前导点(不产生隐藏文件)。
pub fn safe_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut out = String::with_capacity(base.len());
    for c in base.chars() {
        let bad = c.is_whitespace()
            || c.is_control()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '(' | ')' | '[' | ']' | '{' | '}' | '#' | '%' | '&' | '`' | '!' | '\'' | '^' | '~' | '$' | '=' | '+' | ';' | ',' | '@');
        if bad {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(c);
        }
    }
    let out = out.trim_matches(|c| c == '-' || c == '.' || c == '_').to_string();
    let (stem, ext) = match out.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.chars().count() <= 10 => (s.to_string(), Some(e.to_string())),
        _ => (out, None),
    };
    let stem = stem.trim_end_matches(['-', '.']).to_string();
    let stem = if stem.is_empty() { "file".to_string() } else { stem };
    let ext_len = ext.as_ref().map_or(0, |e| e.chars().count() + 1);
    let stem: String = stem.chars().take(MAX_NAME_CHARS.saturating_sub(ext_len).max(1)).collect();
    match ext {
        Some(e) => format!("{stem}.{e}"),
        None => stem,
    }
}

fn dir_of(note_dir: &Path) -> PathBuf {
    note_dir.join(ATTACH_DIR)
}

fn same_content(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let Ok(n) = fa.read(&mut ba) else { return false };
        if n == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// 把已写好的临时文件 `tmp` 安顿成附件:同名同内容复用,同名不同内容加序号。
fn settle(note_dir: &Path, tmp: &Path, raw_name: &str) -> anyhow::Result<Attachment> {
    let dir = dir_of(note_dir);
    let size = std::fs::metadata(tmp)?.len();
    let wanted = safe_name(raw_name);
    let (stem, ext) = match wanted.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (wanted.clone(), String::new()),
    };
    for n in 1..10_000u32 {
        let name = if n == 1 { wanted.clone() } else { format!("{stem}-{n}{ext}") };
        let dest = dir.join(&name);
        if dest.exists() {
            if same_content(tmp, &dest) {
                let _ = std::fs::remove_file(tmp);
                return Ok(Attachment::of(name, size));
            }
            continue;
        }
        std::fs::rename(tmp, &dest)?;
        return Ok(Attachment::of(name, size));
    }
    anyhow::bail!("同名附件太多: {wanted}")
}

fn tmp_path(note_dir: &Path) -> anyhow::Result<PathBuf> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !note_dir.is_dir() {
        anyhow::bail!("笔记不存在");
    }
    let dir = dir_of(note_dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!(".tmp-{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed))))
}

fn too_big(size: u64) -> anyhow::Error {
    anyhow::anyhow!("附件太大({} MB,上限 {} MB)", size / 1024 / 1024, MAX_ATTACH_BYTES / 1024 / 1024)
}

/// 粘贴进来的内容(截图、从别处复制的文件)。
pub fn add_bytes(note_dir: &Path, raw_name: &str, bytes: &[u8]) -> anyhow::Result<Attachment> {
    if bytes.is_empty() {
        anyhow::bail!("附件是空的");
    }
    if bytes.len() as u64 > MAX_ATTACH_BYTES {
        return Err(too_big(bytes.len() as u64));
    }
    let tmp = tmp_path(note_dir)?;
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    settle(note_dir, &tmp, raw_name).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// 拖进来 / 文件选择框选的本机文件:拷一份。
pub fn add_file(note_dir: &Path, src: &Path) -> anyhow::Result<Attachment> {
    let meta = std::fs::metadata(src).map_err(|e| anyhow::anyhow!("读不到文件 {}: {e}", src.display()))?;
    if !meta.is_file() {
        anyhow::bail!("只能添加文件,不能添加文件夹: {}", src.display());
    }
    if meta.len() == 0 {
        anyhow::bail!("附件是空的");
    }
    if meta.len() > MAX_ATTACH_BYTES {
        return Err(too_big(meta.len()));
    }
    let raw_name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = tmp_path(note_dir)?;
    if let Err(e) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    settle(note_dir, &tmp, &raw_name).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// `%XX` 解码(非法序列原样保留)。Markdown 链接里的路径可能被别的软件编码过。
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 备注里的相对路径 → 盘上的附件文件。只认 `attachments/<单层文件名>`,不许跳出目录。
pub fn resolve(note_dir: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let name = attachment_name(rel).ok_or_else(|| anyhow::anyhow!("不是备注附件: {rel}"))?;
    let p = dir_of(note_dir).join(name);
    if !p.is_file() {
        anyhow::bail!("附件不存在: {rel}");
    }
    Ok(p)
}

/// 文本附件的开头 `limit` 字节(预览用),按 UTF-8 宽松解码;第二项 = 文件比这更长。
pub fn read_text_head(note_dir: &Path, rel: &str, limit: usize) -> anyhow::Result<(String, bool)> {
    let path = resolve(note_dir, rel)?;
    let len = std::fs::metadata(&path)?.len();
    let mut buf = Vec::with_capacity(limit.min(len as usize));
    std::fs::File::open(&path)?.take(limit as u64).read_to_end(&mut buf)?;
    let truncated = len > buf.len() as u64;
    // 截断处可能切在一个多字节字符中间:把末尾不完整的那几个字节去掉,不显示成乱码
    if truncated {
        if let Err(e) = std::str::from_utf8(&buf) {
            if e.error_len().is_none() {
                buf.truncate(e.valid_up_to());
            }
        }
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

/// `attachments/<name>`(可带 `./` 前缀、可被 `%XX` 编码)→ 文件名;别的一律 None。
pub fn attachment_name(rel: &str) -> Option<String> {
    let rel = rel.trim();
    let rel = rel.strip_prefix("./").unwrap_or(rel);
    let name = percent_decode(rel.strip_prefix(ATTACH_DIR)?.strip_prefix('/')?);
    let ok = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']) && name != "..";
    ok.then_some(name)
}

// ── 备注正文里的附件引用 ─────────────────────────────────────────────────

/// 一处附件引用在一行里的位置。
struct Ref {
    /// 整个 `![alt](attachments/x)` / `[label](attachments/x)` 的字节范围。
    start: usize,
    end: usize,
    /// 括号里目标的字节范围(不含 `<>` 与标题)。
    url_start: usize,
    url_end: usize,
    image: bool,
    label: String,
    name: String,
}

/// 找出一行里所有指向附件的图片/链接。手写扫描(不为它引正则):找 `](`,目标以
/// `attachments/` 开头才算,往回找配对的 `[`。备注里的链接文字不嵌套方括号(文件名已净化)。
fn find_refs(line: &str) -> Vec<Ref> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = line[from..].find("](") {
        let mid = from + i;
        from = mid + 2;
        let Some(close_rel) = line[mid + 2..].find(')') else { break };
        let close = mid + 2 + close_rel;
        let inner = &line[mid + 2..close];
        let lead = inner.len() - inner.trim_start().len();
        let mut url = inner.trim_start();
        let mut url_start = mid + 2 + lead;
        if let Some(r) = url.strip_prefix('<') {
            url = r.split('>').next().unwrap_or(r);
            url_start += 1;
        } else {
            url = url.split_whitespace().next().unwrap_or("");
        }
        let Some(name) = attachment_name(url) else { continue };
        let Some(open) = line[..mid].rfind('[') else { continue };
        let image = open > 0 && line.as_bytes()[open - 1] == b'!';
        out.push(Ref {
            start: if image { open - 1 } else { open },
            end: close + 1,
            url_start,
            url_end: url_start + url.len(),
            image,
            label: line[open + 1..mid].to_string(),
            name,
        });
        from = close + 1;
    }
    out
}

/// 给人/给 AI 看的文字:附件引用换成 `[图片:名字]` / `[附件:名字]`(时间轴小点、搜索、
/// Aing 提示、MCP 行视图、纯文本导出都读这个,不必懂 Markdown 链接)。
pub fn humanize(line: &str) -> String {
    let refs = find_refs(line);
    if refs.is_empty() {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for r in &refs {
        out.push_str(&line[at..r.start]);
        let label = r.label.trim();
        let shown = if label.is_empty() { r.name.as_str() } else { label };
        out.push_str(if r.image { "[图片:" } else { "[附件:" });
        out.push_str(shown);
        out.push(']');
        at = r.end;
    }
    out.push_str(&line[at..]);
    out
}

/// 绝对路径 → `file://` 地址(空格、中文等按 UTF-8 做 `%XX` 编码)。
fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with('/') { "file://" } else { "file:///" });
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 导出用:把一行里的相对附件路径换成本机绝对地址(`file://…`)。导出的 Markdown 不在笔记
/// 目录里,相对路径会全断;换成绝对地址后,在本机打开导出文件图片照常显示。
pub fn absolutize(line: &str, note_dir: &Path) -> String {
    let refs = find_refs(line);
    if refs.is_empty() {
        return line.to_string();
    }
    let dir = dir_of(note_dir);
    let mut out = String::with_capacity(line.len() + refs.len() * 64);
    let mut at = 0;
    for r in &refs {
        out.push_str(&line[at..r.url_start]);
        out.push_str(&file_url(&dir.join(&r.name)));
        at = r.url_end;
    }
    out.push_str(&line[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_keeps_readable_names_and_strips_trouble() {
        assert_eq!(safe_name("白板 照片 (1).PNG"), "白板-照片-1.PNG");
        assert_eq!(safe_name("/Users/a/报价单.pdf"), "报价单.pdf");
        assert_eq!(safe_name("C:\\tmp\\a b.docx"), "a-b.docx");
        assert_eq!(safe_name("..hidden"), "hidden");
        assert_eq!(safe_name("???"), "file");
        assert_eq!(safe_name("a[1]#2%.tar.gz"), "a-1-2-.tar.gz");
        let long = format!("{}.png", "长".repeat(200));
        let s = safe_name(&long);
        assert_eq!(s.chars().count(), MAX_NAME_CHARS);
        assert!(s.ends_with(".png"));
    }

    #[test]
    fn add_bytes_dedupes_same_content_and_numbers_different() {
        let d = tempfile::tempdir().unwrap();
        let a = add_bytes(d.path(), "图.png", b"one").unwrap();
        assert_eq!((a.name.as_str(), a.rel.as_str(), a.image, a.size), ("图.png", "attachments/图.png", true, 3));
        // 同名同内容:复用
        assert_eq!(add_bytes(d.path(), "图.png", b"one").unwrap().name, "图.png");
        // 同名不同内容:加序号
        let b = add_bytes(d.path(), "图.png", b"two").unwrap();
        assert_eq!(b.name, "图-2.png");
        assert_eq!(add_bytes(d.path(), "图.png", b"two").unwrap().name, "图-2.png");
        // 不留临时文件
        let names: Vec<String> = std::fs::read_dir(d.path().join(ATTACH_DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(add_bytes(d.path(), "x", b"").is_err());
        assert!(add_bytes(&d.path().join("gone"), "x", b"1").is_err());
    }

    #[test]
    fn add_file_copies_and_rejects_dirs() {
        let d = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let f = src.path().join("会议 纪要.pdf");
        std::fs::write(&f, b"%PDF").unwrap();
        let a = add_file(d.path(), &f).unwrap();
        assert_eq!((a.name.as_str(), a.image), ("会议-纪要.pdf", false));
        assert!(f.exists(), "原文件不动");
        assert_eq!(std::fs::read(resolve(d.path(), &a.rel).unwrap()).unwrap(), b"%PDF");
        assert!(add_file(d.path(), src.path()).is_err());
        assert!(add_file(d.path(), &src.path().join("没有")).is_err());
    }

    #[test]
    fn resolve_never_leaves_attachments_dir() {
        let d = tempfile::tempdir().unwrap();
        add_bytes(d.path(), "a.png", b"1").unwrap();
        std::fs::write(d.path().join("meta.json"), b"{}").unwrap();
        assert!(resolve(d.path(), "attachments/a.png").is_ok());
        assert!(resolve(d.path(), "./attachments/a.png").is_ok());
        for bad in ["attachments/../meta.json", "attachments/%2E%2E/meta.json", "meta.json", "/etc/passwd", "attachments/", "attachments/.x", "attachments/a/b.png", "attachmentsX/a.png"] {
            assert!(resolve(d.path(), bad).is_err(), "{bad}");
        }
        assert_eq!(attachment_name("attachments/%E5%9B%BE.png").as_deref(), Some("图.png"));
    }

    #[test]
    fn read_text_head_truncates_on_char_boundary() {
        let d = tempfile::tempdir().unwrap();
        let a = add_bytes(d.path(), "n.txt", "会议纪要".as_bytes()).unwrap();
        assert_eq!(read_text_head(d.path(), &a.rel, 100).unwrap(), ("会议纪要".to_string(), false));
        // 7 字节切在第三个字中间:只留完整的两个字
        assert_eq!(read_text_head(d.path(), &a.rel, 7).unwrap(), ("会议".to_string(), true));
        assert!(read_text_head(d.path(), "attachments/没有.txt", 10).is_err());
    }

    #[test]
    fn humanize_replaces_attachment_refs_only() {
        assert_eq!(humanize("看 ![白板](attachments/白板.png) 和 [报价.pdf](attachments/报价.pdf)"), "看 [图片:白板] 和 [附件:报价.pdf]");
        assert_eq!(humanize("![](attachments/a.png)"), "[图片:a.png]");
        assert_eq!(humanize("![x](<attachments/a b.png> \"t\")"), "[图片:x]");
        // 外链与普通文字不动
        let keep = "见 [官网](https://example.com) 和 [x] (y)";
        assert_eq!(humanize(keep), keep);
    }

    #[test]
    fn absolutize_points_at_note_dir() {
        let dir = Path::new("/data/Application Support/notes/n1");
        assert_eq!(
            absolutize("- ![白板](attachments/a.png) 与 [f](attachments/f.pdf)", dir),
            "- ![白板](file:///data/Application%20Support/notes/n1/attachments/a.png) 与 [f](file:///data/Application%20Support/notes/n1/attachments/f.pdf)"
        );
        assert_eq!(absolutize("没有附件", dir), "没有附件");
        assert!(absolutize("![x](attachments/图.png)", dir).contains("%E5%9B%BE.png"));
    }

    #[test]
    fn percent_decode_is_lenient() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
