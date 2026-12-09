<script lang="ts">
  // AI 页:Aing 大模型配置 + AI 助手接入(Task 2 自设置页迁入)。
  import { onMount } from "svelte";
  import {
    getSettings,
    setSettings,
    testRefineLlm,
    testRefineAgent,
    type Settings,
    type LlmProfile,
    type AgentProfile,
  } from "$lib/models";
  import { executorReady } from "$lib/refineReady";
  import {
    mcpAgentsStatus,
    mcpRegister,
    mcpUnregister,
    mcpManualSnippet,
    mcpHealedCount,
    mcpSkillStatus,
    mcpSkillInstall,
    mcpSkillUninstall,
    mcpCapabilities,
    mcpSkillRead,
    mcpSkillSave,
    refineAgentsProbe,
    type AgentStatus,
    type Capabilities,
  } from "$lib/mcp";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { t } from "$lib/i18n/index.svelte";
  import { goto } from "$app/navigation";
  import { page } from "$app/stores";
  import { aiLogsQuery } from "$lib/ailog";
  import RelationBackfillDialog from "$lib/RelationBackfillDialog.svelte";
  import EditableField from "$lib/EditableField.svelte";
  import { AI_TOOLS_GUIDE_ID } from "$lib/onboarding";
  import { Button } from "$lib/ui/components/button";
  import { Badge } from "$lib/ui/components/badge";
  import { Switch } from "$lib/ui/components/switch";
  import { Textarea } from "$lib/ui/components/textarea";
  import * as Select from "$lib/ui/components/select";

  let settings = $state<Settings | null>(null);
  /** danger 横幅：本页保存类操作的错误统一在此显示(精简自设置页的全局 error 横幅)。 */
  let error = $state("");

  // —— 执行体分层(2026-08-11 设计):资源层(在线模型档案/Agent 档案)与功能层
  //    (refine_executor/relations_executor 引用)解耦,配置一次处处可用。 ——
  /** 在线模型档案(settings 镜像)。 */
  let llmProfiles = $state<LlmProfile[]>([]);
  let agentProfiles = $state<AgentProfile[]>([]);
  let refineExecutor = $state("");
  let relationsExecutor = $state("");
  /** 资源区当前编辑的档案 id 与其字段编辑缓冲(失焦保存回 llm_profiles)。 */
  let selectedProfileId = $state("");
  let profLabel = $state("");
  let refineBaseUrl = $state("");
  let refineModel = $state("");
  let refineKey = $state("");
  let confirmDeleteProfile = $state(false);
  /** modelLabel/modelDesc/modelPlaceholder:该服务商对「模型」字段的定制文案(存 i18n 键,渲染处 t() 取值)。
      豆包(火山方舟)的调用凭据是控制台创建的「推理接入点」ID(ep- 开头),不是
      裸模型名——预填模型名对要求接入点的账号是坏值,故 model 留空、整行换文案。 */
  const REFINE_PRESETS = [
    { label: "DeepSeek", base: "https://api.deepseek.com/v1", model: "deepseek-chat" },
    { label: "Qwen", labelKey: "ai.aing.preset.qwen", base: "https://dashscope.aliyuncs.com/compatible-mode/v1", model: "qwen-plus" },
    {
      label: "Doubao",
      labelKey: "ai.aing.preset.doubao",
      base: "https://ark.cn-beijing.volces.com/api/v3",
      model: "",
      modelLabel: "ai.aing.doubao.modelLabel",
      modelDesc: "ai.aing.doubao.modelDesc",
      modelPlaceholder: "ep-20250712…",
    },
    { label: "Kimi", base: "https://api.moonshot.cn/v1", model: "moonshot-v1-auto" },
    { label: "OpenAI", base: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  ] as {
    label: string;
    /** 品牌名的字典键;仅中英名不同的服务商需要(如通义千问/Qwen),缺省直接显示 label。 */
    labelKey?: string;
    base: string;
    model: string;
    modelLabel?: string;
    modelDesc?: string;
    modelPlaceholder?: string;
  }[];
  /** 选中档案命中的模板(定制「模型」字段文案,如豆包的接入点说明)。 */
  const activePreset = $derived(REFINE_PRESETS.find((p) => p.base === refineBaseUrl.trim()));
  const selectedProfile = $derived(llmProfiles.find((p) => p.id === selectedProfileId));

  /** 旧世界 localStorage 草稿(vn.refineDrafts)一次性转正为正式档案:用户在分层
      改造前存过的多家 key 不丢。按 base_url 去重(后端迁移已把生效配置转成档案);
      转正后清掉草稿键,此路径此后不再触发。 */
  const REFINE_DRAFTS_KEY = "vn.refineDrafts";
  async function migrateLegacyDrafts(s: Settings) {
    let drafts: Record<string, { base?: string; model: string; key: string }>;
    try {
      const raw = localStorage.getItem(REFINE_DRAFTS_KEY);
      if (!raw) return;
      drafts = JSON.parse(raw);
    } catch {
      return;
    }
    const additions: LlmProfile[] = [];
    for (const [label, d] of Object.entries(drafts)) {
      if (!d?.key?.trim()) continue; // 只转有密钥的草稿,空壳无价值
      const preset = REFINE_PRESETS.find((p) => p.label === label);
      const base = (preset?.base ?? d.base ?? "").trim();
      if (!base) continue;
      const exists = [...s.llm_profiles, ...additions].some((p) => p.base_url.trim() === base);
      if (exists) continue;
      additions.push({
        id: newProfileId(),
        label: preset ? label : t("ai.aing.tab.custom"),
        base_url: base,
        model: (d.model ?? "").trim() || (preset?.model ?? ""),
        api_key: d.key.trim(),
      });
    }
    if (additions.length) {
      const ok = await saveSetting((fresh) => {
        fresh.llm_profiles.push(...additions);
      });
      // 保存失败不清草稿(codex 2026-08-11 P1):草稿是这些 key 的唯一副本,
      // 落盘未确认就删等于丢密钥;下次进页会带着草稿重试。
      if (!ok) return;
    }
    try {
      localStorage.removeItem(REFINE_DRAFTS_KEY);
    } catch {
      /* 清不掉也无害:下次去重后仍是零新增 */
    }
  }

  function newProfileId(): string {
    return "p-" + Math.random().toString(36).slice(2, 10);
  }

  /** 同名模板重复新建时给 label 编号(DeepSeek、DeepSeek 2、…),id 才是身份。 */
  function uniqueLabel(base: string): string {
    if (!llmProfiles.some((p) => p.label === base)) return base;
    let n = 2;
    while (llmProfiles.some((p) => p.label === `${base} ${n}`)) n += 1;
    return `${base} ${n}`;
  }

  function loadProfileFields() {
    const p = llmProfiles.find((x) => x.id === selectedProfileId);
    profLabel = p?.label ?? "";
    refineBaseUrl = p?.base_url ?? "";
    refineModel = p?.model ?? "";
    refineKey = p?.api_key ?? "";
  }

  function selectProfile(id: string) {
    if (id === selectedProfileId) return;
    selectedProfileId = id;
    llmTest = null;
    confirmDeleteProfile = false;
    loadProfileFields();
  }

  function saveProfile(): Promise<unknown> {
    llmTest = null;
    const id = selectedProfileId;
    if (!id) return Promise.resolve(false);
    // 与 id 一起快照全部字段(codex 2026-08-11 P1):mutator 在 saveChain 排队后
    // 才执行,期间切档案 tab 会把字段缓冲换成别家的值,晚读=拿 B 家的端点/密钥
    // 覆写 A 家档案。
    const label = profLabel.trim();
    const baseUrl = refineBaseUrl.trim();
    const model = refineModel.trim();
    const apiKey = refineKey.trim();
    return saveSetting((s) => {
      const p = s.llm_profiles.find((x) => x.id === id);
      if (!p) return;
      p.label = label || p.label;
      p.base_url = baseUrl;
      p.model = model;
      p.api_key = apiKey;
    });
  }

  function addProfile(tpl: { label: string; labelKey?: string; base: string; model: string }) {
    const id = newProfileId();
    const label = uniqueLabel(tpl.labelKey ? t(tpl.labelKey) : tpl.label);
    void saveSetting((s) => {
      s.llm_profiles.push({ id, label, base_url: tpl.base, model: tpl.model, api_key: "" });
      // 首个档案顺手成为 AI 整理执行体:免去「建完还要去功能区选一次」的空转。
      if (!s.refine_executor.trim()) s.refine_executor = `llm:${id}`;
    }).then(() => {
      selectedProfileId = id;
      loadProfileFields();
    });
  }

  function deleteProfile() {
    confirmDeleteProfile = false;
    // 快照被删档案 id(codex 2026-08-11 P1):mutator 排队期间切档案 tab 会改
    // selectedProfileId,晚读=删掉切过去的那家而不是按下删除键的那家。
    const id = selectedProfileId;
    const refstr = `llm:${id}`;
    if (refineExecutor.trim() === refstr || relationsExecutor.trim() === refstr) {
      error = t("ai.res.deleteInUse");
      return;
    }
    void saveSetting((s) => {
      // 权威在用判定必须对着链上的 fresh 设置再做一次(codex 2026-08-11 P2):
      // 上面的镜像快检只是即时反馈——「设为执行体」还排在本次之前的队里时,
      // 镜像尚未同步,单靠它会删出悬空执行体引用。
      if (s.refine_executor.trim() === refstr || s.relations_executor.trim() === refstr) {
        error = t("ai.res.deleteInUse");
        return;
      }
      s.llm_profiles = s.llm_profiles.filter((p) => p.id !== id);
    });
  }

  // —— 功能层:执行体引用 ——
  function setRefineExecutor(v: string) {
    void saveSetting((s) => (s.refine_executor = v));
  }
  function setRelationsExecutor(v: string) {
    void saveSetting((s) => (s.relations_executor = v));
  }
  const refineExecReady = $derived(
    !!settings && !!refineExecutor.trim() && executorReady(settings, refineExecutor.trim()),
  );

  // —— 本机 Agent 档案(资源区):kind 为当前编辑的一家,bin/model 是其档案字段缓冲 ——
  let refineAgent = $state("claude");
  let refineAgentBin = $state("");
  let refineAgentModel = $state("");
  // 测试三态(null=没测过);改相关字段即清空,防旧「通过」给改过的配置背书。
  let llmTest = $state<{ ok: boolean; msg: string } | null>(null);
  let llmTesting = $state(false);
  let agentTest = $state<{ ok: boolean; msg: string } | null>(null);
  let agentTesting = $state(false);
  const llmMissing = $derived(!refineBaseUrl.trim() || !refineModel.trim() || !refineKey.trim());
  async function runLlmTest() {
    llmTesting = true;
    llmTest = null;
    try {
      llmTest = { ok: true, msg: await testRefineLlm(refineBaseUrl.trim(), refineModel.trim(), refineKey.trim()) };
    } catch (e) {
      llmTest = { ok: false, msg: String(e) };
    } finally {
      llmTesting = false;
    }
  }
  async function runAgentTest() {
    agentTesting = true;
    agentTest = null;
    try {
      agentTest = { ok: true, msg: await testRefineAgent(refineAgent, refineAgentBin.trim(), refineAgentModel.trim()) };
    } catch (e) {
      agentTest = { ok: false, msg: String(e) };
    } finally {
      agentTesting = false;
    }
  }
  /** 五家 CLI 探测结果(key → 路径或 null);onMount 拉一次,切到 agent 模式时展示。 */
  let agentProbe = $state<Record<string, string | null>>({});
  const agentMissing = $derived(!refineAgentBin.trim() && !agentProbe[refineAgent]);
  // modelHint 存 i18n 键,渲染处 t() 取值。
  const AGENT_OPTIONS = [
    { key: "claude", label: "Claude Code", modelHint: "ai.aing.agentModelHint.claude" },
    { key: "codex", label: "Codex", modelHint: "ai.aing.agentModelHint.codex" },
    { key: "gemini", label: "Gemini", modelHint: "ai.aing.agentModelHint.gemini" },
    { key: "cursor", label: "Cursor", modelHint: "ai.aing.agentModelHint.cursor" },
    { key: "pi", label: "Pi", modelHint: "ai.aing.agentModelHint.pi" },
  ];
  const selectedAgentOption = $derived(AGENT_OPTIONS.find((a) => a.key === refineAgent) ?? AGENT_OPTIONS[0]);

  // 执行体选择器(Select 组件):空串(「不使用」/「跟随」)在控件层用哨兵值代表——
  // bits Select 把空串当「未选」。选项文本与触发器显示文本共用同一组函数,未就绪标注不走样。
  const EXEC_NONE = "__none__";
  // 状态徽章:中性 / warning 两种语义色(沿用旧 .pill 的 token)。
  const pillClass = "rounded-sm bg-muted text-muted-foreground";
  const pillWarnClass = "rounded-sm border-[var(--warning-line)] bg-[var(--warning-tint)] text-[var(--warning-ink)]";
  function llmOptionText(p: { label: string; api_key: string }): string {
    return `${p.label}${p.api_key.trim() ? "" : ` · ${t("ai.exec.missingKey")}`}`;
  }
  function agentRelationsBlocked(key: string, forRelations: boolean): boolean {
    return forRelations && !["claude", "gemini", "pi"].includes(key);
  }
  function agentOptionText(a: { key: string; label: string }, forRelations: boolean): string {
    return `${a.label}${agentRelationsBlocked(a.key, forRelations)
      ? ` · ${t("ai.exec.relationsUnsupported")}`
      : !(a.key in agentProbe) || agentProbe[a.key]
        ? ""
        : ` · ${t("ai.exec.notDetected")}`}`;
  }
  function executorText(value: string, forRelations: boolean, emptyText: string): string {
    if (!value) return emptyText;
    const profile = llmProfiles.find((p) => "llm:" + p.id === value);
    if (profile) return llmOptionText(profile);
    const agent = AGENT_OPTIONS.find((a) => "agent:" + a.key === value);
    if (agent) return agentOptionText(agent, forRelations);
    return value;
  }
  /** 家目录缩写为 ~,长路径在 row-desc 里不至于喧宾夺主。 */
  const shortPath = (p: string) => p.replace(/^\/Users\/[^/]+/, "~");

  // —— MCP(AI 助手接入):列表现扫现示,注册/移除后重拉;真值源是 Agent 配置文件 ——
  let mcpAgents = $state<AgentStatus[]>([]);
  let mcpAllowControl = $state(false);
  let mcpSnippet = $state("");
  let mcpSnippetOpen = $state(false);
  let mcpHealed = $state(0);
  let mcpBusy = $state<string | null>(null); // 正在操作的 agent key,防连点
  let mcpError = $state("");

  // Claude Code 技能:与 Agent 注册同理,真值源是磁盘文件,现查现示。
  let skillState = $state<string | null>(null);
  let skillBusy = $state(false);
  // 技能查看/编辑卡:展开后持有一份正文的本地拷贝,保存/恢复默认都走「拉新内容→替换」。
  let skillEditOpen = $state(false);
  let skillEditBusy = $state(false);
  let skillContent = $state("");

  // —— Agent 能调用什么(MCP 工具 + CLI 清单):纯静态数据,onMount 拉一次即可 ——
  let capabilities = $state<Capabilities | null>(null);
  let capError = $state("");

  // —— AI 调用日志:本页只留入口行(浏览/导出/打开目录在 /ai/logs 独立页),
  //    条数仅作说明位展示,拉取失败静默(入口不因统计失败而残缺)。 ——
  let aiLogsTotal = $state(0);
  let backfillOpen = $state(false);
  let promptCopied = $state(false);
  let guideStep = $state(0);
  let guidePosition = $state("left: 1rem; top: 1rem;");
  let guidePlacement = $state<"right" | "below">("right");
  const guideActive = $derived($page.url.searchParams.get("guide") === AI_TOOLS_GUIDE_ID);
  // eyebrow/title/body 存 i18n 键,渲染处 t() 取值。
  const GUIDE_STEPS = [
    {
      target: "aing-settings",
      eyebrow: "ai.guide.step1.eyebrow",
      title: "ai.guide.step1.title",
      body: "ai.guide.step1.body",
    },
    {
      target: "assistant-connect",
      eyebrow: "ai.guide.step2.eyebrow",
      title: "ai.guide.step2.title",
      body: "ai.guide.step2.body",
    },
    {
      target: "agent-capabilities",
      eyebrow: "ai.guide.step3.eyebrow",
      title: "ai.guide.step3.title",
      body: "ai.guide.step3.body",
    },
  ] as const;
  const currentGuide = $derived(GUIDE_STEPS[guideStep]);

  function scrollToSection(id: string) {
    document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
  }

  async function copyStarterPrompt() {
    try {
      await navigator.clipboard.writeText(t("ai.quickstart.starterPrompt"));
      promptCopied = true;
      setTimeout(() => (promptCopied = false), 1600);
    } catch {
      error = t("ai.quickstart.copyFailed");
    }
  }

  function positionGuideBubble() {
    if (!guideActive || !currentGuide) return;
    const el = document.getElementById(currentGuide.target);
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const bubbleWidth = Math.min(370, window.innerWidth - 24);
    const roomRight = window.innerWidth - rect.right;
    let left: number;
    let top: number;
    if (roomRight >= bubbleWidth + 24) {
      guidePlacement = "right";
      left = rect.right + 14;
      top = Math.max(12, Math.min(rect.top + 18, window.innerHeight - 260));
    } else {
      guidePlacement = "below";
      left = Math.max(12, Math.min(rect.left + 18, window.innerWidth - bubbleWidth - 12));
      top = Math.max(12, Math.min(rect.top + 62, window.innerHeight - 260));
    }
    guidePosition = `left:${left}px;top:${top}px;width:${bubbleWidth}px;`;
  }

  $effect(() => {
    if (!guideActive || !currentGuide) return;
    const target = currentGuide.target;
    const timer = setTimeout(() => {
      document.getElementById(target)?.scrollIntoView({ behavior: "smooth", block: "center" });
      setTimeout(positionGuideBubble, 260);
    }, 80);
    const reposition = () => positionGuideBubble();
    window.addEventListener("resize", reposition);
    window.addEventListener("scroll", reposition, true);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("resize", reposition);
      window.removeEventListener("scroll", reposition, true);
    };
  });

  async function completeGuide(goHooks = false) {
    try {
      const s = await getSettings();
      const completed = new Set(s.completed_guides);
      completed.add(AI_TOOLS_GUIDE_ID);
      await setSettings({ ...s, completed_guides: [...completed], mcp_onboarded: true });
    } catch {
      /* 保存失败时下次会再次提示，当前仍允许用户继续 */
    }
    goto(goHooks ? "/hooks/new?from=ai-guide" : "/ai", { replaceState: true });
  }

  function nextGuideStep() {
    if (guideStep < GUIDE_STEPS.length - 1) guideStep += 1;
    else void completeGuide(false);
  }

  async function loadAiLogsTotal() {
    try {
      aiLogsTotal = (await aiLogsQuery({ limit: 1 })).total;
    } catch {
      /* 静默 */
    }
  }

  onMount(() => {
    backfillOpen = new URLSearchParams(window.location.search).get("backfill") === "relations";
    loadAiLogsTotal();
    (async () => {
      try {
        const s = await getSettings();
        syncFromSettings(s);
        await migrateLegacyDrafts(s); // 旧 localStorage 草稿一次性转正为档案
      } catch { /* 首载失败:控件保持默认,操作时会再报错 */ }
    })();
    refineAgentsProbe().then((v) => (agentProbe = v)).catch(() => {});
    refreshMcp();
    refreshSkill();
    mcpManualSnippet().then((v) => (mcpSnippet = v)).catch(() => {});
    mcpHealedCount().then((n) => (mcpHealed = n)).catch(() => {});
    mcpCapabilities().then((v) => (capabilities = v)).catch((e) => (capError = String(e)));
  });

  /** settings → 本页各镜像 state。selectedProfileId 悬空时回落第一份档案。 */
  function syncFromSettings(s: Settings) {
    settings = s;
    llmProfiles = s.llm_profiles;
    agentProfiles = s.agent_profiles;
    refineExecutor = s.refine_executor;
    relationsExecutor = s.relations_executor;
    mcpAllowControl = s.mcp_allow_control;
    if (!llmProfiles.some((p) => p.id === selectedProfileId)) {
      selectedProfileId = llmProfiles[0]?.id ?? "";
    }
    loadProfileFields();
    const ap = agentProfiles.find((a) => a.kind === refineAgent);
    refineAgentBin = ap?.bin ?? "";
    refineAgentModel = ap?.model ?? "";
  }

  // —— 通用「取新鲜值→改→存」保存(失败回弹全部镜像)。
  //    串行化(codex 2026-08-11 P1):blur 保存与紧随其后的执行体切换可能并发,
  //    两次都读到同一旧快照,后写覆盖先写,静默回退前一处修改——用 promise 链
  //    排队,后一次保存必然读到前一次落盘后的新鲜值。返回本次保存是否成功,
  //    供草稿迁移这类"成功才可清理"的调用方判定。 ——
  let saveChain: Promise<boolean> = Promise.resolve(true);
  function saveSetting(mut: (s: Settings) => void): Promise<boolean> {
    const next = saveChain
      .catch(() => false) // 链上前一次失败不阻断后续保存
      .then(async () => {
        error = "";
        try {
          const fresh = await getSettings();
          mut(fresh);
          await setSettings(fresh);
          syncFromSettings(fresh);
          return true;
        } catch (e) {
          error = t("common.saveFailed", { e });
          const rolled = await getSettings().catch(() => settings);
          if (rolled) syncFromSettings(rolled);
          return false;
        }
      });
    saveChain = next;
    return next;
  }

  /** MCP 注册键 → 执行体 kind:可作 Aing 执行体的五家;其余(桌面端/第三方)仅注册接入。 */
  const EXEC_KIND: Record<string, string> = {
    "claude-code": "claude",
    codex: "codex",
    gemini: "gemini",
    cursor: "cursor",
    pi: "pi",
  };
  /** 智能体 tab 当前页(与在线模型同构,2026-08-11 冒烟反馈按智能体整合)。 */
  let selectedAgentKey = $state("claude-code");
  const currentAgent = $derived(mcpAgents.find((a) => a.key === selectedAgentKey));
  function selectAgentTab(key: string) {
    selectedAgentKey = key;
    const kind = EXEC_KIND[key];
    if (kind) selectAgentKind(kind); // 执行体五家:同步装载该家 bin/model 编辑缓冲
  }

  /** Agent 卡:切编辑哪家 CLI(纯 UI 态,不落盘)/字段失焦保存该家档案。 */
  function selectAgentKind(kind: string) {
    refineAgent = kind;
    agentTest = null;
    const ap = agentProfiles.find((a) => a.kind === kind);
    refineAgentBin = ap?.bin ?? "";
    refineAgentModel = ap?.model ?? "";
  }
  function saveRefineAgent(): Promise<unknown> {
    agentTest = null;
    const kind = refineAgent;
    const entry = { kind, bin: refineAgentBin.trim(), model: refineAgentModel.trim() };
    return saveSetting((s) => {
      const i = s.agent_profiles.findIndex((a) => a.kind === kind);
      if (i >= 0) s.agent_profiles[i] = entry;
      else s.agent_profiles.push(entry);
    });
  }

  // —— MCP(AI 助手接入)——
  async function refreshMcp() {
    try {
      mcpAgents = await mcpAgentsStatus();
    } catch (e) {
      mcpError = String(e);
    }
  }

  async function refreshSkill() {
    try {
      skillState = await mcpSkillStatus();
    } catch (e) {
      mcpError = String(e);
    }
  }

  async function toggleSkill() {
    skillBusy = true;
    try {
      if (skillState === "not_installed") {
        await mcpSkillInstall();
      } else {
        await mcpSkillUninstall();
        // 卸载成功即关闭并清空编辑卡:否则残留的旧正文再点「保存」会把文件写回磁盘,
        // 悄悄复活刚删除的 skill(save 会按需重建目录)。
        skillEditOpen = false;
        skillContent = "";
      }
      await refreshSkill();
    } catch (e) {
      mcpError = String(e);
    } finally {
      skillBusy = false;
    }
  }

  /** 查看/编辑卡展开(未安装时也可展开:拉到的是渲染默认稿,保存即以自管身份首次落盘)。 */
  async function openSkillEdit() {
    mcpError = "";
    skillEditBusy = true;
    try {
      const r = await mcpSkillRead();
      skillContent = r.content;
      skillEditOpen = true;
    } catch (e) {
      mcpError = String(e);
    } finally {
      skillEditBusy = false;
    }
  }

  /** 保存 = 编辑即接管。失败保留 textarea 当前内容(不回拉覆盖),经既有 error 横幅提示。 */
  async function saveSkillEdit() {
    mcpError = "";
    skillEditBusy = true;
    try {
      await mcpSkillSave(skillContent);
      const r = await mcpSkillRead();
      skillContent = r.content;
      await refreshSkill();
    } catch (e) {
      mcpError = String(e);
    } finally {
      skillEditBusy = false;
    }
  }

  /** 恢复默认:危险操作(覆盖用户编辑),confirm 二次确认后重装受管渲染稿并重拉内容。 */
  async function restoreSkillDefault() {
    if (!confirm(t("ai.mcp.skill.restoreConfirm"))) return;
    mcpError = "";
    skillEditBusy = true;
    try {
      await mcpSkillInstall();
      const r = await mcpSkillRead();
      skillContent = r.content;
      await refreshSkill();
    } catch (e) {
      mcpError = String(e);
    } finally {
      skillEditBusy = false;
    }
  }

  async function mcpToggleRegister(a: AgentStatus) {
    mcpBusy = a.key;
    mcpError = "";
    try {
      if (a.registered) {
        await mcpUnregister(a.key);
      } else {
        const [r] = await mcpRegister([a.key]);
        if (r && !r.ok) mcpError = `${a.name}: ${r.error ?? t("ai.mcp.registerFailed")}`;
      }
      // refreshMcp 也在 try 内:按钮解禁必须等列表真正刷新完成,否则刷新期间
      // 有一个窄窗口按钮已可点,连点可能撞上刷新中的旧数据。
      await refreshMcp();
    } catch (e) {
      mcpError = String(e);
    } finally {
      // finally 保证复位:即使 refreshMcp reject,按钮也不会永久禁用。
      mcpBusy = null;
    }
  }

  /** 手动配置片段复制。剪贴板权限被拒/不可用时静默失败会让用户以为复制成功却粘贴出空内容——
   *  失败时改提示手动选择文本;成功不额外提示(与现状一致)。 */
  async function copyMcpSnippet() {
    try {
      await navigator.clipboard.writeText(mcpSnippet);
    } catch {
      mcpError = t("ai.mcp.copyFailed");
    }
  }

  async function openMcpReadme() {
    await openUrl("https://github.com/SoulZhong/voice-notes#%E6%8E%A5%E5%85%A5-ai-%E5%8A%A9%E6%89%8B%EF%BC%88mcp%EF%BC%89");
  }

  async function saveMcpAllowControl() {
    if (!settings) return;
    const next = { ...settings, mcp_allow_control: mcpAllowControl };
    try {
      await setSettings(next);
      settings = next;
    } catch {
      if (settings) mcpAllowControl = settings.mcp_allow_control; // 失败回弹
    }
  }
