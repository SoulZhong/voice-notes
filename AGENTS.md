# voice-notes 协作约定(人和 Agent 都适用)

## 隐私红线:真实人名、单位名不得进仓库

本仓库是**公开**仓库。开发时接触到的真实会议数据(声纹库里的人名、与会人、邮箱、
公司名、笔记正文)一律不得出现在任何会被推送的地方,包括:

- 代码、注释、测试数据、文档、发布说明
- 提交说明、PR / issue 的标题、正文和评论

具体做法:

- 测试数据用占位名:张三、李四、王五、Alice、`a@example.com`、「示例科技」。
- 事故复盘、排查结论用人物编号或泛称:「P11 档案」「某同事」「某外部访客」「用户本人」,
  不写名字、不写所属单位。
- 需要拼音/邮箱样例时自己造(`zhangsan@example.com`),不要照抄真实前缀。
- 用户截图、MCP 工具(`list_speakers` / `get_note` 等)和本机记忆里读到的名字只用于排查,
  写进仓库前先替换。

## 提交前检查

仓库带一个提交前检查,用**只存在本机**的名单扫描暂存内容和提交说明(名单不入库):

```bash
git config core.hooksPath .githooks                 # 每个克隆做一次(npm install 会自动设置)
python3 scripts/check_private_names.py --refresh    # 从本机声纹库生成/更新名单
python3 scripts/check_private_names.py --all        # 手动全量自查
```

声纹库加了新人之后重跑一次 `--refresh`。不要用 `--no-verify` 绕过;确属误报,在名单里加一行 `!词` 豁免。

## 提交署名

提交信息、PR 描述、Release 说明不加 `Co-Authored-By` 尾注,也不加「Generated with …」之类的署名。
