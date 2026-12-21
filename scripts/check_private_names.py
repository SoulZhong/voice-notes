#!/usr/bin/env python3
"""提交前检查:真实人名/单位名不得进仓库(本仓库公开)。

名单只存在本机(默认 ~/.config/voice-notes-dev/private-names.txt,一行一个;
`!词` 表示豁免该词),绝不入库。用法:

  check_private_names.py --refresh        从本机声纹库重建名单(保留手工追加与豁免)
  check_private_names.py --staged         查暂存区新增行(pre-commit)
  check_private_names.py --message FILE   查提交说明(commit-msg)
  check_private_names.py --all            查全部已跟踪文件
"""
import json, os, re, subprocess, sys
from pathlib import Path

LIST = Path(os.environ.get("VOICE_NOTES_PRIVATE_NAMES", "~/.config/voice-notes-dev/private-names.txt")).expanduser()
MANUAL = "# ---- 以下为手工追加(--refresh 不会动) ----"
# 备注里常见的角色/泛称,不是名字,拆出来会满仓库误报
GENERIC = re.compile(r"^(方案|法务|技术总监|总经理|董事长|.*候选.*|外部.*|内部.*)$")
CLI = ["voice-notes", "/Applications/voice-notes.app/Contents/MacOS/voice-notes"]


def refresh():
    data = None
    for exe in CLI:
        try:
            out = subprocess.run([exe, "speakers", "list", "--json"], capture_output=True, text=True, timeout=30)
            if out.returncode == 0:
                data = json.loads(out.stdout)
                break
        except (OSError, ValueError, subprocess.TimeoutExpired):
            continue
    if data is None:
        sys.exit("读不到声纹库:确认 voice-notes 已安装(需要 `voice-notes speakers list --json`)")
    people = data.get("speakers", data) if isinstance(data, dict) else data
    names = set()
    for p in people:
        for part in re.split(r"[-—·\s/()()]+", p.get("name") or ""):
            if len(part) >= 2 and not GENERIC.match(part):
                names.add(part)
    manual = []
    if LIST.exists():
        lines = LIST.read_text(encoding="utf-8").splitlines()
        if MANUAL in lines:
            manual = lines[lines.index(MANUAL) + 1 :]
    LIST.parent.mkdir(parents=True, exist_ok=True)
    LIST.write_text("\n".join(sorted(names) + [MANUAL] + manual) + "\n", encoding="utf-8")
    os.chmod(LIST, 0o600)
    print(f"已写入 {len(names)} 个词 → {LIST}")


def load():
    if not LIST.exists():
        print(f"[隐私检查] 本机没有名单({LIST}),已跳过。先跑: python3 scripts/check_private_names.py --refresh", file=sys.stderr)
        sys.exit(0)
    words, allow = set(), set()
    for line in LIST.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        (allow if line.startswith("!") else words).add(line.lstrip("!"))
    words -= allow
    if not words:
        sys.exit(0)
    return re.compile("|".join(re.escape(w) for w in sorted(words, key=len, reverse=True)), re.I)


def report(hits):
    if not hits:
        return 0
    print("[隐私检查] 发现真实人名/单位名,本仓库公开,不能提交:", file=sys.stderr)
    for where, n in hits[:30]:
        print(f"  {where}  ×{n}", file=sys.stderr)
    print("改成「张三/李四」这类占位名或「某同事」「用户本人」;确属误报就在名单里加一行 `!词`。", file=sys.stderr)
    return 1


def main():
    arg = sys.argv[1] if len(sys.argv) > 1 else "--staged"
    if arg == "--refresh":
        return refresh()
    rx = load()
    hits = []
    if arg == "--message":
        text = Path(sys.argv[2]).read_text(encoding="utf-8", errors="ignore")
        n = len(rx.findall("\n".join(l for l in text.splitlines() if not l.startswith("#"))))
        if n:
            hits.append(("提交说明", n))
    elif arg == "--all":
        files = subprocess.run(["git", "ls-files", "-z"], capture_output=True).stdout.decode().split("\0")
        for f in filter(None, files):
            try:
                raw = Path(f).read_bytes()
            except OSError:
                continue
            if b"\0" in raw[:8000]:
                continue
            n = len(rx.findall(raw.decode("utf-8", "ignore")))
            if n:
                hits.append((f, n))
    else:
        diff = subprocess.run(["git", "diff", "--cached", "-U0", "--no-color"], capture_output=True).stdout.decode("utf-8", "ignore")
        cur, count = None, {}
        for line in diff.splitlines():
            if line.startswith("+++ "):
                cur = line[6:] if line.startswith("+++ b/") else None
            elif cur and line.startswith("+") and rx.search(line):
                count[cur] = count.get(cur, 0) + len(rx.findall(line))
        hits = sorted(count.items())
        # 文件名本身也查
        names = subprocess.run(["git", "diff", "--cached", "--name-only"], capture_output=True, text=True).stdout
        if rx.search(names):
            hits.append(("(文件路径)", len(rx.findall(names))))
    sys.exit(report(hits))


if __name__ == "__main__":
    main()
