use super::{
    write_meta_atomic, write_speakers_atomic, Note, NoteMeta, NoteSummary, SegmentRecord,
    SegmentSuppression, SpeakerMeta, SCHEMA_VERSION, SEGMENT_SUPPRESSIONS_FILE,
};
use std::collections::BTreeMap;
use std::fs;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// 非活动写者进程内互斥(P3 起为第二道防线)。命令路径已由 lifecycle actor
/// 单线程串行(七个编辑命令壳经 Msg::EditNote 入信箱,见 lifecycle/actor.rs
/// run_edit),不再依赖此锁;此锁保障**直接调用 store 层的路径**(单测/未来
/// 代码)不丢更新——NoteStore 每命令新建、无状态,speakers.json /
/// segments.jsonl 的 read-modify-write 之间若无互斥,并发编辑会整表互相
/// 覆盖丢更新(见 concurrent_speaker_edits_do_not_lose_updates)。锁内建于
/// 变更方法——调用方无法遗忘;编辑均为毫秒级稀有操作,零成本保留。
/// 跨进程互斥由 write_lock(flock)承担;活动写者走 actor 的 writer 槽,与此无关。
/// 毒化忽略(into_inner):每次落盘各自原子,持锁线程 panic 不留半写状态。
static EDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn edit_guard() -> std::sync::MutexGuard<'static, ()> {
    EDIT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 编辑前的跨进程写锁:录制会话(本进程或另一实例)持锁期间,一切整表
/// 重写被明确拒绝——这是对「双实例重写丢转写」事故的直接防线。
/// 返回值须存活到写盘完成(锁生命周期即保护窗口)。
fn write_lock(dir: &Path) -> anyhow::Result<super::notelock::NoteLock> {
    // 有界重试获取(见 NoteLock::acquire):吸收非阻塞 flock 在瞬时竞争下的假性占用。
    super::notelock::NoteLock::acquire(dir)
        .map_err(|e| anyhow::anyhow!("笔记目录锁不可用: {e}"))?
        .ok_or_else(|| {
            anyhow::anyhow!("该笔记正被占用(录制或转码中,可能来自另一个应用实例),请稍后再试")
        })
}

/// meta.json 专用的跨进程写锁(见 notelock::META_LOCK_FILE 的注释:为什么它不能
/// 与 `.note.lock` 共用)。文案刻意与 write_lock 不同——能撞上这把锁的只有另一处
/// **meta 编辑**(毫秒级),不是录制也不是转码,说成那样只会把人引到错的地方去查。
fn meta_lock(dir: &Path) -> anyhow::Result<super::notelock::NoteLock> {
    super::notelock::NoteLock::acquire_meta(dir)
        .map_err(|e| anyhow::anyhow!("笔记元数据锁不可用: {e}"))?
        .ok_or_else(|| anyhow::anyhow!("另一处正在修改这篇笔记的信息,请重试"))
}

/// meta.json 读-改-写的**唯一**入口:在 meta 专用锁内重读盘上最新 meta、交给 `f`
/// 修改、原子落盘。`f` 返回 false 表示放弃写入(条件写入的调用方用它在锁内复查,
/// 例如 Aing 自动拟题要在锁内确认标题仍是默认样式)。返回是否真的落盘了。
///
/// **锁内重读**这件事本身是约束的一部分:调用方在锁外读到的 meta 快照可能已经过期
/// (Aing 跑几十分钟,用户中途改了名),按快照整份写回会把并发编辑整个冲掉。
///
/// meta 损坏/缺失时回落 `fallback_meta`——与改名/与会人员等既有编辑口径一致:
/// 一篇 meta 坏掉的笔记仍应该能被改名救回来。次要字段的写入(如 asr_engine)
/// 不该走这条回落,见 [`update_meta_strict`]。
pub(crate) fn update_meta(
    dir: &Path,
    f: impl FnOnce(&mut NoteMeta) -> bool,
) -> anyhow::Result<bool> {
    let _guard = edit_guard();
    let _flock = meta_lock(dir)?;
    let mut meta = read_meta(dir).unwrap_or_else(|| fallback_meta(dir));
    if !f(&mut meta) {
        return Ok(false);
    }
    write_meta_atomic(dir, &meta)?;
    Ok(true)
}

/// 同 [`update_meta`],但盘上 meta 不可解析时直接报错,不回落"损坏占位"。
/// 给次要字段的写入用(asr_engine):为了记一行"这场是哪个引擎转的",不值得把一份
/// 尚可人工抢救的损坏 meta 覆盖成占位。
pub(crate) fn update_meta_strict(
    dir: &Path,
    f: impl FnOnce(&mut NoteMeta) -> bool,
) -> anyhow::Result<bool> {
    let _guard = edit_guard();
    let _flock = meta_lock(dir)?;
    let mut meta = read_meta(dir)
        .ok_or_else(|| anyhow::anyhow!("meta.json 缺失或损坏,拒绝覆盖: {}", dir.display()))?;
    if !f(&mut meta) {
        return Ok(false);
    }
    write_meta_atomic(dir, &meta)?;
    Ok(true)
}

/// load 结果记忆化。详情页切换会议会反复对同一 id 调 load(切走再切回、编辑后
/// refresh),而 load 每次都全量重解析 segments.jsonl + join 整个声纹库——长会议
/// (数千段)或声纹多时,这是切换卡顿的主因之一。
///
/// 缓存键为笔记目录路径,值带一份「参与 load 的文件签名」(每文件 (mtime, 字节数)):
/// meta.json / segments.jsonl / speakers.json / 声纹库 voiceprints.json。任一源被写
/// (所有写路径都走原子 tmp+rename,mtime 必变;声纹库合并/改名同理),签名即不匹配,
/// 自动重读——因此编辑后一致性不受影响,不违反 NoteStore「每命令新建、无状态」的写入
/// 哲学(这里只是纯读侧记忆化)。签名 stat 先于内容读,并发写至多让某条目 sig 落后于
/// 其内容而永不再命中(mtime 单调递增,不会回到旧值),绝不会把陈旧内容当命中还出。
/// 上限 CACHE_CAP,超出即整清,重新变热只是再读一次,便宜。
static LOAD_CACHE: std::sync::Mutex<BTreeMap<String, (LoadSig, Note)>> =
    std::sync::Mutex::new(BTreeMap::new());
const CACHE_CAP: usize = 32;

/// 侧栏 list() 的时长扫描记忆化。summarize 为算「活跃时长」要把每篇会议的
/// segments.jsonl 全行解析取 max end_ms;而侧栏在挂载/录制状态翻转(录制中
/// statusVersion 频繁自增)/改名/删除时都会重刷整表,等于每次把所有会议的
/// 转写全扫一遍——会议多且长时是侧栏刷新卡顿源。按 segments.jsonl 的
/// (mtime, 字节数) 签名缓存扫描结果:只有正在增长的活动会议签名会变而重扫,
/// 其余命中直接还值。条目极小(路径+签名+一个 u64),上限放宽到能容下整库;
/// 超限整清(库超大时退化为再扫一次,便宜且罕见)。
static MAX_END_CACHE: std::sync::Mutex<BTreeMap<String, (FileSig, Option<u64>)>> =
    std::sync::Mutex::new(BTreeMap::new());
const MAX_END_CACHE_CAP: usize = 8192;

/// 单文件签名:(mtime 纳秒, 字节数)。文件缺失 → None(缺失本身也是签名的一部分:
/// speakers.json 从无到有、声纹库被删都能触发失配)。
type FileSig = Option<(u128, u64)>;
/// (meta.json, segments.jsonl, segment-suppressions.jsonl, speakers.json,
/// voiceprints.json) 五源签名——
/// 覆盖 load 读到的全部文件,任一被写(改名写 meta.json、编辑写 segments/speakers、
/// 声纹库合并)签名即失配,不会还出陈旧标题/内容。
type LoadSig = (FileSig, FileSig, FileSig, FileSig, FileSig, FileSig);

fn file_sig(path: &Path) -> FileSig {
    let md = fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((mtime, md.len()))
}

/// 笔记静态读写：目录扫描出列表，逐行解析 jsonl，损坏容忍。
pub struct NoteStore {
    notes_dir: PathBuf,
}

impl NoteStore {
    pub fn new(notes_dir: PathBuf) -> Self {
        Self { notes_dir }
    }

    /// id 合法性校验（防路径穿越）+ 存在性检查。
    pub(super) fn note_dir(&self, id: &str) -> anyhow::Result<PathBuf> {
        super::validate_note_id(id)?;
        let dir = self.notes_dir.join(id);
        if !dir.is_dir() {
            anyhow::bail!("笔记不存在: {id}");
        }
        Ok(dir)
    }

