# SPECUS 服务端 Hindsight 接入

本分支交付 M1 与 M2 的第一条可运行路径。默认关闭，无需修改生产库。Coordinator 通过当前委派、任务权限与批准副本建立只在该范围内生效的候选排序。Runner 不持有外部服务密钥。当前工作状态、Git 技能、正式依据、采纳、纠正、交付与撤权判定继续由 SPECUS 负责。

## 如何验证

在仓库根目录使用项目的 Rust 工具链执行以下命令。测试使用独立临时目录、合成资料和本机环回 HTTP 对端，不需要 Hindsight 账号。

```powershell
cargo test --locked --offline -p coordinator -p runner --bin coordinator --bin runner -- hindsight knowledge_
```

[服务端用例](crates/coordinator/fixtures/hindsight.rs)覆盖潮汐观测站这个新目标的文件和经验、异步受理、未确认写入、重复撤回、旧版回放、来源缺失和主体变化。[Runner 用例](crates/runner/src/knowledge_agent.rs)检查外部引用与本地文件匹配、改版和撤权。协议对端不能证明真实引擎准确率、真实用户隔离或成本收益。

## 两条索引路径

| 路径 | 适用范围 | 同步与撤回 |
|---|---|---|
| 指定副本 | 已批准的 UTF-8 文件和明确复核事实，按提交、路径与摘要核验 | 首次匹配请求在后台触发，后续请求对账，使用本页下方的专用撤回命令 |
| 项目索引 | 单个已授权空间、项目和主体的指定来源名称与说明摘要，以及可读的历史复核事实 | 服务端后台对账，按知识和经验分别设置策略，权限变化后重新计算可用范围 |

### 项目索引

Coordinator 启动时检查可执行文件旁的 `project-index.path`。内容为服务端专用绝对目录，目录内使用 `scope.json`、服务账号保护的 `token.dpapi`、独立同步状态和 `health.json`。禁止将这些文件放进版本库、分发包或交给 Runner。目录没有配置时不启用该路径。部署时显式指定 `endpoint`、`workspace`、`project`、`subject`、独占的 `prefix`、允许建立摘要索引的 `sources`，以及 `knowledge_mode` 和 `memory_mode`。前缀至少 16 个 ASCII 字母、数字或连字符。优先 HTTPS。此路径兼容单独明确指定的私网 IPv4 HTTP 验证端点，要求 `private_http_origin` 与完整源地址相同。HTTP 没有传输加密。

每个领域的 `native` 停用该域的外部读写并保留既有库，`shadow` 同步但不参与线上排序，`rank` 允许符合授权的候选参与排序，`withdraw` 用于核对及撤回该映射所管文档。部署时明确指定模式。知识资产页面中的已同步数量描述索引状态，项目摘要不能替代文件正文证据。

项目查询只通过已有的 `specus_memory` 工具。关闭记忆、有历史截止点、缺少读取权限时，当前项目索引不会参与查询。当前任务排除后，按域逐项核对文档授权。检索后若可用集合或快照变化，丢弃迟到的候选。归纳结果须有完整可见的来源组。查询记录只包含当前可见的候选 ID，实际读取、采用、纠正及执行改变需逐项查证。配置了指定副本策略时，记忆查询只选择该策略，防止同一请求重复外查或回落到更宽的项目索引。

### 指定副本的部署约定

1. 在 Coordinator 主机设置绝对路径 `SPECUS_HINDSIGHT_HOME`，目录置于代码、发布包、Runner 和测试沙盒之外，并将读写权限定给管理人员和服务身份。目录需跨版本保留。没有该配置时沿用原生路径。
2. 在已允许处理对应资料的租户中，分别准备独占的空 Knowledge Bank 和 Memory Bank。按空间、项目、委托人、用途、授权代次拆分。禁用记忆图检索。服务身份需限定到受管资源。服务端使用 HTTPS，明文 HTTP 只允许本机环回。远端明文验证实例不能直接用于业务配置。
3. 在目录内放置 `token` 文件和 `policy.json`。副本进入 `content/<sha256>`，文件名为原始 UTF-8 字节的 SHA-256 小写十六进制，单份不超过 256 KiB。每个副本须有相应复制、外部存储、建索引和模型处理依据。禁止放入凭据、私聊原文和仅允许回源的资料。当前由受控的服务端准备已核准副本，暂未接入目录自动生产。Runner 不上传正文。
4. 先用 `shadow` 校验，满足本领域验收标准后才考虑改为 `rank`。两者都会访问外部服务，前者保留原生排序。两者均只用已配置且在查询中命中的词组成检索词，最多 8 个。没有匹配时不外发。查询词表约束外发内容，不限制用户自然语言或原生检索。
5. 下例仅说明结构，无可用密钥。示意值必须替换为实际授权范围和来源版本。每个领域、空间、项目、主体同时至多一个活动映射。知识的 `id` 为平台来源编号字符串，`revision` 为锁定的 Git 提交，`path` 为同版相对路径，`index_revision` 为当前索引修订。经验的 `id`、`revision` 分别取自授权记忆引用的同名字段，摘要对应复核检查 `fact` 的原始字符串字节。主体是任务委托人。