</script>

<div class="page">
  <header class="topbar"><h1>AI</h1></header>

  <!-- 执行体选项(功能区两个选择器共用):在线模型档案 + 本机 Agent,
       未就绪状态直接标注在选项文本里,不让用户选完才发现不可用。
       forRelations:关系补建后端结构性只放行 Claude/Gemini/Pi(工具面收敛,见
       AgentRelationExecutor::new),其余 Agent 禁选并标注原因,不让用户选完
       跑一次预览/补建才发现必败(codex 2026-08-11 P2)。 -->
  {#snippet executorOptions(forRelations: boolean)}
    {#if llmProfiles.length}
      <Select.Group>
        <Select.GroupHeading>{t("ai.exec.groupLlm")}</Select.GroupHeading>
        {#each llmProfiles as p (p.id)}
          <Select.Item value={"llm:" + p.id}>{llmOptionText(p)}</Select.Item>
        {/each}
      </Select.Group>
    {/if}
    <Select.Group>
      <Select.GroupHeading>{t("ai.exec.groupAgent")}</Select.GroupHeading>
      {#each AGENT_OPTIONS as a (a.key)}
        <Select.Item value={"agent:" + a.key} disabled={agentRelationsBlocked(a.key, forRelations)}>
          {agentOptionText(a, forRelations)}
        </Select.Item>
      {/each}
    </Select.Group>
  {/snippet}

  {#if error}
    <div class="banner">{error}</div>
  {/if}

  <section class="quickstart" aria-labelledby="quickstart-title">
    <div class="quickstart-heading">
      <div>
        <h2 id="quickstart-title">{t("ai.quickstart.title")}</h2>
        <p>{t("ai.quickstart.intro")}</p>
      </div>
      <div class="quickstart-heading-actions">
        <span class="local-badge">{t("ai.quickstart.localBadge")}</span>
        <Button variant="outline" size="sm" onclick={() => { guideStep = 0; goto(`/ai?guide=${AI_TOOLS_GUIDE_ID}`); }}>{t("ai.quickstart.replay")}</Button>
      </div>
    </div>
    <div class="quickstart-path">
      <div class="quickstep">
        <span class="quickstep-no">1</span>
        <div>
          <strong>{t("ai.quickstart.step1.title")}</strong>
          <p>{t("ai.quickstart.step1.desc")}</p>
          <Button variant="link" size="xs" class="h-auto px-0 text-[0.78rem] font-normal text-ring" onclick={() => scrollToSection("aing-settings")}>{t("ai.quickstart.step1.action")}</Button>
        </div>
      </div>
      <div class="quickstep">
        <span class="quickstep-no">2</span>
        <div>
          <strong>{t("ai.quickstart.step2.title")}</strong>
          <p>{t("ai.quickstart.step2.desc")}</p>
          <Button variant="link" size="xs" class="h-auto px-0 text-[0.78rem] font-normal text-ring" onclick={() => scrollToSection("assistant-connect")}>
            {mcpAgents.some((a) => a.registered) ? t("ai.quickstart.step2.viewConnected") : t("ai.quickstart.step2.choose")}
          </Button>
        </div>
      </div>
      <div class="quickstep">
        <span class="quickstep-no">3</span>
        <div>
          <strong>{t("ai.quickstart.step3.title")}</strong>
          <p class="starter-prompt">{t("ai.quickstart.step3.quote", { prompt: t("ai.quickstart.starterPrompt") })}</p>
          <Button variant="link" size="xs" class="h-auto px-0 text-[0.78rem] font-normal text-ring" onclick={copyStarterPrompt}>{promptCopied ? t("ai.quickstart.copied") : t("ai.quickstart.copyExample")}</Button>
        </div>
      </div>
    </div>
    <p class="quickstart-foot">
      {t("ai.quickstart.foot.before")} <Button variant="link" size="xs" class="h-auto px-0 text-[0.78rem] font-normal text-ring" onclick={() => goto("/hooks")}>{t("ai.quickstart.foot.hooks")}</Button>
      {t("ai.quickstart.foot.after")}
    </p>
  </section>

  <!-- —— AI 整理(功能区):只选执行体;模型/Agent 的连接配置在下方资源区,
       配置一次可被多个 AI 功能复用(2026-08-11 执行体分层) —— -->
  <section id="aing-settings" class="anchor-section" class:guide-target={guideActive && guideStep === 0}>
    <h2 class="section-title">{t("ai.aing.sectionTitle")}</h2>
    <div class="rows">
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.exec.label")}</span>
          <span class="row-desc">
            {#if !refineExecutor.trim()}
              {t("ai.exec.noneDesc")}
            {:else if !refineExecReady}
              <span class="desc-warn">{t("ai.exec.notReadyDesc")}</span>
            {:else}
              {t("ai.exec.refineDesc")}
            {/if}
          </span>
        </div>
        <Select.Root
          type="single"
          value={refineExecutor || EXEC_NONE}
          onValueChange={(v) => setRefineExecutor(v === EXEC_NONE ? "" : v)}
        >
          <Select.Trigger class="max-w-64 flex-none" aria-label={t("ai.exec.label")}>
            <span class="truncate">{executorText(refineExecutor, false, t("ai.exec.none"))}</span>
          </Select.Trigger>
          <Select.Content>
            <Select.Item value={EXEC_NONE}>{t("ai.exec.none")}</Select.Item>
            {@render executorOptions(false)}
          </Select.Content>
        </Select.Root>
      </div>
      <p class="config-hint">{t("ai.aing.agentFailNote")}</p>
    </div>
  </section>

  <!-- —— 在线模型(资源区):档案化的服务商连接,tab=档案,绿点=已配密钥 —— -->
  <section id="online-models" class="anchor-section">
    <h2 class="section-title">{t("ai.res.modelsTitle")}</h2>
    <div class="rows">
      <div class="provider-tabs" role="tablist">
        {#each llmProfiles as p (p.id)}
          <Button
            variant="ghost"
            role="tab"
            aria-selected={selectedProfileId === p.id}
            class="-mb-px h-auto gap-[0.4em] rounded-none border-0 border-b-2 border-transparent px-[0.15em] py-[0.45em] text-[0.88rem] text-muted-foreground hover:bg-transparent hover:text-foreground aria-selected:border-ring aria-selected:text-foreground dark:hover:bg-transparent"
            onclick={() => selectProfile(p.id)}
          >
            {p.label}
            {#if p.api_key.trim()}<span class="chip-dot"></span>{/if}
          </Button>
        {/each}
        <!-- 模板平铺(2026-08-11 冒烟反馈:弹出菜单会被容器裁切):幽灵芯片直接
             排在档案 tab 之后,点即新建,tab 条自身 flex-wrap 窄窗换行,无遮挡面。 -->
        {#each REFINE_PRESETS as p (p.label)}
          <Button variant="outline" size="xs" class="self-center rounded-full border-dashed border-input bg-transparent font-normal text-muted-foreground hover:text-foreground dark:bg-transparent" title={t("ai.res.add")} onclick={() => addProfile(p)}>
            + {p.labelKey ? t(p.labelKey) : p.label}
          </Button>
        {/each}
        <Button
          variant="outline" size="xs" class="self-center rounded-full border-dashed border-input bg-transparent font-normal text-muted-foreground hover:text-foreground dark:bg-transparent"
          title={t("ai.res.add")}
          onclick={() => addProfile({ label: t("ai.aing.tab.custom"), base: "", model: "" })}
        >
          + {t("ai.aing.tab.custom")}
        </Button>
      </div>
      {#if selectedProfile}
        <div class="row">
          <div class="row-info">
            <span class="row-label">{t("ai.res.name")}</span>
            <span class="row-desc">{t("ai.res.nameDesc")}</span>
          </div>
          <EditableField value={profLabel} onSave={(v) => { profLabel = v; return saveProfile(); }} />
        </div>
        <div class="row">
          <div class="row-info">
            <span class="row-label">{t("ai.aing.baseUrl.label")}</span>
            <span class="row-desc">{t("ai.aing.baseUrl.desc")}</span>
          </div>
          <EditableField
            wide
            value={refineBaseUrl}
            placeholder="https://api.deepseek.com/v1"
            onEditStart={() => (llmTest = null)}
            onSave={(v) => { refineBaseUrl = v; return saveProfile(); }}
          />
        </div>
        <div class="row">
          <div class="row-info">
            <span class="row-label">{activePreset?.modelLabel ? t(activePreset.modelLabel) : t("ai.aing.model.label")}</span>
            <span class="row-desc">{activePreset?.modelDesc ? t(activePreset.modelDesc) : t("ai.aing.model.desc")}</span>
          </div>
          <EditableField
            value={refineModel}
            placeholder={activePreset?.modelPlaceholder ?? "deepseek-chat"}
            onEditStart={() => (llmTest = null)}
            onSave={(v) => { refineModel = v; return saveProfile(); }}
          />
        </div>
        <div class="row">
          <div class="row-info">
            <span class="row-label">API Key</span>
            <span class="row-desc">{t("ai.aing.apiKey.desc")}</span>
          </div>
          <EditableField
            wide
            masked
            value={refineKey}
            placeholder="sk-..."
            onEditStart={() => (llmTest = null)}
            onSave={(v) => { refineKey = v; return saveProfile(); }}
          />
        </div>
        <div class="row">
          <div class="row-info">
            <span class="row-label">{t("ai.aing.testConn.label")}</span>
            <span class="row-desc">{t("ai.aing.testConn.desc")}</span>
          </div>
          <div class="row-actions">
            {#if confirmDeleteProfile}
              <Button variant="destructive" size="sm" onclick={deleteProfile}>{t("ai.res.confirmDelete")}</Button>
              <Button variant="outline" size="sm" onclick={() => (confirmDeleteProfile = false)}>{t("settings.cancel")}</Button>
            {:else}
              <Button variant="destructive" size="sm" onclick={() => (confirmDeleteProfile = true)}>{t("ai.action.remove")}</Button>
            {/if}
            <Button variant="outline" size="sm" onclick={runLlmTest} disabled={llmTesting || llmMissing}>
              {llmTesting ? t("ai.aing.testing") : t("ai.aing.test")}
            </Button>
          </div>
        </div>
        {#if llmTest}
          <p class="test-result" class:ok={llmTest.ok} class:err={!llmTest.ok}>
            {llmTest.ok ? t("ai.aing.testOk", { msg: llmTest.msg }) : t("ai.aing.testFail", { msg: llmTest.msg })}
          </p>
        {/if}
      {:else}
        <p class="config-hint">{t("ai.res.empty")}</p>
      {/if}
    </div>
  </section>

  <!-- —— AI 助手接入(MCP) —— -->
  <section id="assistant-connect" class="anchor-section" class:guide-target={guideActive && guideStep === 1}>
    <h2 class="section-title">{t("ai.mcp.sectionTitle")}</h2>
    <div class="rows">
      {#if mcpError}
        <div class="banner warn">{mcpError}</div>
      {/if}
      <!-- 智能体 tab(与在线模型同构,2026-08-11 冒烟反馈):每家一页,探测/模型/
           CLI 路径/测试/MCP 注册/技能全在本家面板;绿点 = 已注册。可作 Aing 执行体
           的五家(Claude Code/Codex/Gemini/Cursor/Pi)额外露出模型与路径配置。 -->
      <div class="provider-tabs" role="tablist">
        {#each mcpAgents as a (a.key)}
          <Button
            variant="ghost"
            role="tab"
            aria-selected={selectedAgentKey === a.key}
            class="-mb-px h-auto gap-[0.4em] rounded-none border-0 border-b-2 border-transparent px-[0.15em] py-[0.45em] text-[0.88rem] text-muted-foreground hover:bg-transparent hover:text-foreground aria-selected:border-ring aria-selected:text-foreground dark:hover:bg-transparent"
            onclick={() => selectAgentTab(a.key)}
          >
            {a.name}
            {#if a.registered}<span class="chip-dot"></span>{/if}
          </Button>
        {/each}
      </div>
      {#if currentAgent}
        <div class="row">
          <div class="row-info">
            <span class="row-label">{t("ai.mcp.statusLabel")}</span>
            <span class="row-desc">
              {#if !currentAgent.installed && !currentAgent.registered}{t("ai.mcp.status.notInstalled")}
              {:else if currentAgent.stale}{t("ai.mcp.status.stale")}
              {:else if currentAgent.registered}{t("ai.mcp.status.registered")}
              {:else}{t("ai.mcp.status.unregistered")}{/if}
              {#if EXEC_KIND[currentAgent.key]}
                ·
                {#if refineAgentBin.trim()}{t("ai.aing.agent.usingPath", { path: shortPath(refineAgentBin) })}
                {:else if agentProbe[refineAgent]}{t("ai.aing.agent.found", { path: shortPath(agentProbe[refineAgent] ?? "") })}
                {:else if refineAgent in agentProbe}<span class="desc-warn">{t("ai.aing.agent.notFound")}</span>
                {:else}{t("ai.aing.agent.detecting")}{/if}
              {/if}
            </span>
          </div>
          {#if currentAgent.installed || currentAgent.registered}
            <Button variant="outline" size="sm" disabled={mcpBusy === currentAgent.key} onclick={() => currentAgent && mcpToggleRegister(currentAgent)}>
              {currentAgent.registered ? t("ai.action.remove") : t("ai.mcp.register")}
            </Button>
          {/if}
        </div>
        {#if EXEC_KIND[currentAgent.key]}
          <div class="row">
            <div class="row-info">
              <span class="row-label">{t("ai.aing.model.label")}</span>
              <span class="row-desc">{t("ai.aing.model.defaultDesc", { label: selectedAgentOption.label })}</span>
            </div>
            <EditableField
              value={refineAgentModel}
              placeholder={t(selectedAgentOption.modelHint)}
              onEditStart={() => (agentTest = null)}
              onSave={(v) => { refineAgentModel = v; return saveRefineAgent(); }}
            />
          </div>
          <div class="row">
            <div class="row-info">
              <span class="row-label">{t("ai.aing.cliPath.label")}</span>
              <span class="row-desc">{t("ai.aing.cliPath.desc")}</span>
            </div>
            <EditableField
              wide
              value={refineAgentBin}
              placeholder={t("ai.aing.cliPath.placeholder")}
              onEditStart={() => (agentTest = null)}
              onSave={(v) => { refineAgentBin = v; return saveRefineAgent(); }}
            />
          </div>
          <div class="row">
            <div class="row-info">
              <span class="row-label">{t("ai.aing.testRun.label")}</span>
              <span class="row-desc">{t("ai.aing.testRun.desc")}</span>
            </div>
            <Button variant="outline" size="sm" onclick={runAgentTest} disabled={agentTesting || agentMissing}>
              {agentTesting ? t("ai.aing.testing") : t("ai.aing.test")}
            </Button>
          </div>
          {#if agentTest}
            <p class="test-result" class:ok={agentTest.ok} class:err={!agentTest.ok}>
              {agentTest.ok ? t("ai.aing.testOk", { msg: agentTest.msg }) : t("ai.aing.testFail", { msg: agentTest.msg })}
            </p>
          {/if}
        {/if}
        {#if currentAgent.key === "claude-code"}
          <div class="row">
            <div class="row-info">
              <span class="row-label-line">
                <span class="row-label">{t("ai.mcp.skill.label")}</span>
                {#if skillState === "current"}<Badge variant="outline" class={pillClass}>{t("ai.mcp.skill.current")}</Badge>
                {:else if skillState === "stale"}<Badge variant="outline" class={pillWarnClass}>{t("ai.mcp.skill.stale")}</Badge>
                {:else if skillState === "unmanaged"}<Badge variant="outline" class={pillClass}>{t("ai.mcp.skill.unmanaged")}</Badge>
                {/if}
              </span>
              <span class="row-desc">
                {#if skillState === "current"}{t("ai.mcp.skill.currentDesc")}
                {:else if skillState === "stale"}{t("ai.mcp.skill.staleDesc")}
                {:else if skillState === "unmanaged"}{t("ai.mcp.skill.unmanagedDesc")}
                {:else}{t("ai.mcp.skill.installDesc")}
                {/if}
              </span>
            </div>
            {#if skillState !== null}
              <div class="row-actions">
                <Button variant="outline" size="sm" disabled={skillEditBusy || skillBusy} onclick={() => (skillEditOpen ? (skillEditOpen = false) : openSkillEdit())}>
                  {t("ai.mcp.skill.viewEdit")}
                </Button>
                {#if skillState !== "unmanaged"}
                  <!-- 忙时禁用而非消失(原可见性语义);加 skillEditBusy 与编辑卡操作互斥,防竞态 -->
                  <Button variant="outline" size="sm" disabled={skillBusy || skillEditBusy} onclick={toggleSkill}>
                    {skillState === "not_installed" ? t("ai.action.install") : t("ai.action.remove")}
                  </Button>
                {/if}
              </div>
            {/if}
          </div>
          {#if skillEditOpen}
            <div class="config">
              <Textarea
                class="field-sizing-fixed mb-2 font-mono h-[360px] resize-y rounded-sm bg-muted text-[0.8rem] leading-normal"
                bind:value={skillContent}
                spellcheck="false"
                disabled={skillEditBusy}
              />
              <div class="skill-edit-actions">
                <div class="skill-edit-buttons">
                  <!-- 保存/恢复默认加 skillBusy:与行上「安装/移除」互斥,防止卸载进行中把旧内容写回 -->
                  <Button variant="outline" size="sm" disabled={skillEditBusy || skillBusy} onclick={saveSkillEdit}>{t("ai.action.save")}</Button>
                  <Button variant="outline" size="sm" disabled={skillEditBusy || skillBusy} onclick={restoreSkillDefault}>{t("ai.mcp.skill.restore")}</Button>
                  <Button variant="outline" size="sm" disabled={skillEditBusy} onclick={() => (skillEditOpen = false)}>{t("ai.action.collapse")}</Button>
                </div>
                <p class="config-hint">{t("ai.mcp.skill.savedHint")}</p>
              </div>
            </div>
          {/if}
        {/if}
      {:else}
        <p class="config-hint">{t("ai.aing.agent.detecting")}</p>
      {/if}
      <label class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.mcp.allowControl.label")}</span>
          <span class="row-desc">{t("ai.mcp.allowControl.desc")}</span>
        </div>
        <Switch class="flex-none" bind:checked={mcpAllowControl} disabled={!settings} onCheckedChange={saveMcpAllowControl} />
      </label>
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.mcp.manual.label")}</span>
          <span class="row-desc">{t("ai.mcp.manual.desc")}</span>
        </div>
        <Button variant="outline" size="sm" onclick={() => (mcpSnippetOpen = !mcpSnippetOpen)}>
          {mcpSnippetOpen ? t("ai.action.collapse") : t("ai.action.view")}
        </Button>
      </div>
      {#if mcpSnippetOpen}
        <div class="config">
          <pre class="snippet">{mcpSnippet}</pre>
          <Button variant="outline" size="sm" class="self-start" onclick={copyMcpSnippet}>{t("ai.action.copy")}</Button>
        </div>
      {/if}
      {#if mcpHealed > 0}
        <p class="config-hint">{t("ai.mcp.healed", { n: mcpHealed })}</p>
      {/if}
      <p class="config-hint">
        {t("ai.mcp.privacyNote")}
        <Button variant="link" size="xs" class="h-auto px-[0.3em] text-[0.85rem] font-normal text-ring" onclick={openMcpReadme}>{t("ai.mcp.readme")}</Button>
      </p>
    </div>
  </section>

  <!-- —— Agent 能调用什么(MCP 工具 + CLI 命令清单,与后端 catalog 同源,纯只读展示) —— -->
  <section id="agent-capabilities" class="anchor-section" class:guide-target={guideActive && guideStep === 2}>
    <h2 class="section-title">{t("ai.cap.sectionTitle")}</h2>
    <div class="rows">
      {#if capError}
        <div class="banner warn">{capError}</div>
      {/if}
      {#if capabilities}
        <div class="group-title">{t("ai.cap.tools")}</div>
        <!-- 2026-08-11 用户拍板去掉 gate 徽章(「需应用运行/已允许控制」这类状态标签
             对用户是噪声):正常状态零标注;唯一值得说的是「控制类工具因上方开关关闭
             而不可用」——用整行置灰 + 描述后缀一句话指路,开关一开即恢复常态。 -->
        {#each capabilities.tools as tool (tool.name)}
          {@const controlLocked = tool.gate === "control" && !mcpAllowControl}
          <div class="row" class:dimmed={controlLocked}>
            <div class="row-info">
              <span class="row-label mono">{tool.name}</span>
              <span class="row-desc">
                {tool.desc}
                {#if controlLocked}{t("ai.cap.controlLockedHint")}{/if}
              </span>
            </div>
          </div>
        {/each}
        <div class="group-title">{t("ai.cap.cli")}</div>
        {#each capabilities.cli as c (c.cmd)}
          <div class="row">
            <div class="row-info">
              <span class="row-label mono">{c.cmd}</span>
              <span class="row-desc">{c.desc}</span>
            </div>
          </div>
        {/each}
      {/if}
    </div>
  </section>

  <!-- —— AI 调用日志:入口行,浏览/导出/打开目录在独立页 /ai/logs —— -->
  <section>
    <h2 class="section-title">{t("ai.relations.sectionTitle")}</h2>
    <div class="rows">
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.exec.label")}</span>
          <span class="row-desc">{t("ai.exec.relationsDesc")}</span>
        </div>
        <Select.Root
          type="single"
          value={relationsExecutor || EXEC_NONE}
          onValueChange={(v) => setRelationsExecutor(v === EXEC_NONE ? "" : v)}
        >
          <Select.Trigger class="max-w-64 flex-none" aria-label={t("ai.exec.label")}>
            <span class="truncate">{executorText(relationsExecutor, true, t("ai.exec.follow"))}</span>
          </Select.Trigger>
          <Select.Content>
            <Select.Item value={EXEC_NONE}>{t("ai.exec.follow")}</Select.Item>
            {@render executorOptions(true)}
          </Select.Content>
        </Select.Root>
      </div>
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.relations.label")}</span>
          <span class="row-desc">{t("ai.relations.desc")}</span>
        </div>
        <Button variant="outline" size="sm" onclick={() => (backfillOpen = true)}>{t("ai.relations.analyze")}</Button>
      </div>
    </div>
  </section>

  <!-- AI 梳理:整理方式(skill)管理入口,编辑页在 /ai/skills。 -->
  <section>
    <h2 class="section-title">{t("summarize.entry.sectionTitle")}</h2>
    <div class="rows">
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("summarize.entry.label")}</span>
          <span class="row-desc">{t("summarize.entry.desc")}</span>
        </div>
        <Button variant="outline" size="sm" onclick={() => goto("/ai/skills")}>{t("summarize.entry.open")}</Button>
      </div>
    </div>
  </section>

  <section>
    <h2 class="section-title">{t("ai.logs.sectionTitle")}</h2>
    <div class="rows">
      <div class="row">
        <div class="row-info">
          <span class="row-label">{t("ai.logs.entry.label")}</span>
          <span class="row-desc">
            {t("ai.logs.entry.desc")}{aiLogsTotal > 0 ? t("ai.logs.entry.count", { n: aiLogsTotal }) : ""}
          </span>
        </div>
        <Button variant="outline" size="sm" onclick={() => goto("/ai/logs")}>{t("ai.action.view")}</Button>
      </div>
    </div>
  </section>
</div>

<RelationBackfillDialog open={backfillOpen} onClose={() => (backfillOpen = false)} />

{#if guideActive && currentGuide}
  <aside
    class="guide-coach"
    class:placed-right={guidePlacement === "right"}
    class:placed-below={guidePlacement === "below"}
    style={guidePosition}
    aria-live="polite"
  >
    <div>
      <span class="guide-eyebrow">{t(currentGuide.eyebrow)}</span>
      <strong>{t(currentGuide.title)}</strong>
      <p>{t(currentGuide.body)}</p>
    </div>
    <div class="guide-actions">
      <Button variant="link" size="xs" class="h-auto px-0 text-[0.78rem] font-normal text-ring" onclick={() => completeGuide(false)}>{t("ai.guide.skip")}</Button>
      {#if guideStep === GUIDE_STEPS.length - 1}
        <Button variant="outline" size="sm" onclick={() => completeGuide(true)}>{t("ai.guide.hooksNext")}</Button>
        <Button size="sm" class="rounded-full px-4 shadow-[var(--shadow-btn)]" onclick={nextGuideStep}>{t("ai.guide.done")}</Button>
      {:else}
        <Button size="sm" class="rounded-full px-4 shadow-[var(--shadow-btn)]" onclick={nextGuideStep}>{t("ai.guide.next")}</Button>
      {/if}
    </div>
  </aside>
{/if}

<style>
  .page { padding: 0 1.5rem 2rem; }
  .topbar { position: sticky; top: 0; background: var(--canvas); padding: 1.1rem 0 0.6rem; }
  h1 { font-size: 1.15rem; font-weight: 600; margin: 0; }

  section {
    margin-top: 1.3rem;
  }
  .anchor-section { scroll-margin-top: 1rem; }
  .guide-target {
    position: relative;
    z-index: 21;
    border-radius: var(--radius-xl);
    outline: 2px solid var(--accent);
    outline-offset: 7px;
  }
  .guide-target::after {
    content: "";
    position: absolute;
    inset: -9px;
    z-index: -1;
    border-radius: var(--radius-xl);
    background: var(--accent-tint);
    pointer-events: none;
  }
  .guide-coach {
    position: fixed;
    z-index: 30;
    padding: 0.9rem 1rem 0.8rem;
    border: 1px solid var(--hairline-strong);
    border-radius: var(--radius-xl);
    background: var(--canvas);
    box-shadow: var(--shadow-popover);
  }
  .guide-coach::before,
  .guide-coach::after {
    content: "";
    position: absolute;
    width: 0;
    height: 0;
    border-style: solid;
  }
  .guide-coach.placed-right::before {
    left: -9px; top: 24px;
    border-width: 8px 9px 8px 0;
    border-color: transparent var(--hairline-strong) transparent transparent;
  }
  .guide-coach.placed-right::after {
    left: -7px; top: 25px;
    border-width: 7px 8px 7px 0;
    border-color: transparent var(--canvas) transparent transparent;
  }
  .guide-coach.placed-below::before {
    left: 24px; top: -9px;
    border-width: 0 8px 9px;
    border-color: transparent transparent var(--hairline-strong);
  }
  .guide-coach.placed-below::after {
    left: 25px; top: -7px;
    border-width: 0 7px 8px;
    border-color: transparent transparent var(--canvas);
  }
  .guide-coach strong { display: block; margin-top: 0.12rem; font-size: 0.92rem; }
  .guide-coach p { margin: 0.25rem 0 0; color: var(--ink-secondary); font-size: 0.8rem; line-height: 1.5; }
  .guide-eyebrow { color: var(--accent); font-size: 0.72rem; }
  .guide-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 0.65rem;
    margin-top: 0.75rem;
  }
  .quickstart {
    background: var(--surface);
    border-radius: var(--radius-lg);
    overflow: hidden;
    margin-top: 0.75rem;
  }
  .quickstart-heading {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 1rem;
    padding: 1rem;
    border-bottom: 1px solid var(--hairline);
  }
  .quickstart-heading h2 { margin: 0; font-size: 1rem; font-weight: 600; }
  .quickstart-heading p {
    margin: 0.25rem 0 0;
    max-width: 37rem;
    color: var(--ink-secondary);
    font-size: 0.82rem;
    line-height: 1.5;
  }
  .local-badge {
    color: var(--success);
    font-size: 0.74rem;
  }
  .quickstart-heading-actions {
    flex: none;
    display: flex;
    align-items: center;
    gap: 0.7rem;
  }
  .quickstart-path {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
  }
  .quickstep {
    display: grid;
    grid-template-columns: 1.4rem 1fr;
    gap: 0.55rem;
    padding: 0.9rem 1rem;
    border-right: 1px solid var(--hairline);
  }
  .quickstep:last-child { border-right: none; }
  .quickstep-no {
    display: grid;
    place-items: center;
    width: 1.25rem;
    height: 1.25rem;
    border-radius: var(--radius-full);
    background: var(--primary);
    color: var(--on-primary);
    font-size: 0.68rem;
  }
  .quickstep strong { font-size: 0.86rem; font-weight: 600; }
  .quickstep p {
    margin: 0.25rem 0 0.4rem;
    color: var(--ink-secondary);
    font-size: 0.78rem;
    line-height: 1.5;
  }
  .quickstep .starter-prompt { color: var(--ink); }
  .quickstart-foot {
    margin: 0;
    padding: 0.65rem 1rem;
    border-top: 1px solid var(--hairline);
    color: var(--ink-faint);
    font-size: 0.78rem;
  }
  @media (max-width: 760px) {
    .quickstart-heading { display: block; }
    .quickstart-heading-actions { margin-top: 0.65rem; justify-content: space-between; }
    .quickstart-path { grid-template-columns: 1fr; }
    .quickstep { border-right: none; border-bottom: 1px solid var(--hairline); }
    .quickstep:last-child { border-bottom: none; }
    .guide-coach {
      max-width: calc(100vw - 1.5rem);
    }
  }
  /* 区块标题(settings 页 .section-title 同款):卡片上方的次级标题,只用于新增的
     「Agent 能调用什么」区块——既有区块靠位置隐含上下文,不追加改动。 */
  .section-title {
    font-size: 0.82rem;
    font-weight: 500;
    color: var(--ink-secondary);
    margin: 0 0 0.45rem;
  }
  /* 卡片内的分组小标题(MCP 工具 / CLI 命令):不是 .row,不参与 hairline 分隔逻辑。 */
  .group-title {
    padding: 0.6rem 1rem 0.2rem;
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--ink-faint);
  }
  /* 设置行卡片(macOS 系统设置式):surface 底承载各行,行间 hairline 分隔,
     左标题+一行说明、右侧控件;label 行整行可点切换开关 */
  .rows {
    background: var(--surface);
    border-radius: var(--radius-lg);
    overflow: hidden;
  }
  .row {
    display: flex;
    align-items: center;
    /* 默认窗宽(800,内容区 ~500px)下右侧控件簇可能放不下:允许换行,
       控件整体落到下一行(margin-left:auto 保持右对齐),绝不把左侧说明列
       压成竖排单字。 */
    flex-wrap: wrap;
    gap: 0.5rem 0.9rem;
    padding: 0.55rem 1rem;
    border-bottom: 1px solid var(--hairline);
  }
  .rows > :last-child,
  .rows .row:last-child {
    border-bottom: none;
  }
  label.row {
    cursor: pointer;
  }
  .row-info {
    flex: 1;
    /* 保底宽:窄窗时宁可让右侧控件换行,也不许说明列被压扁 */
    min-width: 11rem;
    display: flex;
    flex-direction: column;
    gap: 0.1rem;
  }
  .row-label {
    font-size: 0.92rem;
    color: var(--ink);
  }
  .row-desc {
    font-size: 0.8rem;
    color: var(--ink-secondary);
    line-height: 1.4;
  }
  /* 行标题 + 状态徽章同一行(技能行的四态徽章用) */
  .row-label-line {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }
  /* 等宽:工具名/CLI 命令/技能正文,与其余说明文字区分 */
  .mono {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  }
  /* 多按钮并排的行尾控件(技能行:查看/编辑 + 安装/移除) */
  .row-actions {
    display: flex;
    flex: none;
    gap: 0.4rem;
  }
  /* 控制类工具在「允许控制」关闭时整行置灰:状态用视觉表达,不用术语徽章。 */
  .row.dimmed {
    opacity: 0.45;
  }
  /* banner:错误用 danger 色系,提示用 warning 色系 */
  .banner {
    background: var(--danger-tint);
    border: 1px solid var(--danger-line);
    color: var(--danger-ink);
    border-radius: var(--radius-lg);
    padding: 0.6rem 0.8rem;
    margin: 0.5rem 0 1rem;
    font-size: 0.9rem;
  }
  .banner.warn {
    background: var(--warning-tint);
    border-color: var(--warning-line);
    color: var(--warning-ink);
    margin: 0.6rem 0 0;
  }
  /* 卡片内嵌面板(skill 查看/编辑卡、手动配置折叠卡用) */
  .config {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    padding: 0.8rem 1rem 0.9rem;
  }
  /* 服务商 tab 条:横贯配置区,底部 hairline,选中页 accent 下划线——
     「下方表单属于哪家」一目了然;各页草稿独立,切换不丢。 */
  .provider-tabs {
    display: flex;
    align-items: stretch;
    gap: 1.15rem;
    border-bottom: 1px solid var(--hairline-strong);
    flex-wrap: wrap;
  }
  /* 已存密钥标记:小绿点 */
  .chip-dot {
    width: 6px;
    height: 6px;
    border-radius: var(--radius-full);
    background: var(--success, var(--accent));
    flex: none;
  }
  /* 资源区行尾的按钮组(删除+测试并排) */
  .row-actions {
    display: flex;
    gap: 0.45rem;
    margin-left: auto;
  }
  .config-hint {
    font-size: 0.8rem;
    color: var(--ink-faint);
    margin: 0;
  }
  .test-result { font-size: 0.85rem; margin: 0.4rem 0 0.2rem; }
  .test-result.ok { color: var(--success, var(--ink-secondary)); }
  .test-result.err { color: var(--danger-ink); }
  .desc-warn {
    color: var(--warning-ink);
  }
  .snippet {
    margin: 0 0 0.5rem;
    padding: 0.6rem 0.8rem;
    background: var(--surface-soft);
    border-radius: var(--radius-sm);
    font-size: 0.8rem;
    overflow-x: auto;
    user-select: text;
  }
  .skill-edit-actions {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }
  .skill-edit-buttons {
    display: flex;
    gap: 0.4rem;
    flex-wrap: wrap;
  }
</style>