    /// 扫描 notes 目录，按 started_at 倒序（RFC3339 同时区字典序即时间序；
    /// meta 损坏项 started_at 为空串，自然沉底）。
    pub fn list(&self) -> Vec<NoteSummary> {
        let Ok(entries) = fs::read_dir(&self.notes_dir) else {
            return Vec::new();
        };
        let mut out: Vec<NoteSummary> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| summarize(&e.path()))
            .collect();
        // 按**真实时刻**倒序,不按字符串(2026-09-09 用户实报:系统时区曾被代理 IP
        // 定位漂到 -07:00,当晚两篇笔记的 started_at 带美西偏移——纯字符串比较把
        // 实际 20:31 的会排到 14:00 之下,侧栏时间忽大忽小)。解析失败(损坏的
        // meta)回退字符串序,恒有全序。
        let key = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
        out.sort_by(|a, b| {
            match (key(&a.started_at), key(&b.started_at)) {
                (Some(x), Some(y)) => y.cmp(&x),
                _ => b.started_at.cmp(&a.started_at),
            }
            .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    pub fn load(&self, id: &str) -> anyhow::Result<Note> {
        let dir = self.note_dir(id)?;
        // 签名覆盖 load 真正读取的文件；命中且签名未变直接还缓存副本，省掉全量解析。
        let vp_path = self.notes_dir.parent().map(|p| p.join("voiceprints.json"));
        let sig: LoadSig = (
            file_sig(&dir.join("meta.json")),
            file_sig(&dir.join("segments.jsonl")),
            file_sig(&dir.join(SEGMENT_SUPPRESSIONS_FILE)),
            file_sig(&dir.join("speakers.json")),
            vp_path.as_deref().map(file_sig).unwrap_or(None),
            // 时基映射也参与签名:回放侧算出 align.json 后,缓存里那份旧时基的段必须失效。
            file_sig(&dir.join(crate::store::align::ALIGN_FILE)),
        );
        let cache_key = dir.to_string_lossy().into_owned();
        if let Some((cached_sig, note)) = LOAD_CACHE.lock().unwrap().get(&cache_key) {
            if *cached_sig == sig {
                return Ok(note.clone());
            }
        }
        let meta = read_meta(&dir).unwrap_or_else(|| fallback_meta(&dir));
        let mut segments = Vec::new();
        let mut skipped_lines = 0u32;
        if let Ok(f) = fs::File::open(dir.join("segments.jsonl")) {
            for line in std::io::BufReader::new(f).lines() {
                let Ok(line) = line else {
                    skipped_lines += 1;
                    continue;
                };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<SegmentRecord>(&line) {
                    Ok(r) => segments.push(r),
                    Err(_) => skipped_lines += 1,
                }
            }
        }
        let suppressed_seqs = read_suppressions(&dir);
        let mut suppressed_segments = Vec::new();
        segments.retain(|segment| {
            if suppressed_seqs.contains(&segment.seq) {
                suppressed_segments.push(segment.clone());
                false
            } else {
                true
            }
        });
        // 读侧单一真值源:应用可逆隐藏 + 过滤空白段 + 按 start_ms 稳定排序(同值按 seq),消除
        // ECHO hold 造成的落盘交错——详情页与导出共同继承此语义,防两处漂移。
        // 磁盘文件序不动:编辑重写走 read_jsonl_lines 原始行,续录 next_seq 由
        // writer 自扫 jsonl,均不经此处。空白段非损坏,不计 skipped_lines。
        segments.retain(|s| !s.text.trim().is_empty());
        // 跨轨时基纠正:该笔记若存在 align.json(mic 轨时钟漂移过,回放侧已实测出映射),
        // mic 段的时间戳整条停在旧时基上,必须在排序**之前**映射过去——否则不只是高亮
        // 跟不上,mic 行与 system 行的先后次序本身就是错的(实测最多早插 148s)。
        // 磁盘上的 segments.jsonl 不动:估计是启发式的,删掉 align.json 即回到未纠正。
        if let Some(map) = crate::store::align::read(&dir) {
            let fix = |s: &mut SegmentRecord| {
                if s.source == "mic" {
                    s.start_ms = crate::player_align::map_ms(&map, s.start_ms);
                    s.end_ms = crate::player_align::map_ms(&map, s.end_ms);
                }
            };
            segments.iter_mut().for_each(fix);
            suppressed_segments.iter_mut().for_each(fix);
        }
        segments.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.seq.cmp(&b.seq)));
        suppressed_segments.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.seq.cmp(&b.seq)));
        let mut speakers = read_speakers(&dir);
        join_person_names(&self.notes_dir, &mut speakers);
        let note = Note {
            meta,
            segments,
            suppressed_segments,
            skipped_lines,
            speakers,
        };
        {
            let mut cache = LOAD_CACHE.lock().unwrap();
            if cache.len() >= CACHE_CAP && !cache.contains_key(&cache_key) {
                cache.clear(); // 无 LRU,超上限整清重新变热(只是再读一次,便宜);防无界增长
            }
            cache.insert(cache_key, (sig, note.clone()));
        }
        Ok(note)
    }

    /// 只读 meta.json 取标题(钩子载荷用):load 会全量解析 segments,对着长会议
    /// 只为拿标题太重;meta 缺失/损坏回 None,调用方自行兜底。
    pub fn title(&self, id: &str) -> Option<String> {
        let dir = self.note_dir(id).ok()?;
        read_meta(&dir).map(|m| m.title)
    }

    pub fn rename(&self, id: &str, title: &str) -> anyhow::Result<()> {
        let dir = self.note_dir(id)?;
        update_meta(&dir, |meta| {
            meta.title = title.to_string();
            true
        })?;
        Ok(())
    }

    /// 手动与会人员名单整表替换(2026-09-16):每项先按中英文逗号/分号/顿号再拆
    /// (2026-09-17 用户实报:整串「甲,乙,丙」曾被当成一个名字;后端同拆是防线,
    /// 也让存量坏条目在下次编辑时自愈),再 trim、去空、按序去重,上限 50 人
    /// (再多是名单粘贴错了)。与 rename 同一锁纪律。
    pub fn set_attendees(&self, id: &str, names: &[String]) -> anyhow::Result<()> {
        let dir = self.note_dir(id)?;
        update_meta(&dir, |meta| {
            let mut seen = std::collections::BTreeSet::new();
            meta.attendees = names
                .iter()
                .flat_map(|n| n.split(['，', ',', '；', ';', '、']))
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty() && seen.insert(n.clone()))
                .take(50)
                .collect();
            true
        })?;
        Ok(())
    }

    /// 本篇隐藏的日历参会人整表替换(键=邮箱或名字,小写归一去重,上限 100)。
    pub fn set_attendees_removed(&self, id: &str, keys: &[String]) -> anyhow::Result<()> {
        let dir = self.note_dir(id)?;
        update_meta(&dir, |meta| {
            let mut seen = std::collections::BTreeSet::new();
            meta.attendees_removed = keys
                .iter()
                .map(|k| k.trim().to_lowercase())
                .filter(|k| !k.is_empty() && seen.insert(k.clone()))
                .take(100)
                .collect();
            true
        })?;
        Ok(())
    }

    /// 仅当**盘上当前标题**仍是默认样式才改名(Aing 自动标题专用),返回是否写入。
    /// 判定与写入在同一把锁内:自动标题的调用方在跑批开始时拿的标题快照会过期
    /// ——Aing 跑几十分钟,用户中途手动改名后,按快照判定会把手动名覆盖掉
    /// (2026-09-05 用户点名:手动标题优先级最高,AI 永不覆盖)。
    pub fn rename_if_default(&self, id: &str, title: &str) -> anyhow::Result<bool> {
        let dir = self.note_dir(id)?;
        update_meta(&dir, |meta| {
            if !super::writer::is_default_title(&meta.title) {
                return false;
            }
            meta.title = title.to_string();
            true
        })
    }

    /// 日历字段的唯一写入口(P3):与 rename 同一锁纪律(EDIT_LOCK + 笔记 flock)
    /// 内读-改-写。f 在持锁状态下拿到最新 meta——自动匹配路径必须在这里复查
    /// 「仍无快照且未被清除」,查询期间用户手动改选/清除则放弃;f 返回 false
    /// 表示不写盘。返回是否落盘(backfill 计数用)。
    pub fn update_calendar(
        &self,
        id: &str,
        f: impl FnOnce(&mut NoteMeta) -> bool,
    ) -> anyhow::Result<bool> {
        let dir = self.note_dir(id)?;
        update_meta(&dir, f)
    }

    pub fn delete(&self, id: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// 「就此结束」:把一篇**已中断**(state=recording 且无活动会话)的笔记直接收尾,
    /// 不要求先续录。此前中断态的唯一出口是「续录一两秒再停止」——借道重建会话好让
    /// 正常停止跑收尾,代价是往结束了的会议里追加一段垃圾音频(2026-08-26 用户实报
    /// 不合理)。本方法只做磁盘可完成的部分:
    /// - `ended_at` = started_at + 段落时间轴最大 end_ms(与列表页时长口径一致;
    ///   无段落/起点损坏回退当前时刻),state 置 complete;
    /// - 声纹**不补**:录制期间的实时入库已发生,停止时那份加权回写/补样本消费的是
    ///   内存会话态,随崩溃丢失——不从快照伪造(调用方注释同此)。
    /// 转码/会后 Aing 由调用方走 spawn_refine 尾巴(state=complete 后转码门自然放行)。
    ///
    /// 幂等:非 recording 态返回 Ok(false) 不动盘。锁纪律与 rename/delete 相同
    /// (EDIT_LOCK + 笔记 flock);「无活动会话」由命令壳把关——store 层看不见会话。
    pub fn finalize_interrupted(&self, id: &str) -> anyhow::Result<bool> {
        let dir = self.note_dir(id)?;
        // 两把锁都要,顺序 `.note.lock` → `.meta.lock`(全库锁序纪律,见
        // notelock::acquire_meta):收尾要读 segments.jsonl 算真实结束时刻(前者保护),
        // 又要写 meta 的 state/ended_at(后者保护)。这是目前唯一同时需要两把锁的路径。
        let _flock = write_lock(&dir)?;
        // 残局笔记的 meta 必须是好的才敢收尾:回落占位 meta 等于把一篇中断录音的
        // 开始时刻也一起编掉,ended_at 就无从算起——故走 strict。
        update_meta_strict(&dir, |meta| {
            if meta.state != "recording" {
                return false; // 已完成/其它态:幂等,不动
            }
            let ended = chrono::DateTime::parse_from_rfc3339(&meta.started_at)
                .ok()
                .zip(max_end_ms(&dir.join("segments.jsonl")))
                .map(|(start, ms)| (start + chrono::Duration::milliseconds(ms as i64)).to_rfc3339())
                .unwrap_or_else(|| chrono::Local::now().to_rfc3339());
            meta.ended_at = Some(ended);
            meta.state = "complete".into();
            true
        })
    }

    /// 改说话人显示名：读表（缺失则视为空表新建）→ 设 name → 原子写 speakers.json。
    pub fn rename_speaker(&self, id: &str, speaker_id: &str, name: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        speakers
            .entry(speaker_id.to_string())
            .or_insert_with(|| SpeakerMeta {
                name: String::new(),
                sources: Vec::new(),
                centroid: None,
                count: 0,
                person_id: None,
                multi_speaker: false, reserved_by: None, split_born: false, hint_person: None,
            })
            .name = name.to_string();
        // 用户亲自命名 = 已有判断,声纹建议退场。
        if let Some(m) = speakers.get_mut(speaker_id) {
            m.hint_person = None;
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 把说话人关联到全局声纹库人物:写 person_id 并清空本地改名(展示走只读 join
    /// 显示库中现名,本地名留着会永远压过库名)。说话人必须已存在——关联是"指认
    /// 现有声音",不凭空造表项(与 rename 的 or_insert 语义不同)。
    pub fn assign_speaker_person(
        &self,
        id: &str,
        speaker_id: &str,
        person_id: &str,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        meta.person_id = Some(person_id.to_string());
        meta.name = String::new();
        meta.hint_person = None; // 人工结论取代声纹建议
        write_speakers_atomic(&dir, &speakers)
    }

    /// 解除说话人与声纹库人物的关联:清 person_id,表项与段落归属一概不动。
    ///
    /// **同时清掉"就是那个人名字"的本地名**(2026-09-20 用户实报:取消关联后卡片还
    /// 挂着原来那个人的姓名)。原注释断言"关联时就把本地名清了,所以清完必然回落
    /// 「新说话人 N」"——这条不变式只有 assign_speaker_person 那一条路成立;
    /// assign_speaker_person_if(一键拆分收尾)与 set_speaker_hints 的 prior_person
    /// 回填都只写 person_id、不动 name,于是盘上真实存在 name=「用户本人」+
    /// person_id=P14 这种表项,取消关联之后名字照样显示。
    ///
    /// 判据刻意收窄到"本地名 == 库里那个人的现名":那种名字本就是**那个人的**名字,
    /// 用户说"它不是那个人"时理应随之消失;而本地名与库名不同(用户给本篇这个簇起的
    /// 自己的标签)与关联无关,清掉等于替用户丢掉他亲手打的字。读不到声纹库一律不清
    /// (缺失/损坏时宁可留着名字,也不猜)。
    ///
    /// hint_person 指向刚解除的这个人时一并清:否则取消关联的下一刻,chip 上又浮出
    /// 「建议:用户本人」——把用户刚否掉的结论原样再劝一遍。
    ///
    /// **不复用 delete_speaker**:那个会连表项一起删、把名下段落全退回未标注,
    /// 而用户要的只是断开与库人物的绑定,段落该归谁还归谁。
    pub fn clear_speaker_person(&self, id: &str, speaker_id: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        let Some(person_id) = meta.person_id.clone() else {
            return Ok(()); // 本就没关联,幂等返回
        };
        let person_name = self.person_display_name(&person_id);
        meta.person_id = None;
        // 名字要不要清,取决于"它是不是那个人的名字",所以必须查库。
        if let Some(pname) = person_name.as_deref() {
            if !meta.name.is_empty() && meta.name.trim() == pname.trim() {
                meta.name = String::new();
            }
        }
        // 声纹建议清不清,只看 id 相不相等,**不依赖查库**——这一句此前嵌在上面的
        // `if let Some(pname)` 里,于是库读不出名字时(未命名的自动人物是常态、
        // 被合并重定向走、voiceprints.json 读失败)建议就留着,取消关联的下一刻
        // chip 上又浮出「建议:某某」,把用户刚否掉的结论原样再劝一遍。
        if meta.hint_person.as_deref() == Some(person_id.as_str()) {
            meta.hint_person = None;
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 库里某人的现名(经 redirects 归一)。读不到库/查无此人 → None。
    /// 与 join_person_names 同一条加载路径(VoiceprintStore 挂在 notes_dir 上一级),
    /// 口径不分叉:那边用它做展示兜底,这边用它判定"本地名是不是就是这个人的名字"。
    fn person_display_name(&self, person_id: &str) -> Option<String> {
        let root = self.notes_dir.parent()?;
        let vp = super::VoiceprintStore::new(root.to_path_buf()).load();
        let resolved = super::VoiceprintStore::resolve(&vp, person_id)?;
        let name = vp.people.get(resolved)?.name.clone();
        (!name.is_empty()).then_some(name)
    }

    /// 一键拆分的恢复原状(不拆/撤销共用):多人标记复位,人物关联按打标前快照
    /// 恢复(仅当现值为空——用户此后自己关联过就不覆盖)。仅本篇表项,不触库。
    pub fn restore_after_unsplit(
        &self,
        id: &str,
        speaker_id: &str,
        prior_person: Option<&str>,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let Some(meta) = speakers.get_mut(speaker_id) else {
            anyhow::bail!("笔记中没有该说话人: {speaker_id}");
        };
        meta.multi_speaker = false;
        if meta.person_id.is_none() {
            if let Some(p) = prior_person {
                meta.person_id = Some(p.to_string());
            }
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 一键拆分收尾:给新说话人写声纹建议(hint_person)。split_born 已在预留项
    /// 创建时置位(reserve_speakers)。建议仅展示,关联/改名即清
    /// (2026-08-22-one-click-split-design.md)。
    pub fn set_speaker_hints(
        &self,
        id: &str,
        hints: &[(String, String)],
    ) -> anyhow::Result<()> {
        if hints.is_empty() {
            return Ok(());
        }
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        for (sid, pid) in hints {
            if let Some(m) = speakers.get_mut(sid) {
                m.hint_person = Some(pid.clone());
            }
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 条件关联(拆分收尾用):目标说话人当前关联必须为空或已是该人物,否则 Err。
    /// "读关联→actor 写"分两步的话,中间的用户编辑会被无条件覆盖
    /// (codex 实现轮三 P1③)——CAS 收进同一把笔记锁内。幂等。
    pub fn assign_speaker_person_if(
        &self,
        id: &str,
        speaker_id: &str,
        person_id: &str,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        match meta.person_id.as_deref() {
            Some(cur) if cur == person_id => return Ok(()), // 已是,幂等
            Some(cur) => anyhow::bail!(
                "说话人 {speaker_id} 已关联 {cur},不覆盖(尊重已有关联)"
            ),
            None => {}
        }
        meta.person_id = Some(person_id.to_string());
        meta.reserved_by = None; // 关联即启用,清占号所有权
        write_speakers_atomic(&dir, &speakers)
    }

    /// CAS 解除关联:仅当该说话人当前关联仍是 expect_person 才清空(identify 自动
    /// 应用的撤销用;已被用户改成别人则拒绝,绝不覆盖最新人工结果)。speakers.json
    /// 每说话人单值 person_id,这里的 CAS 不存在"段落间不一致"误拦(设计:
    /// 2026-08-21-one-speaker-set-design.md §4)。
    pub fn clear_speaker_person_if(
        &self,
        id: &str,
        speaker_id: &str,
        expect_person: &str,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        anyhow::ensure!(
            meta.person_id.as_deref() == Some(expect_person),
            "当前关联已被修改,拒绝撤销覆盖"
        );
        meta.person_id = None;
        write_speakers_atomic(&dir, &speakers)
    }

    /// CAS 改派/解除(样本↔会议同步用):仅当该说话人当前 person_id **原样**等于
    /// expect_person 才写 person_id(None=解除)。同步任务是"这段声音不是 from"的推论,
    /// 落地前用户若已把簇改给第三人,CAS 拒绝、不覆盖最新人工结果(Codex 复审 P1)。
    /// 幂等:已是目标值直接 Ok。
    pub fn set_speaker_person_if(
        &self,
        id: &str,
        speaker_id: &str,
        expect_person: &str,
        person_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        if meta.person_id.as_deref() == person_id {
            return Ok(());
        }
        anyhow::ensure!(
            meta.person_id.as_deref() == Some(expect_person),
            "说话人 {speaker_id} 的关联已被改动,同步不覆盖"
        );
        meta.person_id = person_id.map(str::to_string);
        if person_id.is_some() {
            meta.name = String::new();
            meta.hint_person = None;
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 打「多人混杂」标(打标流程的笔记侧半步)。置位同时清掉 person_id:一个混杂簇
    /// 挂着单人关联本身就是错的,留着会继续把段落显示成那个人。幂等。
    pub fn set_multi_speaker(&self, id: &str, speaker_id: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        let meta = speakers
            .get_mut(speaker_id)
            .ok_or_else(|| anyhow::anyhow!("笔记中没有该说话人: {speaker_id}"))?;
        if meta.multi_speaker && meta.person_id.is_none() {
            return Ok(());
        }
        meta.multi_speaker = true;
        meta.person_id = None;
        write_speakers_atomic(&dir, &speakers)
    }

    /// 改段落文本。空文本拒绝（如需去段请用 delete_segment）。
    pub fn edit_segment_text(
        &self,
        id: &str,
        seq: u64,
        expected_text: &str,
        new_text: &str,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let new_text = new_text.trim();
        if new_text.is_empty() {
            anyhow::bail!("文本不能为空（如需去掉这段请用删除）");
        }
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        find_seg(&mut lines, seq, expected_text)?.text = new_text.to_string();
        write_jsonl_atomic(&dir, &lines)
    }

    /// 物理删除段落行。speakers.json 不清孤儿说话人（无害，chips 仍可改名）。
    pub fn delete_segment(&self, id: &str, seq: u64, expected_text: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        find_seg(&mut lines, seq, expected_text)?;
        lines.retain(|l| !matches!(l, JsonlLine::Seg(r) if r.seq == seq));
        write_jsonl_atomic(&dir, &lines)
    }

    /// 批量删段(2026-08-23 同源双路清洗):逐段 (seq, expected_text) CAS 预检全过
    /// 才动第一笔,任一失配整体失败零写入——与 set_segments_speaker 同一准则。
    pub fn delete_segments(&self, id: &str, moves: &[(u64, String)]) -> anyhow::Result<()> {
        anyhow::ensure!(!moves.is_empty(), "没有选中任何段落");
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        for (seq, expected) in moves {
            find_seg(&mut lines, *seq, expected)?;
        }
        let gone: std::collections::BTreeSet<u64> = moves.iter().map(|(q, _)| *q).collect();
        lines.retain(|l| !matches!(l, JsonlLine::Seg(r) if gone.contains(&r.seq)));
        write_jsonl_atomic(&dir, &lines)
    }

    /// 改段落说话人归属。speaker_id="new" → 分配 S<max+1>（max 跨 speakers.json 键与
    /// 段内既有 speaker id，防与孤儿 id 撞号）先入表再改段（中间崩溃只留无害孤儿）。
    /// 只改 segment.speaker 字段，不回灌声纹质心（离线编辑不影响聚类）。
    /// 该笔记里被标「多人混杂」的说话人集合(只读 speakers.json,入库/写样本前过滤用)。
    pub fn multi_speaker_ids(&self, id: &str) -> std::collections::BTreeSet<String> {
        let Ok(dir) = self.note_dir(id) else { return Default::default() };
        read_speakers(&dir)
            .into_iter()
            .filter(|(_, m)| m.multi_speaker)
            .map(|(sid, _)| sid)
            .collect()
    }

    /// 预看接下来 n 个空闲 S 编号(占号计划用;只读,竞态由 reserve 的撞号 CAS 兜住)。
    pub fn peek_next_speaker_ids(&self, id: &str, n: usize) -> anyhow::Result<Vec<String>> {
        let dir = self.note_dir(id)?;
        let lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        let speakers = read_speakers(&dir);
        let num = |s: &str| s.strip_prefix('S').and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        let max_known = speakers
            .keys()
            .map(|k| num(k))
            .chain(lines.iter().filter_map(|l| match l {
                JsonlLine::Seg(r) => r.speaker.as_deref().map(num),
                _ => None,
            }))
            .max()
            .unwrap_or(0);
        Ok((1..=n as u64).map(|i| format!("S{}", max_known + i)).collect())
    }

    /// 拆分占号:一次性创建若干**空的**说话人表项,带 reserved_by=op 所有权。
    /// 任一 id 已存在即整体失败(撞号:说明计划外有并发编辑,调用方重建计划)。
    pub fn reserve_speakers(&self, id: &str, speaker_ids: &[String], op_id: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        for sid in speaker_ids {
            if speakers.contains_key(sid) {
                anyhow::bail!("占号撞了({sid} 已存在),拆分计划需要重建");
            }
        }
        for sid in speaker_ids {
            speakers.insert(
                sid.clone(),
                SpeakerMeta {
                    name: String::new(),
                    sources: Vec::new(),
                    centroid: None,
                    count: 0,
                    person_id: None,
                    multi_speaker: false,
                    reserved_by: Some(op_id.to_string()),
                    split_born: true,
                    hint_person: None,
                },
            );
        }
        write_speakers_atomic(&dir, &speakers)
    }

    /// 取消拆分时清理占号:只删「reserved_by==op 且仍为空(无段引用、未命名、未关联)」
    /// 的表项。被引用/被动过的保留(那已经不是空号了)。返回删除数。
    pub fn release_reserved_speakers(&self, id: &str, op_id: &str) -> anyhow::Result<usize> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        let mut referenced: std::collections::BTreeSet<String> = lines
            .iter()
            .filter_map(|l| match l {
                JsonlLine::Seg(r) => r.speaker.clone(),
                _ => None,
            })
            .collect();
        // 修订稿的段落也可能引用预留号(拆分同步之后):一并算引用,否则清理会把
        // 修订稿还指着的号删掉(codex 实现轮一 P2)。
        if let Some(doc) = super::refined::load_refined(&dir) {
            for pgh in &doc.paragraphs {
                referenced.insert(pgh.speaker.clone());
            }
        }
        let mut speakers = read_speakers(&dir);
        let victims: Vec<String> = speakers
            .iter()
            .filter(|(sid, m)| {
                m.reserved_by.as_deref() == Some(op_id)
                    && m.name.is_empty()
                    && m.person_id.is_none()
                    && !referenced.contains(*sid)
            })
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in &victims {
            speakers.remove(sid);
        }
        if !victims.is_empty() {
            write_speakers_atomic(&dir, &speakers)?;
        }
        Ok(victims.len())
    }

    /// 拆分的批量改派:一次锁内改完全部段,**逐段 CAS 原 speaker**。任何一段对不上
    /// (第三态:计划落盘后用户/其他 writer 动过)→ 整体失败不落盘,调用方停止提交、
    /// 保持隔离、作废计划(codex 设计轮三 P1④)。目标 id 必须已存在(预留或既有),
    /// 不走 "new" 的现场分配(重试会撞出新编号,不幂等)。改派同时清目标的占号标记。
    pub fn batch_set_segment_speaker(
        &self,
        id: &str,
        moves: &[(u64, String, String)], // (seq, expected_speaker, new_speaker)
        op_id: &str,
    ) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        let mut speakers = read_speakers(&dir);
        for (_, _, new_sp) in moves {
            match speakers.get(new_sp) {
                None => anyhow::bail!("目标说话人不存在: {new_sp}(拆分不现场分配编号)"),
                Some(m) => {
                    // 别的 op 的预留号不许写:两个拆分共用同一私有号会互相覆盖关联
                    // (codex 实现轮二 P1⑥)。
                    if let Some(owner) = m.reserved_by.as_deref() {
                        anyhow::ensure!(owner == op_id, "目标 {new_sp} 是另一次拆分的预留号");
                    }
                }
            }
        }
        // 全量 CAS 先行,一段不符全量拒绝。**cur==new 视为已完成**(幂等):上次改派
        // 落盘后、阶段推进前崩溃,重试的 expected 还是旧值,不认已完成态会永久卡死
        // (codex 实现轮一 P1②)。
        for (seq, expected, new_sp) in moves {
            let cur = lines
                .iter()
                .find_map(|l| match l {
                    JsonlLine::Seg(r) if r.seq == *seq => Some(r.speaker.clone()),
                    _ => None,
                })
                .ok_or_else(|| anyhow::anyhow!("段不存在: seq={seq}"))?;
            let cur_s = cur.as_deref();
            if cur_s != Some(expected.as_str()) && cur_s != Some(new_sp.as_str()) {
                anyhow::bail!(
                    "段 {seq} 的说话人已变({}≠{expected}),拆分计划已过期",
                    cur_s.unwrap_or("<无>")
                );
            }
        }
        for (seq, _, new_sp) in moves {
            for l in lines.iter_mut() {
                if let JsonlLine::Seg(r) = l {
                    if r.seq == *seq {
                        r.speaker = Some(new_sp.clone());
                    }
                }
            }
        }
        let mut touched = false;
        for (_, _, new_sp) in moves {
            if let Some(m) = speakers.get_mut(new_sp) {
                // 只清**本 op**的占号:清别人的等于窃取另一次拆分的预留
                // (codex 实现轮一 P2)。
                if m.reserved_by.as_deref() == Some(op_id) {
                    m.reserved_by = None;
                    touched = true;
                }
            }
        }
        write_jsonl_atomic(&dir, &lines)?;
        if touched {
            write_speakers_atomic(&dir, &speakers)?;
        }
        Ok(())
    }

    pub fn set_segment_speaker(
        &self,
        id: &str,
        seq: u64,
        expected_text: &str,
        speaker_id: &str,
    ) -> anyhow::Result<String> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        find_seg(&mut lines, seq, expected_text)?;
        // 两个哨兵(不与真实 id 空间 S/R 前缀冲突),都不建新说话人、都保留文字:
        // - "none"(2026-09-05):清除归属回未标注(onsite 场显示「未识别」)
        // - "multi"(2026-09-06 用户点名):几个人混在一段里实在分不开——除清归属外
        //   落 multi 旗,徽章显示「多人」,与"只是还没认出来"区分开
        if speaker_id == "none" || speaker_id == "multi" {
            let seg = find_seg(&mut lines, seq, expected_text)?;
            seg.speaker = None;
            seg.multi = (speaker_id == "multi").then_some(true);
            write_jsonl_atomic(&dir, &lines)?;
            return Ok(speaker_id.to_string());
        }
        let mut speakers = read_speakers(&dir);
        let target = if speaker_id == "new" {
            let num = |s: &str| {
                s.strip_prefix('S')
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let max_known = speakers
                .keys()
                .map(|k| num(k))
                .chain(lines.iter().filter_map(|l| match l {
                    JsonlLine::Seg(r) => r.speaker.as_deref().map(num),
                    _ => None,
                }))
                .max()
                .unwrap_or(0);
            let new_id = format!("S{}", max_known + 1);
            speakers.insert(
                new_id.clone(),
                SpeakerMeta {
                    name: String::new(),
                    sources: Vec::new(),
                    centroid: None,
                    count: 0,
                    person_id: None,
                multi_speaker: false, reserved_by: None, split_born: false, hint_person: None,
                },
            );
            write_speakers_atomic(&dir, &speakers)?;
            new_id
        } else {
            if !speakers.contains_key(speaker_id) {
                anyhow::bail!("未知说话人: {speaker_id}");
            }
            speaker_id.to_string()
        };
        let seg = find_seg(&mut lines, seq, expected_text)?;
        seg.speaker = Some(target.clone());
        // 归给真实说话人即清多人旗:已被认领的段不再是"分不开"。
        seg.multi = None;
        write_jsonl_atomic(&dir, &lines)?;
        Ok(target)
    }

    /// 批量改派段落说话人(2026-08-22 批量修改说话人):同一目标、一次锁内全改。
    /// 语义与 set_segment_speaker 完全一致:逐段 (seq, expected_text) CAS,任一段
    /// 对不上整体失败零写入;speaker_id="new" 只分配**一个**新号给整批。
    pub fn set_segments_speaker(
        &self,
        id: &str,
        moves: &[(u64, String)],
        speaker_id: &str,
    ) -> anyhow::Result<String> {
        anyhow::ensure!(!moves.is_empty(), "没有选中任何段落");
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        // 全量 CAS 预检:先证明每段都还是用户看到的样子,再动第一笔。
        for (seq, expected) in moves {
            find_seg(&mut lines, *seq, expected)?;
        }
        let mut speakers = read_speakers(&dir);
        let target = if speaker_id == "new" {
            let num = |s: &str| s.strip_prefix('S').and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            let max_known = speakers
                .keys()
                .map(|k| num(k))
                .chain(lines.iter().filter_map(|l| match l {
                    JsonlLine::Seg(r) => r.speaker.as_deref().map(num),
                    _ => None,
                }))
                .max()
                .unwrap_or(0);
            let new_id = format!("S{}", max_known + 1);
            speakers.insert(
                new_id.clone(),
                SpeakerMeta {
                    name: String::new(),
                    sources: Vec::new(),
                    centroid: None,
                    count: 0,
                    person_id: None,
                    multi_speaker: false, reserved_by: None, split_born: false, hint_person: None,
                },
            );
            write_speakers_atomic(&dir, &speakers)?;
            new_id
        } else {
            if !speakers.contains_key(speaker_id) {
                anyhow::bail!("未知说话人: {speaker_id}");
            }
            speaker_id.to_string()
        };
        for (seq, expected) in moves {
            find_seg(&mut lines, *seq, expected)?.speaker = Some(target.clone());
        }
        write_jsonl_atomic(&dir, &lines)?;
        Ok(target)
    }

    /// 删除说话人:speakers.json 去条目,名下段落全部回到未标注(speaker=None)。
    /// 只动本笔记——person_id 只是指向人物库的引用,库(会议搭子/声纹)不受影响。
    /// 顺序刻意「先改段、再删表」:两写之间崩溃最坏留一个无段落引用的孤儿表项,
    /// 与 delete_segment 的既有语义一致(无害,可再次删除清掉);反过来先删表,
    /// 崩溃会留下指向已删说话人的段落,与 set_segment_speaker 的"未知说话人拒绝"
    /// 判据自相矛盾。
    pub fn delete_speaker(&self, id: &str, speaker_id: &str) -> anyhow::Result<()> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let mut speakers = read_speakers(&dir);
        if !speakers.contains_key(speaker_id) {
            anyhow::bail!("未知说话人: {speaker_id}");
        }
        let mut lines = read_jsonl_lines(&dir.join("segments.jsonl"));
        for l in lines.iter_mut() {
            if let JsonlLine::Seg(r) = l {
                if r.speaker.as_deref() == Some(speaker_id) {
                    r.speaker = None;
                }
            }
        }
        write_jsonl_atomic(&dir, &lines)?;
        speakers.remove(speaker_id);
        write_speakers_atomic(&dir, &speakers)
    }
}

impl NoteStore {
    /// 可逆折叠:把 seqs 追加进 segment-suppressions.jsonl(已抑制的跳过,幂等)。
    /// 返回实际新增条数。场景二期自动折叠与将来其它折叠共用此原语。
    pub fn suppress_segments(
        &self,
        id: &str,
        seqs: &[u64],
        reason: &str,
    ) -> anyhow::Result<usize> {
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        Self::suppress_segments_locked(&dir, seqs, reason)
    }

    /// 已持 edit_guard+write_lock 的内核(fold 全程持锁复用;guard 不可重入,
    /// 公开入口与 fold 各拿一次,绝不嵌套)。
    fn suppress_segments_locked(dir: &Path, seqs: &[u64], reason: &str) -> anyhow::Result<usize> {
        let existing = read_suppressions(dir);
        let fresh: Vec<u64> = seqs.iter().copied().filter(|q| !existing.contains(q)).collect();
        if fresh.is_empty() {
            return Ok(0);
        }
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(SEGMENT_SUPPRESSIONS_FILE))?;
        use std::io::Write as _;
        for q in &fresh {
            let line = serde_json::to_string(&SegmentSuppression {
                seq: *q,
                reason: reason.to_string(),
            })?;
            writeln!(f, "{line}")?;
        }
        Ok(fresh.len())
    }

    /// 恢复被折叠的段:整表重写去掉给定 seqs 的抑制行(损坏行原样保留)。
    /// 返回移除条数。
    pub fn restore_suppressed(&self, id: &str, seqs: &[u64]) -> anyhow::Result<usize> {
        anyhow::ensure!(!seqs.is_empty(), "没有选中任何段落");
        let _guard = edit_guard();
        let dir = self.note_dir(id)?;
        let _flock = write_lock(&dir)?;
        let path = dir.join(SEGMENT_SUPPRESSIONS_FILE);
        // 只有「文件不存在」算空表;读失败(权限/IO/非 UTF-8)必须报错——静默
        // Ok(0) 会让「展开全部」显示成功而段永远藏着(codex)。
        let raw = match std::fs::read_to_string(&path) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(anyhow::anyhow!("抑制表读取失败: {e}")),
        };
        let gone: std::collections::BTreeSet<u64> = seqs.iter().copied().collect();
        let mut removed = 0usize;
        let kept: Vec<&str> = raw
            .lines()
            .filter(|l| match serde_json::from_str::<SegmentSuppression>(l) {
                Ok(r) if gone.contains(&r.seq) => {
                    removed += 1;
                    false
                }
                _ => !l.trim().is_empty(),
            })
            .collect();
        if removed == 0 {
            return Ok(0);
        }
        let tmp = dir.join(".suppressions.tmp");
        let mut body = kept.join("\n");
        if !body.is_empty() {
            body.push('\n');
        }
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &path)?;
        drop(_flock);
        // 展开改变可见原始集合(codex 四轮,与折叠对称):已有修订稿的场必须标
        // stale。标记失败如实报错(codex 六轮):恢复已生效但精修视图会静默缺段,
        // 吞错等于对用户撒谎——报错里说清已恢复、建议重新 Aing。
        if crate::store::aing_exists(&dir) {
            crate::store::mark_refined_stale(&dir).map_err(|e| {
                anyhow::anyhow!("段已恢复,但修订稿过期标记失败(建议手动重新 Aing): {e}")
            })?;
        }
        Ok(removed)
    }

    /// 场景二期·同源双路自动折叠(issue #162):scene.json 终判为 dual_path 时,
    /// 把可见段里被 system 覆盖 ≥80% 的 mic 段(UI「选中可疑段」同口径)折叠为
    /// 回声。可逆(reason=scene_dual_path,恢复走 restore_suppressed);幂等。
    /// 返回本次折叠段数;非 dual_path 场 0。
    pub fn fold_dual_path_echo(&self, id: &str) -> anyhow::Result<usize> {
        let dir = self.note_dir(id)?;
        let Some(sc) = crate::scene::load(&dir) else { return Ok(0) };
        if sc.final_scene != crate::scene::SC_DUAL_PATH {
            return Ok(0);
        }
        // 选段与写入同一把锁(codex 四轮):另一实例/重转写在 load 与写入之间整表
        // 换 seq 时,旧号写进新表会把无关段藏掉。锁下现读现算,load 缓存不参与。
        let n = {
            let _guard = edit_guard();
            let _flock = write_lock(&dir)?;
            let suppressed = read_suppressions(&dir);
            let mut segs: Vec<SegmentRecord> = read_jsonl_lines(&dir.join("segments.jsonl"))
                .into_iter()
                .filter_map(|l| match l {
                    JsonlLine::Seg(r) if !suppressed.contains(&r.seq) => Some(r),
                    _ => None,
                })
                .filter(|r| !r.text.trim().is_empty())
                .collect();
            // 时基投影与 load/前端同口径(codex 五轮):有 align.json 的场,mic 段
            // 必须先映射到 system 时基再算重叠,否则挑出的集合与横幅宣称的不同。
            if let Some(map) = crate::store::align::read(&dir) {
                for s in segs.iter_mut() {
                    if s.source == "mic" {
                        s.start_ms = crate::player_align::map_ms(&map, s.start_ms);
                        s.end_ms = crate::player_align::map_ms(&map, s.end_ms);
                    }
                }
            }
            let picks = crate::scene::overlapped_mic_seqs(&segs);
            if picks.is_empty() {
                return Ok(0);
            }
            Self::suppress_segments_locked(&dir, &picks, "scene_dual_path")?
        };
        // 历史/回填场折叠(codex):盘上已有修订稿时,精修段落仍引用刚被折叠的
        // 段——默认视图会继续放回声,横幅却说折叠了。整份标 stale,UI 走既有的
        // 「修订稿已过期,重新 Aing」提示。停录自动折叠路径此时还没有 aing.json,
        // 天然不进这支。(suppress 的 flock 已释放,mark 内部自取 NoteLock 不撞。)
        if n > 0 && crate::store::aing_exists(&dir) {
            crate::store::mark_refined_stale(&dir).map_err(|e| {
                anyhow::anyhow!("已折叠 {n} 段,但修订稿过期标记失败(建议手动重新 Aing): {e}")
            })?;
        }
        Ok(n)
    }
}

fn read_suppressions(dir: &Path) -> std::collections::BTreeSet<u64> {
    let Ok(file) = fs::File::open(dir.join(SEGMENT_SUPPRESSIONS_FILE)) else {
        return std::collections::BTreeSet::new();
    };
    std::io::BufReader::new(file)
        .lines()
        .filter_map(Result::ok)
        .filter_map(|line| serde_json::from_str::<SegmentSuppression>(&line).ok())
        .map(|record| record.seq)
        .collect()
}

/// segments.jsonl 的一行：可解析段或损坏原文。编辑重写时损坏行原样保留（不丢数据）。
enum JsonlLine {
    Seg(SegmentRecord),
    Raw(String),
}

fn read_jsonl_lines(path: &Path) -> Vec<JsonlLine> {
    let Ok(f) = fs::File::open(path) else {
        return Vec::new();
    };
    std::io::BufReader::new(f)
        .lines()
        .filter_map(|l| l.ok())
        .filter(|l| !l.trim().is_empty())
        .map(|l| match serde_json::from_str::<SegmentRecord>(&l) {
            Ok(r) => JsonlLine::Seg(r),
            Err(_) => JsonlLine::Raw(l),
        })
        .collect()
}

/// 原子重写 segments.jsonl（tmp+rename，与 meta/speakers 同哲学）。
fn write_jsonl_atomic(dir: &Path, lines: &[JsonlLine]) -> anyhow::Result<()> {
    let tmp = dir.join("segments.jsonl.tmp");
    let mut out = String::new();
    for l in lines {
        match l {
            JsonlLine::Seg(r) => out.push_str(&serde_json::to_string(r)?),
            JsonlLine::Raw(s) => out.push_str(s),
        }
        out.push('\n');
    }
    fs::write(&tmp, out)?;
    fs::rename(&tmp, dir.join("segments.jsonl"))?;
    Ok(())
}

/// 按 seq 定位段并做乐观校验（seq 跨续录单调唯一，见 writer.rs resume 测试）。
fn find_seg<'a>(
    lines: &'a mut [JsonlLine],
    seq: u64,
    expected_text: &str,
) -> anyhow::Result<&'a mut SegmentRecord> {
    for l in lines.iter_mut() {
        if let JsonlLine::Seg(r) = l {
            if r.seq == seq {
                if r.text != expected_text {
                    anyhow::bail!("段落内容已变化，请刷新后重试");
                }
                return Ok(r);
            }
        }
    }
    anyhow::bail!("段落不存在（seq={seq}）")
}

/// speakers.json 缺失/损坏 → 空表（P3 产物无此文件，属正常情况，容忍不报错）。
fn read_speakers(dir: &Path) -> BTreeMap<String, SpeakerMeta> {
    fs::read_to_string(dir.join("speakers.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 只读 join：speaker 本地未改名（name 空串）且关联了库人物（person_id 经
/// redirects 可解析）且库中该人有现名 → 用库名填充返回值展示，绝不落盘——
/// 笔记内既有 rename_speaker（本地改名）永远优先，这里只是"库里先有名字"时
/// 的展示兜底，不改变 speakers.json 的磁盘内容。
/// VoiceprintStore 挂在 notes_dir 的上一级（= app_data_dir，与 notes 目录并列，
/// 见 lib.rs 的 notes_dir 构造）；拿不到上一级目录、库文件缺失/损坏、或无
/// 匹配人物，一律静默跳过——声纹库是识别增强功能，绝不能因为它缺失/异常
/// 而挡住笔记详情页的正常展示。
fn join_person_names(notes_dir: &Path, speakers: &mut BTreeMap<String, SpeakerMeta>) {
    if !speakers.values().any(|m| m.person_id.is_some()) {
        return; // 没有待 join 的候选，不必碰声纹库文件
    }
    let Some(root) = notes_dir.parent() else {
        return;
    };
    let vp = super::VoiceprintStore::new(root.to_path_buf()).load();
    for meta in speakers.values_mut() {
        let Some(person_id) = &meta.person_id else {
            continue;
        };
        let Some(resolved) = super::VoiceprintStore::resolve(&vp, person_id).map(str::to_string)
        else {
            continue;
        };
        // 库合并归一(展示层)：loser 引用改写为 winner——同一个人在所有笔记里
        // 呈现同一个全局编号/名字。只改返回值不落盘,与名字 join 同一哲学。
        if meta.person_id.as_deref() != Some(resolved.as_str()) {
            meta.person_id = Some(resolved.clone());
        }
        if meta.name.is_empty() {
            // 本地名优先级最高;本地未改名才用库现名兜底展示。
            if let Some(person) = vp.people.get(&resolved) {
                if !person.name.is_empty() {
                    meta.name = person.name.clone();
                }
            }
        }
    }
}

pub(super) fn read_meta(dir: &Path) -> Option<NoteMeta> {
    let s = fs::read_to_string(dir.join("meta.json")).ok()?;
    serde_json::from_str(&s).ok()
}

/// meta 损坏/缺失兜底：以文件夹名当 id，标题标注损坏，按 complete 展示。
fn fallback_meta(dir: &Path) -> NoteMeta {
    let id = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    NoteMeta {
        schema_version: SCHEMA_VERSION,
        id: id.clone(),
        title: format!("{id}（元数据损坏）"),
        started_at: String::new(),
        ended_at: None,
        state: "complete".into(),
        calendar: None,
        calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
    }
}

fn summarize(dir: &Path) -> NoteSummary {
    let meta = read_meta(dir).unwrap_or_else(|| fallback_meta(dir));
    // 活跃时长优先：以段落时间轴最大 end_ms 为准（与转写时间戳/录制计时一致，
    // 不含暂停与尾部静默）；无可解析段落的完成会议回退墙钟时长。
    let duration_secs = max_end_ms(&dir.join("segments.jsonl"))
        .map(|ms| ms / 1000)
        .or_else(|| {
            if meta.state == "complete" {
                duration_from_meta(&meta)
            } else {
                None
            }
        });
    NoteSummary {
        id: meta.id,
        title: meta.title,
        started_at: meta.started_at,
        duration_secs,
        state: meta.state,
    }
}

fn duration_from_meta(meta: &NoteMeta) -> Option<u64> {
    let start = chrono::DateTime::parse_from_rfc3339(&meta.started_at).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(meta.ended_at.as_deref()?).ok()?;
    Some((end - start).num_seconds().max(0) as u64)
}

/// 按 segments.jsonl 签名缓存的时长扫描(见 MAX_END_CACHE)。签名 stat 先于内容读,
/// 与 load 缓存同哲学:并发写至多让条目落后而永不命中,绝不还陈旧值。
fn max_end_ms(jsonl: &Path) -> Option<u64> {
    let sig = file_sig(jsonl);
    let key = jsonl.to_string_lossy().into_owned();
    if let Some((cached_sig, val)) = MAX_END_CACHE.lock().unwrap().get(&key) {
        if *cached_sig == sig {
            return *val;
        }
    }
    let val = scan_max_end_ms(jsonl);
    {
        let mut cache = MAX_END_CACHE.lock().unwrap();
        if cache.len() >= MAX_END_CACHE_CAP && !cache.contains_key(&key) {
            cache.clear();
        }
        cache.insert(key, (sig, val));
    }
    val
}

fn scan_max_end_ms(jsonl: &Path) -> Option<u64> {
    let f = fs::File::open(jsonl).ok()?;
    let mut max = None;
    for line in std::io::BufReader::new(f).lines() {
        let Ok(line) = line else { continue };
        if let Ok(r) = serde_json::from_str::<SegmentRecord>(&line) {
            max = Some(r.end_ms.max(max.unwrap_or(0)));
        }
    }
    max
}

#[cfg(test)]
mod tests {

    /// "none" 哨兵清除段落归属:speaker 置空、文字保留、不建新说话人;CAS 文字
    /// 对不上照常拒绝。
    #[test]
    fn set_segment_speaker_none_clears_assignment() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join("20260101-000002");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            serde_json::to_vec(&NoteMeta {
                schema_version: SCHEMA_VERSION,
                id: "20260101-000002".into(),
                title: "t".into(),
                started_at: "t".into(),
                ended_at: Some("t".into()),
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
                asr_engine: None,
                imported_from: None,
            })
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("segments.jsonl"),
            r#"{"seq":0,"source":"mic","text":"混杂段","start_ms":0,"end_ms":3000,"speaker":"S1"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("speakers.json"), r#"{"S1":{"name":"甲","sources":[],"count":1}}"#).unwrap();

        assert!(store.set_segment_speaker("20260101-000002", 0, "别的文字", "none").is_err(), "CAS 仍生效");
        assert_eq!(store.set_segment_speaker("20260101-000002", 0, "混杂段", "none").unwrap(), "none");
        let note = store.load("20260101-000002").unwrap();
        assert_eq!(note.segments[0].speaker, None, "归属已清除");
        assert_eq!(note.segments[0].text, "混杂段", "文字保留");
        assert!(note.speakers.contains_key("S1"), "不动说话人表");

        // "multi" 哨兵:清归属 + 落多人旗
        assert_eq!(store.set_segment_speaker("20260101-000002", 0, "混杂段", "multi").unwrap(), "multi");
        let note = store.load("20260101-000002").unwrap();
        assert_eq!(note.segments[0].speaker, None);
        assert_eq!(note.segments[0].multi, Some(true), "多人旗已落");
        // 归给真实说话人:多人旗清除(已被认领即不再是"分不开")
        store.set_segment_speaker("20260101-000002", 0, "混杂段", "S1").unwrap();
        let note = store.load("20260101-000002").unwrap();
        assert_eq!(note.segments[0].speaker.as_deref(), Some("S1"));
        assert_eq!(note.segments[0].multi, None, "认领后多人旗清除");
    }

    /// 手动与会人整表替换:trim/去空/按序去重/截 50;空表清空且不落盘键。
    #[test]
    fn set_attendees_normalizes_and_roundtrips() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join("20260101-000003");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            serde_json::to_vec(&NoteMeta {
                schema_version: SCHEMA_VERSION,
                id: "20260101-000003".into(),
                title: "t".into(),
                started_at: "t".into(),
                ended_at: None,
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false,
                attendees: vec![], attendees_removed: vec![],
                asr_engine: None,
                imported_from: None,
            })
            .unwrap(),
        )
        .unwrap();
        store
            .set_attendees("20260101-000003", &[" 孙小川 ".into(), "".into(), "孙小川".into(), "用户本人".into()])
            .unwrap();
        let meta = store.load("20260101-000003").unwrap().meta;
        assert_eq!(meta.attendees, vec!["孙小川", "用户本人"], "trim+去重保序");
        // 整串多分隔符(中英文逗号/分号/顿号)一次拆开;英文名内的空格不拆
        store
            .set_attendees("20260101-000003", &["用户本人，王小北,田乐天；张文静;吴老师、John Smith，".into()])
            .unwrap();
        let meta = store.load("20260101-000003").unwrap().meta;
        assert_eq!(
            meta.attendees,
            vec!["用户本人", "王小北", "田乐天", "张文静", "吴老师", "John Smith"],
            "多分隔符拆分;空格保留在英文名内"
        );
        store.set_attendees("20260101-000003", &[]).unwrap();
        let raw = std::fs::read_to_string(dir.join("meta.json")).unwrap();
        assert!(!raw.contains("attendees"), "空表不落盘键(旧 meta 形状兼容)");
    }

    /// 混合时区排序:系统时区漂移期录的笔记(-07:00)与常态(+08:00)混在一起时,
    /// 列表按真实时刻排,不按字符串(2026-09-09 用户实报的乱序)。
    #[test]
    fn list_sorts_by_instant_across_mixed_timezones() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let mk = |id: &str, started: &str| {
            let dir = tmp.path().join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("meta.json"),
                serde_json::to_vec(&NoteMeta {
                    schema_version: SCHEMA_VERSION,
                    id: id.into(),
                    title: id.into(),
                    started_at: started.into(),
                    ended_at: None,
                    state: "complete".into(),
                    calendar: None,
                    calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
                    asr_engine: None,
                    imported_from: None,
                })
                .unwrap(),
            )
            .unwrap();
        };
        // 北京 14:00(+08)与"美西 05:31"(-07,真实=北京 20:31):字符串序 14:00 在前,
        // 真实时刻序 20:31 在前。
        mk("20260908-140044", "2026-09-08T14:00:44.143714+08:00");
        mk("20260908-053117", "2026-09-08T05:31:17.069653-07:00");
        mk("20260908-100120", "2026-09-08T10:01:20.993374+08:00");
        let ids: Vec<String> = store.list().into_iter().map(|n| n.id).collect();
        assert_eq!(
            ids,
            vec!["20260908-053117", "20260908-140044", "20260908-100120"],
            "真实时刻倒序:美西写法的 20:31 排最上"
        );
    }

    /// 自动标题的条件改名:默认名可换;用户手动命名后拒写(手动标题优先级最高,
    /// 2026-09-05 用户点名)——判定看盘上当前值,不吃调用方过期快照。
    #[test]
    fn rename_if_default_never_clobbers_manual_title() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join("20260101-000001");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            serde_json::to_vec(&NoteMeta {
                schema_version: SCHEMA_VERSION,
                id: "20260101-000001".into(),
                title: "周六上午的会议".into(), // 默认样式
                started_at: "t".into(),
                ended_at: Some("t".into()),
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
                asr_engine: None,
                imported_from: None,
            })
            .unwrap(),
        )
        .unwrap();
        // 默认名:自动标题可以换
        assert!(store.rename_if_default("20260101-000001", "AI 起的标题").unwrap());
        assert_eq!(store.load("20260101-000001").unwrap().meta.title, "AI 起的标题");
        // 用户手动改名后:自动标题拒写,手动名保留
        store.rename("20260101-000001", "我的手动标题").unwrap();
        assert!(!store.rename_if_default("20260101-000001", "AI 又起了一个").unwrap());
        assert_eq!(store.load("20260101-000001").unwrap().meta.title, "我的手动标题");
    }

    /// 场景二期折叠原语(issue #162):追加幂等/恢复往返/dual_path 场端到端/非双路零动作。
    #[test]
    fn suppress_restore_and_dual_path_fold() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join("20260101-000000");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            serde_json::to_vec(&NoteMeta {
                schema_version: SCHEMA_VERSION,
                id: "20260101-000000".into(),
                title: "t".into(),
                started_at: "t".into(),
                ended_at: Some("t".into()),
                state: "complete".into(),
                calendar: None,
                calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
                asr_engine: None,
                imported_from: None,
            })
            .unwrap(),
        )
        .unwrap();
        let segs = [
            r#"{"seq":0,"source":"system","text":"甲","start_ms":0,"end_ms":10000}"#,
            r#"{"seq":1,"source":"mic","text":"乙","start_ms":1000,"end_ms":3000}"#,
            r#"{"seq":2,"source":"mic","text":"丙","start_ms":20000,"end_ms":22000}"#,
        ];
        std::fs::write(dir.join("segments.jsonl"), segs.join("\n")).unwrap();
        // 非 dual_path(无 scene.json):零动作
        assert_eq!(store.fold_dual_path_echo("20260101-000000").unwrap(), 0);
        crate::scene::save(&dir, &crate::scene::SceneDoc {
            schema_version: 1,
            windows: vec![],
            final_scene: crate::scene::SC_DUAL_PATH.into(),
            backfilled: false,
        }).unwrap();
        // dual_path:seq1(全覆盖)折叠,seq2(不重叠)保留
        assert_eq!(store.fold_dual_path_echo("20260101-000000").unwrap(), 1);
        let note = store.load("20260101-000000").unwrap();
        assert_eq!(note.segments.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![0, 2]);
        assert_eq!(note.suppressed_segments.len(), 1);
        // 幂等:再折叠零新增
        assert_eq!(store.fold_dual_path_echo("20260101-000000").unwrap(), 0);
        // 恢复往返
        assert_eq!(store.restore_suppressed("20260101-000000", &[1]).unwrap(), 1);
        let note = store.load("20260101-000000").unwrap();
        assert_eq!(note.segments.len(), 3, "恢复后回到可见集合");
        // 再恢复:无事发生
        assert_eq!(store.restore_suppressed("20260101-000000", &[1]).unwrap(), 0);
    }
    use super::*;
    use crate::store::writer::NoteWriter;

    fn now() -> chrono::DateTime<chrono::Local> {
        chrono::Local::now()
    }

    /// 造一场完成的会议，返回 id。
    fn make_note(notes_dir: &std::path::Path, texts: &[&str], finalize: bool) -> String {
        let mut w = NoteWriter::create(notes_dir, now()).unwrap();
        for (i, t) in texts.iter().enumerate() {
            let s = i as u64 * 1000;
            w.append_final(
                if i % 2 == 0 { "mic" } else { "system" },
                t,
                s,
                s + 900,
                None,
                None,
            )
            .unwrap();
        }
        if finalize {
            w.finalize(now()).unwrap();
        }
        w.note_id().to_string()
    }

    #[test]
    fn list_sorts_desc_and_loads_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let id1 = make_note(tmp.path(), &["你好", "hello"], true);
        let id2 = make_note(tmp.path(), &["第二场"], true);
        let store = NoteStore::new(tmp.path().to_path_buf());

        let list = store.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, id2, "倒序：新会议在前");
        assert_eq!(list[1].id, id1);
        assert_eq!(list[0].state, "complete");
        assert!(list[0].duration_secs.is_some());

        let note = store.load(&id1).unwrap();
        assert_eq!(note.segments.len(), 2);
        assert_eq!(note.segments[0].text, "你好");
        assert_eq!(note.segments[1].source, "system");
        assert_eq!(note.skipped_lines, 0);
    }

    /// 存在 align.json 时,mic 段的时间戳按映射换到 system 时基,**并据此重排**。
    /// 重排是重点:时基漂移的笔记里 mic 行会整体早插到 system 行前面(实测最多早 148s),
    /// 只改时间戳不重排,转写读起来仍是错乱的问答顺序。
    #[test]
    fn align_map_shifts_mic_segments_and_reorders_them() {
        let tmp = tempfile::tempdir().unwrap();
        // mic 在 0ms、system 在 1000ms;mic 轨慢 2 倍速 → mic 的 0ms 其实对应 system 的 2000ms。
        let id = make_note(tmp.path(), &["麦克风这句", "系统这句"], true);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let before = store.load(&id).unwrap();
        assert_eq!(before.segments[0].source, "mic", "未纠正时 mic 排在前");

        let map = crate::player_align::TimeMap::new(vec![(0.0, 2.0), (100.0, 102.0)]).unwrap();
        crate::store::align::write(&tmp.path().join(&id), &map).unwrap();

        let after = store.load(&id).unwrap();
        assert_eq!(after.segments[0].source, "system", "纠正后次序翻转");
        let mic = after.segments.iter().find(|s| s.source == "mic").unwrap();
        assert_eq!((mic.start_ms, mic.end_ms), (2000, 2900), "mic 段整体后移 2s");
        let sys = after.segments.iter().find(|s| s.source == "system").unwrap();
        assert_eq!((sys.start_ms, sys.end_ms), (1000, 1900), "system 段不动");
    }

    /// align.json 是纠正的唯一开关:删掉即完全回到未纠正状态(缓存签名须跟着失效)。
    #[test]
    fn removing_align_map_restores_original_timestamps() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["麦克风这句", "系统这句"], true);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join(&id);
        let map = crate::player_align::TimeMap::new(vec![(0.0, 2.0), (100.0, 102.0)]).unwrap();
        crate::store::align::write(&dir, &map).unwrap();
        assert_eq!(store.load(&id).unwrap().segments[0].source, "system");

        std::fs::remove_file(dir.join(crate::store::align::ALIGN_FILE)).unwrap();
        let back = store.load(&id).unwrap();
        assert_eq!(back.segments[0].source, "mic", "删掉映射即回到未纠正");
        assert_eq!(back.segments[0].start_ms, 0);
    }

    #[test]
    fn interrupted_note_lists_with_duration_from_last_segment() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["一", "二", "三"], false); // 不 finalize = 崩溃
        let store = NoteStore::new(tmp.path().to_path_buf());
        let list = store.list();
        assert_eq!(list[0].state, "recording", "落盘态保持诚实");
        // 第 3 段 end_ms = 2000+900 → 2 秒
        assert_eq!(list[0].duration_secs, Some(2));
        let note = store.load(&id).unwrap();
        assert_eq!(note.segments.len(), 3, "崩溃前内容完好");
    }

    /// 侧栏时长扫描缓存:命中稳定,且 segments.jsonl 增长(续录)后按新末段刷新,
    /// 不粘旧值——签名(mtime,len)失配触发重扫。
    #[test]
    fn list_duration_cache_hits_but_invalidates_on_growth() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["一", "二"], false); // 末段 end_ms=1900 → 1s
        let store = NoteStore::new(tmp.path().to_path_buf());
        assert_eq!(store.list()[0].duration_secs, Some(1), "首次扫描");
        assert_eq!(
            store.list()[0].duration_secs,
            Some(1),
            "再取命中缓存,值一致"
        );
        // 续录追加更靠后的段:segments.jsonl 增长,签名变 → 重扫。
        let mut w = NoteWriter::resume(tmp.path(), &id).unwrap();
        w.append_final("mic", "三", 5000, 6000, None, None).unwrap();
        drop(w); // 保持中断态(不 finalize)
        assert_eq!(
            store.list()[0].duration_secs,
            Some(6),
            "增长后按新末段(6000ms)刷新,缓存不粘旧值"
        );
    }

    #[test]
    fn duration_prefers_segment_timeline_over_wall_clock() {
        let tmp = tempfile::tempdir().unwrap();
        // 完成的会议，段落时间轴止于 1900ms → 时长应为 1 秒（活跃时长），而非墙钟差。
        let id = make_note(tmp.path(), &["a", "b"], true);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let list = store.list();
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].duration_secs, Some(1), "以最大 end_ms(1900ms)为准");
    }

    #[test]
    fn load_skips_truncated_tail_line() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["完整句"], false);
        // 模拟崩溃写了半行
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(tmp.path().join(&id).join("segments.jsonl"))
            .unwrap();
        f.write_all(b"{\"seq\":1,\"source\":\"mic\",\"te").unwrap();
        drop(f);

        let note = NoteStore::new(tmp.path().to_path_buf()).load(&id).unwrap();
        assert_eq!(note.segments.len(), 1);
        assert_eq!(note.skipped_lines, 1);
    }

    #[test]
    fn corrupt_meta_falls_back_to_folder_name() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["x"], true);
        std::fs::write(tmp.path().join(&id).join("meta.json"), "not json").unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert!(list[0].title.contains("元数据损坏"));
        // 内容仍可读
        let note = store.load(&id).unwrap();
        assert_eq!(note.segments.len(), 1);
    }

    #[test]
    fn rename_and_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_note(tmp.path(), &["x"], true);
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.rename(&id, "周会").unwrap();
        assert_eq!(store.load(&id).unwrap().meta.title, "周会");
        assert_eq!(store.list()[0].title, "周会");
        store.delete(&id).unwrap();
        assert!(store.list().is_empty());
        assert!(store.load(&id).is_err());
    }

    #[test]
    fn rejects_path_traversal_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        for bad in ["../x", "a/b", "a\\b", "..", ""] {
            assert!(store.delete(bad).is_err(), "应拒绝非法 id: {bad}");
            assert!(store.load(bad).is_err());
            assert!(store.rename(bad, "t").is_err());
        }
    }

    #[test]
    fn empty_or_missing_notes_dir_lists_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().join("不存在"));
        assert!(store.list().is_empty());
    }

    /// 造带说话人的笔记：segs = (text, speaker)；known = 写入 speakers.json 的说话人表
    /// （与段内 speaker 解耦——测试需要「段里有、表里没有」的孤儿 id）。
    fn make_spk_note(
        dir: &std::path::Path,
        segs: &[(&str, Option<&str>)],
        known: &[&str],
    ) -> String {
        let mut w = NoteWriter::create(dir, now()).unwrap();
        for (i, (t, spk)) in segs.iter().enumerate() {
            let s = i as u64 * 1000;
            w.append_final("mic", t, s, s + 900, *spk, None).unwrap();
        }
        if !known.is_empty() {
            let pairs: Vec<(String, Vec<String>)> = known
                .iter()
                .map(|s| (s.to_string(), vec!["mic".to_string()]))
                .collect();
            w.sync_speakers(&pairs).unwrap();
        }
        w.finalize(now()).unwrap();
        w.note_id().to_string()
    }

    #[test]
    fn edit_segment_text_rewrites_only_target() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("原文一", None), ("原文二", None)], &[]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.edit_segment_text(&id, 1, "原文二", "改后二").unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.segments[0].text, "原文一", "非目标段不动");
        assert_eq!(n.segments[1].text, "改后二");
        assert_eq!(n.segments[1].seq, 1, "seq/时间戳等其余字段保留");
        assert_eq!(n.segments[1].start_ms, 1000);
    }

    #[test]
    fn edit_rejects_stale_expected_and_blank_text() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("原文", None)], &[]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let e = store
            .edit_segment_text(&id, 0, "别人已改过", "x")
            .unwrap_err();
        assert!(e.to_string().contains("请刷新后重试"), "乐观冲突提示: {e}");
        assert!(
            store.edit_segment_text(&id, 0, "原文", "   ").is_err(),
            "空文本拒绝"
        );
        assert!(
            store.edit_segment_text(&id, 99, "原文", "x").is_err(),
            "seq 不存在"
        );
        assert_eq!(
            store.load(&id).unwrap().segments[0].text,
            "原文",
            "拒绝路径不落盘"
        );
    }

    #[test]
    fn delete_segment_removes_line_and_preserves_corrupt_raw() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("一", None), ("二", None)], &[]);
        // 人为插入损坏行：编辑重写后必须原样保留（不丢数据）。
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(tmp.path().join(&id).join("segments.jsonl"))
            .unwrap();
        f.write_all(b"{corrupt-line\n").unwrap();
        drop(f);
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.delete_segment(&id, 0, "一").unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.segments.len(), 1);
        assert_eq!(n.segments[0].text, "二");
        assert_eq!(n.skipped_lines, 1, "损坏行经重写仍在（原样保留）");
    }

    #[test]
    fn set_segment_speaker_existing_new_and_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        // speakers.json 有 S1、S3；另有孤儿段 speaker=S5（表里没有）。
        let id = make_spk_note(
            tmp.path(),
            &[("甲", Some("S1")), ("乙", Some("S3")), ("丙", Some("S5"))],
            &["S1", "S3"],
        );
        let store = NoteStore::new(tmp.path().to_path_buf());
        // 改为既有说话人
        assert_eq!(store.set_segment_speaker(&id, 0, "甲", "S3").unwrap(), "S3");
        assert_eq!(
            store.load(&id).unwrap().segments[0].speaker.as_deref(),
            Some("S3")
        );
        // 未知说话人拒绝
        assert!(store.set_segment_speaker(&id, 0, "甲", "S99").is_err());
        // 新建：max 取 speakers 表(S1,S3,S5) 与段内(S5) 的并集 → S6
        let got = store.set_segment_speaker(&id, 1, "乙", "new").unwrap();
        assert_eq!(got, "S6");
        let n = store.load(&id).unwrap();
        assert_eq!(n.segments[1].speaker.as_deref(), Some("S6"));
        assert!(n.speakers.contains_key("S6"), "新说话人已入表(空名,无质心)");
        assert_eq!(n.speakers["S6"].name, "");
        assert!(n.speakers["S6"].centroid.is_none());
    }

    /// 删除说话人:表项移除,名下段落回到未标注;其他说话人与段落原样;未知 id 拒绝。
    #[test]
    fn delete_speaker_unassigns_segments_and_removes_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(
            tmp.path(),
            &[("甲", Some("S1")), ("乙", Some("S3")), ("丙", Some("S1"))],
            &["S1", "S3"],
        );
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.delete_speaker(&id, "S1").unwrap();
        let n = store.load(&id).unwrap();
        assert!(!n.speakers.contains_key("S1"), "表项必须移除");
        assert!(n.speakers.contains_key("S3"), "无关说话人不动");
        assert_eq!(n.segments[0].speaker, None, "名下段落回到未标注");
        assert_eq!(n.segments[2].speaker, None);
        assert_eq!(n.segments[1].speaker.as_deref(), Some("S3"), "他人段落不动");
        assert!(store.delete_speaker(&id, "S99").is_err(), "未知说话人拒绝");
    }

    /// 取消关联:只断开与库人物的绑定,表项与段落归属都留着。
    /// 与 delete_speaker 的分工是这条用例的重点——用户要的是"别再认成他",
    /// 不是"把这个说话人连同他说过的话一起抹掉"。
    #[test]
    fn clear_speaker_person_only_unlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(
            tmp.path(),
            &[("甲", Some("S1")), ("乙", Some("S3"))],
            &["S1", "S3"],
        );
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.assign_speaker_person(&id, "S1", "P7").unwrap();
        assert_eq!(
            store.load(&id).unwrap().speakers["S1"].person_id.as_deref(),
            Some("P7")
        );

        store.clear_speaker_person(&id, "S1").unwrap();
        let n = store.load(&id).unwrap();
        assert!(n.speakers.contains_key("S1"), "表项必须留着(不是删除说话人)");
        assert_eq!(n.speakers["S1"].person_id, None, "关联必须断开");
        assert_eq!(n.speakers["S1"].name, "", "本地名仍为空 → 显示回落到「新说话人 N」");
        assert_eq!(n.segments[0].speaker.as_deref(), Some("S1"), "段落归属一律不动");
        assert_eq!(n.segments[1].speaker.as_deref(), Some("S3"), "他人不受影响");
    }

    /// 2026-09-20 用户实报:取消关联之后,卡片上还挂着原来那个人的姓名。
    ///
    /// 根因是一条只对 assign_speaker_person 成立的不变式被当成了全局成立:
    /// assign_speaker_person_if(一键拆分收尾)只写 person_id、不动 name,盘上因此
    /// 真实存在 `name=「王大山」+ person_id=P7` 这种表项(用户库里就有),取消关联
    /// 只清 person_id,名字照样显示。
    ///
    /// 本用例同时钉住**收窄后的判据**:本地名等于库里那个人的现名才清(那名字本就
    /// 是"那个人的"),本地名是用户给本篇起的别的标签则留着——清掉等于替用户丢掉
    /// 他亲手打的字。
    #[test]
    fn clear_speaker_person_drops_the_name_that_came_from_that_person() {
        let tmp = tempfile::tempdir().unwrap();
        // 声纹库挂在 notes_dir 的上一级(与 join_person_names 同一条路径),
        // 所以笔记根要落在 tmp/notes 下,库文件落 tmp/voiceprints.json。
        let notes = tmp.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(
            tmp.path().join("voiceprints.json"),
            serde_json::json!({
                "schema_version": 1,
                "next_person": 8,
                "people": { "P7": { "name": "王大山", "total_ms": 0, "last_seen": "" } }
            })
            .to_string(),
        )
        .unwrap();
        let store = NoteStore::new(notes.clone());

        // ① 本地名 == 库现名(一键拆分那条路造出来的形态)→ 取消关联应一并清掉
        let id = make_spk_note(&notes, &[("甲", Some("S1"))], &["S1"]);
        store.rename_speaker(&id, "S1", "王大山").unwrap();
        store.assign_speaker_person_if(&id, "S1", "P7").unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.speakers["S1"].name, "王大山", "前提:本地名与库名同字");
        assert_eq!(n.speakers["S1"].person_id.as_deref(), Some("P7"));

        store.clear_speaker_person(&id, "S1").unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.speakers["S1"].person_id, None, "关联断开");
        assert_eq!(n.speakers["S1"].name, "", "那个人的名字必须随关联一起消失(回落「新说话人 N」)");
        assert!(n.speakers.contains_key("S1"), "表项仍在");
        assert_eq!(n.segments[0].speaker.as_deref(), Some("S1"), "段落归属不动");

        // ② 本地名是用户自己的标签(与库名不同)→ 留着,不替用户丢字
        let id2 = make_spk_note(&notes, &[("乙", Some("S1"))], &["S1"]);
        store.rename_speaker(&id2, "S1", "左边那位").unwrap();
        store.assign_speaker_person_if(&id2, "S1", "P7").unwrap();
        store.clear_speaker_person(&id2, "S1").unwrap();
        let n2 = store.load(&id2).unwrap();
        assert_eq!(n2.speakers["S1"].person_id, None);
        assert_eq!(n2.speakers["S1"].name, "左边那位", "与库名不同的本地标签与关联无关,不该被清");
    }

    /// 合并前审核(低):声纹建议的清除**不该**依赖"库里查得到名字"。未命名的自动
    /// 人物是常态(新说话人 130 这种),库读不出名字时若把建议留着,取消关联的下一刻
    /// chip 上又浮出「建议:此人」——把用户刚否掉的结论原样再劝一遍。
    #[test]
    fn clear_speaker_person_drops_the_hint_even_for_an_unnamed_person() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = tmp.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        // P7 存在但**没有名字**(自动建档、尚未命名)
        std::fs::write(
            tmp.path().join("voiceprints.json"),
            serde_json::json!({
                "schema_version": 1, "next_person": 8,
                "people": { "P7": { "name": "", "total_ms": 0, "last_seen": "" } }
            })
            .to_string(),
        )
        .unwrap();
        let store = NoteStore::new(notes.clone());
        let id = make_spk_note(&notes, &[("甲", Some("S1"))], &["S1"]);
        store.assign_speaker_person_if(&id, "S1", "P7").unwrap();
        store.set_speaker_hints(&id, &[("S1".to_string(), "P7".to_string())]).unwrap();
        assert_eq!(
            store.load(&id).unwrap().speakers["S1"].hint_person.as_deref(),
            Some("P7"),
            "前提:建议指向即将被解除的那个人"
        );

        store.clear_speaker_person(&id, "S1").unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.speakers["S1"].person_id, None);
        assert_eq!(
            n.speakers["S1"].hint_person, None,
            "刚否掉的人不得立刻又被建议一遍(哪怕库里他还没名字)"
        );
    }

    /// 样本↔会议同步的 CAS:期望值命中才改派/解除;被改成别人则拒绝不覆盖;幂等。
    #[test]
    fn set_speaker_person_if_is_cas_and_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("甲", Some("S1"))], &["S1"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.assign_speaker_person(&id, "S1", "P7").unwrap();
        // 期望 P7 → 改派 P9
        store.set_speaker_person_if(&id, "S1", "P7", Some("P9")).unwrap();
        assert_eq!(store.load(&id).unwrap().speakers["S1"].person_id.as_deref(), Some("P9"));
        // 期望仍写 P7(已过期)→ 拒绝,现值不动
        assert!(store.set_speaker_person_if(&id, "S1", "P7", None).is_err());
        assert_eq!(store.load(&id).unwrap().speakers["S1"].person_id.as_deref(), Some("P9"));
        // 幂等:目标已是现值,期望值错也不报错
        assert!(store.set_speaker_person_if(&id, "S1", "P0", Some("P9")).is_ok());
        // 期望 P9 → 解除
        store.set_speaker_person_if(&id, "S1", "P9", None).unwrap();
        assert_eq!(store.load(&id).unwrap().speakers["S1"].person_id, None);
        assert!(store.set_speaker_person_if(&id, "S99", "P9", None).is_err(), "未知说话人拒绝");
    }

    #[test]
    fn clear_speaker_person_is_idempotent_and_rejects_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("甲", Some("S1"))], &["S1"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        // 本就没关联:幂等成功,不报错(用户连点两次不该看见错误)
        assert!(store.clear_speaker_person(&id, "S1").is_ok());
        assert!(store.clear_speaker_person(&id, "S99").is_err(), "未知说话人拒绝");
    }

    #[test]
    fn rename_speaker_persists_and_missing_file_tolerated() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "x", 0, 2000, Some("S1"), None)
            .unwrap();
        w.sync_speakers(&[("S1".into(), vec!["mic".into()])])
            .unwrap();
        w.finalize(now()).unwrap();
        drop(w); // writer 持锁到 Drop:释放目录锁后编辑路径才能取锁
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.rename_speaker(&id, "S1", "张三").unwrap();
        assert_eq!(store.load(&id).unwrap().speakers["S1"].name, "张三");
        // speakers.json 缺失的旧笔记(P3 产物)：load 正常，speakers 为空表
        let id2 = make_note(tmp.path(), &["旧"], true);
        let n2 = store.load(&id2).unwrap();
        assert!(n2.speakers.is_empty());
    }

    #[test]
    fn assign_speaker_person_sets_link_clears_local_name_and_rejects_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "x", 0, 2000, Some("S1"), None)
            .unwrap();
        w.sync_speakers(&[("S1".into(), vec!["mic".into()])])
            .unwrap();
        w.finalize(now()).unwrap();
        drop(w); // writer 持锁到 Drop:释放目录锁后编辑路径才能取锁
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.rename_speaker(&id, "S1", "本地名").unwrap();
        store.assign_speaker_person(&id, "S1", "P7").unwrap();
        // 直读盘上原始表(load 会做库 join,person 悬空时不动 name):person 已写、本地名已清。
        let raw = std::fs::read_to_string(tmp.path().join(&id).join("speakers.json")).unwrap();
        assert!(
            raw.contains(r#""person_id": "P7""#) || raw.contains(r#""person_id":"P7""#),
            "{raw}"
        );
        assert!(
            !raw.contains("本地名"),
            "关联须清空本地改名,否则永远压过库名: {raw}"
        );
        // 未知说话人拒绝,不凭空造表项。
        assert!(store.assign_speaker_person(&id, "S9", "P7").is_err());
    }

    /// 并发丢更新回归:rename_speaker 与 set_segment_speaker("new") 两线程互跑,
    /// 无锁时各自 read-modify-write 整表覆盖,终态必然缺改动;EDIT_LOCK 下两者全存活。
    #[test]
    fn concurrent_speaker_edits_do_not_lose_updates() {
        use std::sync::Arc;
        let tmp = tempfile::tempdir().unwrap();
        let dir = Arc::new(tmp.path().to_path_buf());

        // 先创建笔记，确保目录存在
        let id = {
            let mut w = NoteWriter::create(&dir, now()).unwrap();
            w.append_final("mic", "甲", 0, 900, Some("S1"), None)
                .unwrap();
            w.append_final("mic", "乙", 1000, 1900, Some("S1"), None)
                .unwrap();
            w.sync_speakers(&[("S1".into(), vec!["mic".into()])])
                .unwrap();
            w.finalize(now()).unwrap();
            w.note_id().to_string()
        };

        let t1 = std::thread::spawn({
            let (dir, id) = (Arc::clone(&dir), id.clone());
            move || {
                for i in 0..20 {
                    NoteStore::new((*dir).clone())
                        .rename_speaker(&id, "S1", &format!("名{i}"))
                        .unwrap();
                }
            }
        });
        let t2 = std::thread::spawn({
            let (dir, id) = (Arc::clone(&dir), id.clone());
            move || {
                for _ in 0..20 {
                    NoteStore::new((*dir).clone())
                        .set_segment_speaker(&id, 1, "乙", "new")
                        .unwrap();
                }
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        let n = NoteStore::new((*dir).clone()).load(&id).unwrap();
        assert_eq!(n.speakers["S1"].name, "名19", "rename 线程的最后写入存活");
        // S1 + 20 个新建说话人:任何一次丢更新都会让计数不足 21。
        assert_eq!(n.speakers.len(), 21, "20 次新建全部存活,无丢更新");
    }

    /// notes join：speaker 本地 name 空 + person_id 可解析 + 库中该人有名 → load 后
    /// 用库名填充；本地已有名字的 speaker 不被覆盖。
    #[test]
    fn load_joins_person_name_from_library_but_local_name_wins() {
        let tmp = tempfile::tempdir().unwrap();
        // notes_dir 与 voiceprints.json 并列在 app_data_dir 根下（notes_dir 的父级）。
        let app_data_dir = tmp.path();
        let notes_dir = app_data_dir.join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();

        // 造库文件：P1 名"张三"。
        std::fs::write(
            app_data_dir.join("voiceprints.json"),
            r#"{"schema_version":1,"next_person":2,"people":{"P1":{"name":"张三","total_ms":10000,"last_seen":"t1"}},"redirects":{}}"#,
        )
        .unwrap();

        // 造笔记：S1 本地无名、关联 P1；S2 本地已有名"李四"、关联另一个 P2（库中不存在也无妨，
        // 走不到 resolve 那步，因为本地名优先短路）。
        let mut w = NoteWriter::create(&notes_dir, now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "甲说", 0, 900, Some("S1"), None)
            .unwrap();
        w.append_final("mic", "乙说", 1000, 1900, Some("S2"), None)
            .unwrap();
        w.finalize(now()).unwrap();
        std::fs::write(
            w.dir().join("speakers.json"),
            r#"{"S1":{"name":"","sources":["mic"],"person_id":"P1"},"S2":{"name":"李四","sources":["mic"],"person_id":"P2"}}"#,
        )
        .unwrap();

        let store = NoteStore::new(notes_dir.clone());
        let note = store.load(&id).unwrap();
        assert_eq!(
            note.speakers["S1"].name, "张三",
            "本地无名 + 库有名 → 用库名填充"
        );
        assert_eq!(note.speakers["S2"].name, "李四", "本地已有名字不被库名覆盖");

        // 磁盘上的 speakers.json 不应被 join 改写（只读视图）。
        let raw = std::fs::read_to_string(w.dir().join("speakers.json")).unwrap();
        assert!(raw.contains(r#""name":"""#), "join 只影响返回值，不落盘");
    }

    /// 库合并归一(展示层)：笔记里 speaker 引用的 person_id 已被库 merge 重定向
    /// (loser→winner)时，load 应把 person_id 改写为 winner 并 join winner 的名字——
    /// 同一个人在旧笔记里也呈现合并后的全局身份;磁盘不落。
    #[test]
    fn load_resolves_merged_person_id_to_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data_dir = tmp.path();
        let notes_dir = app_data_dir.join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();

        // 库：P2 已并入 P1(redirects),P1 名"张三"。
        std::fs::write(
            app_data_dir.join("voiceprints.json"),
            r#"{"schema_version":1,"next_person":3,"people":{"P1":{"name":"张三","total_ms":10000,"last_seen":"t1"}},"redirects":{"P2":"P1"}}"#,
        )
        .unwrap();

        let mut w = NoteWriter::create(&notes_dir, now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "甲说", 0, 900, Some("S1"), None)
            .unwrap();
        w.finalize(now()).unwrap();
        std::fs::write(
            w.dir().join("speakers.json"),
            r#"{"S1":{"name":"","sources":["mic"],"person_id":"P2"}}"#,
        )
        .unwrap();

        let note = NoteStore::new(notes_dir).load(&id).unwrap();
        assert_eq!(
            note.speakers["S1"].person_id.as_deref(),
            Some("P1"),
            "loser 引用归一到 winner"
        );
        assert_eq!(note.speakers["S1"].name, "张三", "名字随 winner join");
        let raw = std::fs::read_to_string(w.dir().join("speakers.json")).unwrap();
        assert!(
            raw.contains(r#""person_id":"P2""#),
            "归一只影响返回值，不落盘"
        );
    }

    /// 库文件缺失（notes_dir 的上一级没有 voiceprints.json）时 load 不 panic，
    /// name 保持本地原值（空串）。
    #[test]
    fn load_tolerates_missing_voiceprint_library() {
        let tmp = tempfile::tempdir().unwrap();
        let notes_dir = tmp.path().join("notes");
        std::fs::create_dir_all(&notes_dir).unwrap();

        let mut w = NoteWriter::create(&notes_dir, now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "甲说", 0, 900, Some("S1"), None)
            .unwrap();
        w.finalize(now()).unwrap();
        std::fs::write(
            w.dir().join("speakers.json"),
            r#"{"S1":{"name":"","sources":["mic"],"person_id":"P1"}}"#,
        )
        .unwrap();

        let store = NoteStore::new(notes_dir);
        let note = store.load(&id).unwrap(); // 无库文件不 panic
        assert_eq!(
            note.speakers["S1"].name, "",
            "库缺失，name 保持本地原值（空）"
        );
    }

    /// 读侧单一真值源:load 过滤空白段、按 (start_ms, seq) 稳定排序——
    /// 详情页与导出共同继承,消除 ECHO hold 落盘交错。
    #[test]
    fn load_filters_blank_and_sorts_by_start_ms() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = NoteWriter::create(tmp.path(), now()).unwrap();
        let id = w.note_id().to_string();
        w.append_final("mic", "后", 5000, 6000, None, None).unwrap(); // seq 0
        w.append_final("system", "   ", 500, 900, None, None)
            .unwrap(); // seq 1 空白段
        w.append_final("mic", "前", 1000, 1500, None, None).unwrap(); // seq 2
        w.append_final("system", "同前", 1000, 1400, None, None)
            .unwrap(); // seq 3 同 start,按 seq 稳定
        w.finalize(now()).unwrap();
        let n = NoteStore::new(tmp.path().to_path_buf()).load(&id).unwrap();
        let texts: Vec<&str> = n.segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            ["前", "同前", "后"],
            "空白段滤除,start_ms 升序,同值按 seq"
        );
        assert_eq!(n.skipped_lines, 0, "空白段不是损坏行,不计 skipped");
    }

    /// 笔记目录被 flock 独占期间(录制中/另一实例持有),编辑路径应被明确拒绝，
    /// 而不是与持锁方互相覆盖 segments.jsonl。make_spk_note 内部已 finalize 并
    /// 落 writer 出作用域(锁随之释放)，这里额外用独立句柄模拟"另一持有者"。
    #[test]
    fn edit_rejected_while_note_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("原文", None)], &[]);
        let dir = tmp.path().join(&id);
        let _lock = crate::store::notelock::NoteLock::try_exclusive(&dir)
            .unwrap()
            .unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let err = store
            .edit_segment_text(&id, 0, "原文", "改")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("正被占用"),
            "锁占用时编辑应被明确拒绝,实际: {err}"
        );
    }

    #[test]
    fn title_reads_meta_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("n1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            r#"{"schema_version":1,"id":"n1","title":"周会","started_at":"2026-07-14T10:00:00+08:00","ended_at":null,"state":"complete"}"#,
        )
        .unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        assert_eq!(store.title("n1").as_deref(), Some("周会"));
        assert_eq!(store.title("nope"), None, "不存在的笔记 → None");
    }
    /// 「就此结束」:中断笔记免续录收尾。ended_at = started_at + 段落最大 end_ms
    /// (与列表页时长口径一致);非 recording 态幂等不动;无段落回退当前时刻。
    #[test]
    fn finalize_interrupted_completes_with_segment_end_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("n1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            r#"{"schema_version":1,"id":"n1","title":"t","started_at":"2026-08-24T15:26:17+08:00","ended_at":null,"state":"recording"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("segments.jsonl"),
            concat!(
                r#"{"seq":0,"source":"mic","text":"a","start_ms":0,"end_ms":1000,"speaker":"S1","rms":0.1}"#, "\n",
                r#"{"seq":1,"source":"mic","text":"b","start_ms":50000,"end_ms":533000,"speaker":"S1","rms":0.1}"#, "\n",
            ),
        )
        .unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        assert!(store.finalize_interrupted("n1").unwrap(), "首次收尾应落盘");
        let m = read_meta(&dir).unwrap();
        assert_eq!(m.state, "complete");
        assert_eq!(
            m.ended_at.as_deref(),
            Some("2026-08-24T15:35:10+08:00"),
            "ended = started + 533s(段落最大 end_ms)"
        );
        assert!(!store.finalize_interrupted("n1").unwrap(), "已完成:幂等,不再动");
        assert_eq!(read_meta(&dir).unwrap(), m, "第二次调用逐位不变");

        // 无段落:回退当前时刻(只验存在性与态,不钉墙钟)。
        let d2 = tmp.path().join("n2");
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(
            d2.join("meta.json"),
            r#"{"schema_version":1,"id":"n2","title":"t","started_at":"2026-08-24T15:26:17+08:00","ended_at":null,"state":"recording"}"#,
        )
        .unwrap();
        assert!(store.finalize_interrupted("n2").unwrap());
        let m2 = read_meta(&d2).unwrap();
        assert_eq!(m2.state, "complete");
        assert!(m2.ended_at.is_some(), "无段落也要有 ended_at(回退 now)");
    }

    #[test]
    fn calendar_snapshot_roundtrip_and_legacy_compat() {
        // 旧 meta(无 calendar 键)→ None/false;带快照往返保真。
        let legacy = r#"{"schema_version":1,"id":"n","title":"t","started_at":"","ended_at":null,"state":"complete"}"#;
        let m: NoteMeta = serde_json::from_str(legacy).unwrap();
        assert!(m.calendar.is_none());
        assert!(!m.calendar_cleared);

        let mut m2 = m.clone();
        m2.calendar = Some(crate::store::CalendarSnapshot {
            event_id: "ev1".into(),
            title: "周会".into(),
            attendees: vec![crate::store::CalendarAttendee {
                name: "张伟".into(),
                email: "zw@x.com".into(),
                is_me: false,
            }],
            matched_at: "2026-08-08T10:00:00+08:00".into(),
            match_kind: "auto".into(),
        });
        let json = serde_json::to_string(&m2).unwrap();
        assert!(json.contains("\"attendees\""), "attendees 固定序列化");
        let back: NoteMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(back, m2);
    }

    #[test]
    fn update_calendar_conditional_write_under_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let dir = tmp.path().join("n1");
        std::fs::create_dir_all(&dir).unwrap();
        let meta = NoteMeta {
            schema_version: SCHEMA_VERSION,
            id: "n1".into(),
            title: "t".into(),
            started_at: "2026-08-08T09:00:00+08:00".into(),
            ended_at: Some("2026-08-08T10:00:00+08:00".into()),
            state: "complete".into(),
            calendar: None,
            calendar_cleared: false, attendees: vec![], attendees_removed: vec![],
            asr_engine: None,
            imported_from: None,
        };
        write_meta_atomic(&dir, &meta).unwrap();

        // f 返回 false → 不写。
        assert!(!store.update_calendar("n1", |_| false).unwrap());
        // 条件写:仍为空才绑(自动匹配语义)。
        assert!(store
            .update_calendar("n1", |m| {
                if m.calendar.is_some() || m.calendar_cleared {
                    return false;
                }
                m.calendar = Some(crate::store::CalendarSnapshot {
                    event_id: "ev".into(),
                    title: "会".into(),
                    attendees: vec![],
                    matched_at: "t".into(),
                    match_kind: "auto".into(),
                });
                true
            })
            .unwrap());
        // 清除 tombstone 后,同一自动写回调返回 false。
        assert!(store
            .update_calendar("n1", |m| {
                m.calendar = None;
                m.calendar_cleared = true;
                true
            })
            .unwrap());
        assert!(!store
            .update_calendar("n1", |m| {
                if m.calendar.is_some() || m.calendar_cleared {
                    return false;
                }
                true
            })
            .unwrap());
        assert!(!dir.join("meta.json.tmp").exists(), "无 tmp 残留");
    }


    // ── 拆分:占号 / 批量改派(Phase D) ──

    #[test]
    fn reserve_and_release_reserved_speakers() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("a", Some("S1"))], &["S1"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let ids = store.peek_next_speaker_ids(&id, 2).unwrap();
        store.reserve_speakers(&id, &ids, "so-x").unwrap();
        let n = store.load(&id).unwrap();
        assert!(ids.iter().all(|s| n.speakers[s].reserved_by.as_deref() == Some("so-x")));
        // 撞号整体失败
        assert!(store.reserve_speakers(&id, &ids[..1].to_vec(), "so-y").is_err());
        // 其中一个被启用(改派),清理只删仍为空的另一个
        store
            .batch_set_segment_speaker(&id, &[(0, "S1".into(), ids[0].clone())], "so-x")
            .unwrap();
        assert_eq!(store.release_reserved_speakers(&id, "so-x").unwrap(), 1);
        let n = store.load(&id).unwrap();
        assert!(n.speakers.contains_key(&ids[0]), "被引用的保留");
        assert!(!n.speakers.contains_key(&ids[1]), "仍为空的删掉");
        assert!(n.speakers[&ids[0]].reserved_by.is_none(), "启用即清所有权标记");
    }

    /// 一键拆分配套(2026-08-22):恢复原状 + 建议徽标生命周期。
    #[test]
    fn restore_after_unsplit_and_hint_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("a", Some("S1"))], &["S1", "S2"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        // 打标形态:multi 置位、关联被清。
        store.set_multi_speaker(&id, "S1").unwrap();
        // 恢复:multi 复位,prior 关联回填。
        store.restore_after_unsplit(&id, "S1", Some("P7")).unwrap();
        let n = store.load(&id).unwrap();
        let m = &n.speakers["S1"];
        assert!(!m.multi_speaker);
        assert_eq!(m.person_id.as_deref(), Some("P7"));
        // 用户已自己关联过 → 不覆盖。
        store.assign_speaker_person(&id, "S1", "P9").unwrap();
        store.restore_after_unsplit(&id, "S1", Some("P7")).unwrap();
        assert_eq!(store.load(&id).unwrap().speakers["S1"].person_id.as_deref(), Some("P9"));

        // hint:写入 → 改名清除;写入 → 关联清除。
        store.set_speaker_hints(&id, &[("S2".into(), "P3".into())]).unwrap();
        assert_eq!(store.load(&id).unwrap().speakers["S2"].hint_person.as_deref(), Some("P3"));
        store.rename_speaker(&id, "S2", "张三").unwrap();
        assert!(store.load(&id).unwrap().speakers["S2"].hint_person.is_none(), "改名清 hint");
        store.set_speaker_hints(&id, &[("S2".into(), "P3".into())]).unwrap();
        store.assign_speaker_person(&id, "S2", "P4").unwrap();
        let m2 = store.load(&id).unwrap().speakers["S2"].clone();
        assert!(m2.hint_person.is_none(), "关联清 hint");
    }

    /// 拆分预留项自带 split_born:关联时批量回灌永久关闭的依据。
    #[test]
    fn reserved_speakers_are_split_born() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("a", Some("S1"))], &["S1"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        store.reserve_speakers(&id, &["S9".to_string()], "so-t").unwrap();
        let n = store.load(&id).unwrap();
        assert!(n.speakers["S9"].split_born, "预留新号必须带 split_born");
    }

    /// 批量改派(UI 版,2026-08-22):全量 CAS 预检、"new" 整批一个号。
    #[test]
    fn set_segments_speaker_batches_with_single_new_id() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("a", Some("S1")), ("b", Some("S1")), ("c", Some("S2"))], &["S1", "S2"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        let got = store
            .set_segments_speaker(&id, &[(0, "a".into()), (1, "b".into())], "new")
            .unwrap();
        let n = store.load(&id).unwrap();
        assert_eq!(n.segments[0].speaker.as_deref(), Some(got.as_str()));
        assert_eq!(n.segments[1].speaker.as_deref(), Some(got.as_str()), "整批共享一个新号");
        assert_eq!(n.segments[2].speaker.as_deref(), Some("S2"), "未选段不动");
        // CAS 失配整体失败零写入
        let err = store
            .set_segments_speaker(&id, &[(2, "c".into()), (0, "错文".into())], "S2")
            .unwrap_err();
        assert!(err.to_string().contains("已变") || err.to_string().contains("没有"), "{err}");
        assert_eq!(store.load(&id).unwrap().segments[2].speaker.as_deref(), Some("S2"));
    }

    #[test]
    fn batch_reassign_is_all_or_nothing_cas() {
        let tmp = tempfile::tempdir().unwrap();
        let id = make_spk_note(tmp.path(), &[("a", Some("S1")), ("b", Some("S1"))], &["S1", "S2"]);
        let store = NoteStore::new(tmp.path().to_path_buf());
        // 第二条的 expected 故意写错:整体失败,第一条也不许落。
        let err = store
            .batch_set_segment_speaker(
                &id,
                &[(0, "S1".into(), "S2".into()), (1, "S9".into(), "S2".into())],
                "so-x",
            )
            .unwrap_err();
        assert!(err.to_string().contains("已变"), "{err}");
        let n = store.load(&id).unwrap();
        assert_eq!(n.segments[0].speaker.as_deref(), Some("S1"), "CAS 失败不得落任何一段");
        // 目标不存在:拒绝(拆分不现场分配编号)
        assert!(store
            .batch_set_segment_speaker(&id, &[(0, "S1".into(), "S99".into())], "so-x")
            .is_err());
        // 正常批量
        store
            .batch_set_segment_speaker(&id, &[(0, "S1".into(), "S2".into()), (1, "S1".into(), "S2".into())], "so-x")
            .unwrap();
        let n = store.load(&id).unwrap();
        assert!(n.segments.iter().all(|s| s.speaker.as_deref() == Some("S2")));
    }

    /// 2026-09-19 用户实报:导入一篇 38 分钟录音后,转写 worker 全程持 `.note.lock`
    /// 十几分钟,想趁等的时候把与会人员填上却被拒——"该笔记正被占用(录制或转码中,
    /// 可能来自另一个应用实例)",三个词全不对,人也无事可做。根因是 meta 与 segments
    /// 共用了一把目录级锁,而它们没有一个字节交集。
    ///
    /// 本用例锁死分锁后的两条语义:①`.note.lock` 被持有时,纯 meta 编辑照常成功;
    /// ②segments 级编辑**仍然**被它挡住——2026-07-13「双实例整表重写丢 35 分钟
    /// 转写」那道防线一寸都不能跟着拆掉。
    #[test]
    fn meta_edits_are_not_blocked_by_the_segments_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let id = make_note(tmp.path(), &["一", "二"], true);
        let dir = tmp.path().join(&id);

        // 模拟离线转写 worker:全程持 `.note.lock`(run_retranscribe_once 就是这么干的)。
        let held = crate::store::notelock::NoteLock::try_exclusive(&dir)
            .unwrap()
            .expect("段落锁此刻应可获取");

        // ── 纯 meta 编辑:五条路径都应照常成功 ──
        store.set_attendees(&id, &["张三,李四".into()]).unwrap();
        store.rename(&id, "季度评审").unwrap();
        store.set_attendees_removed(&id, &["A@b.com".into()]).unwrap();
        assert!(store
            .update_calendar(&id, |m| {
                m.calendar_cleared = true;
                true
            })
            .unwrap());
        crate::store::set_note_asr_engine(&dir, "firered").unwrap();

        let m = read_meta(&dir).expect("meta 应可读");
        assert_eq!(m.attendees, vec!["张三".to_string(), "李四".to_string()]);
        assert_eq!(m.title, "季度评审");
        assert_eq!(m.attendees_removed, vec!["a@b.com".to_string()]);
        assert!(m.calendar_cleared);
        assert_eq!(m.asr_engine.as_deref(), Some("firered"));

        // ── 段落级编辑:必须仍被挡住 ──
        assert!(
            store.edit_segment_text(&id, 0, "一", "改").is_err(),
            "segments 编辑必须仍被 .note.lock 挡住"
        );
        assert!(store.delete(&id).is_err(), "删整篇必须仍被 .note.lock 挡住");

        // 释放后段落编辑恢复——反证上面的拒绝确实来自这把锁,而非别的原因。
        drop(held);
        store.edit_segment_text(&id, 0, "一", "改").unwrap();
    }

    /// meta 编辑之间仍要跨进程互斥:两处并发各自整份写 meta 会互相丢字段,所以
    /// `.meta.lock` 被别人持着时读-改-写必须**失败**,而不是蒙头覆盖。
    #[test]
    fn meta_edits_exclude_each_other() {
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let id = make_note(tmp.path(), &["一"], true);
        let dir = tmp.path().join(&id);

        let held = crate::store::notelock::NoteLock::acquire_meta(&dir)
            .unwrap()
            .expect("meta 锁此刻应可获取");
        assert!(
            store.set_attendees(&id, &["张三".into()]).is_err(),
            "meta 锁被占时必须拒绝,不得并发整份写"
        );
        drop(held);
        store.set_attendees(&id, &["张三".into()]).unwrap();
        assert_eq!(read_meta(&dir).unwrap().attendees, vec!["张三".to_string()]);
    }

    /// 次要字段写入不得把一份尚可抢救的损坏 meta 覆盖成占位(strict 口径)。
    /// 改名等主编辑仍保留"占位兜底"——一篇 meta 坏掉的笔记应该还能被改名救回来。
    #[test]
    fn asr_engine_write_refuses_broken_meta_but_rename_still_heals() {
        /// 半截 JSON:serde 解不出,read_meta 返回 None。
        const BROKEN_META: &str = "{ \"id\": \"半个\"";
        let tmp = tempfile::tempdir().unwrap();
        let store = NoteStore::new(tmp.path().to_path_buf());
        let id = make_note(tmp.path(), &["一"], true);
        let dir = tmp.path().join(&id);
        std::fs::write(dir.join("meta.json"), BROKEN_META).unwrap();

        assert!(
            crate::store::set_note_asr_engine(&dir, "firered").is_err(),
            "meta 损坏时不该为了记一行引擎名就把它覆盖掉"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("meta.json")).unwrap(),
            BROKEN_META,
            "拒绝时盘上必须一字未动"
        );
        store.rename(&id, "救回来").unwrap();
        assert_eq!(read_meta(&dir).unwrap().title, "救回来");
    }
}