```json
{
  "endpoint": "https://hindsight.example.invalid",
  "grants": [
    {
      "bank": "files-demo-1", "epoch": 1, "domain": "knowledge",
      "workspace": "ws", "project": "p", "subject": "actor", "mode": "shadow",
      "allow_copy": true, "allow_external_storage": true, "allow_index": true, "allow_model": true,
      "query_terms": ["公开检索词"],
      "documents": [{"id": "90", "revision": "<commit>", "path": "docs/guide.md", "index_revision": 4, "sha256": "<sha256>"}]
    },
    {
      "bank": "memory-demo-1", "epoch": 1, "domain": "memory",
      "workspace": "ws", "project": "p", "subject": "actor", "mode": "shadow",
      "allow_copy": true, "allow_external_storage": true, "allow_index": true, "allow_model": true,
      "query_terms": ["公开检索词"],
      "documents": [{"id": "<reference>", "revision": "<evidence_digest>", "sha256": "<sha256>"}]
    }
  ]
}
```

## 指定副本的执行与排障

- 首次匹配的查询直接使用原生结果，后台按已核范围和摘要尝试写入。后续查询触发对账，最多并行 4 个范围，每个范围一个同步作业。服务端不持业务库锁等待 HTTP。
- 同目录 `receipts.sqlite` 保存映射、写入回执和查询摘要。写入前原子登记 `unknown`，受理后记录 `accepted` 和操作编号，能回读同摘要后标 `verified`。不确定的提交先按文档键查证，查无记录也不盲重发。文档键冲突停用该映射的外部结果。保留台账，避免删除回执后重复写入。
- `queries` 区分 `native_index_pending`、`native_fallback`、`queried`。一次查询最多等待远端 2.2 秒。影子模式可从排序记录检查原始位置和来源。原始回复、密钥和检索词不写入该表。查到候选、读取、采用、执行效果分别核验。
- 文件检索沿 `GET /v1/attempts/{id}/knowledge` 协商，再经 `POST /v1/attempts/{id}/knowledge/search` 取得引用。Runner 仅在当前授权挂载内按来源、提交、路径和摘要精确复核，保留本地搜索、读取和采用回执。旧节点继续原流程。经验沿 `POST /v1/runner-knowledge/memory`，仅 `query` 可增强，原生首位与纠正提示保留。聚合必须能完整回链，最多检查首批 100 条事实，无法证明的归纳不下发。
- 切回原生可移除活动授权或关闭处理许可。撤回时保留原映射和文档清单，将 `mode` 改为 `withdraw`，使用相同目录执行 `coordinator --hindsight-withdraw`。命令只处理标为撤回的映射，先记录本地停用，再核验并删除本映射已登记的文档，再次回读。未决操作、无回执却存在原件、摘要冲突均须对账，禁止据此删除整库。旧映射不会因恢复配置重新启用。新版本使用新库及新代次。受管源失权立即影响可见性，外部物理清理尚需执行上述步骤。该命令不删除上游日志、导出副本、备份或本地核准副本。

## 未完成的验收

项目索引已增加无查询时的周期对账，指定副本路径仍按需同步。分支尚需逐域核验迁移完整性、主机缓存清理和故障恢复。文件限有锁定提交的已挂载 Git 文本，知识检索限可追溯到委托人的活动 Worker，经验限现有项目记忆权限范围。后续按产品 §16、技术 §7～8 扩展 Master、独立文件检索与其他角色，补充 M3 纠正归纳和持续改进、M4 分域真实对照与切回。未验证前保留原生路径，禁止以协议测试推定生产可用或真实收益。
