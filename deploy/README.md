# 部署入口

- Windows 本地打包、执行机安装包及 8791 发布见 [Windows 本地发布](./windows-release/README.md)。Runner 与 Inspector 随同一候选出包，执行机安装包通过独立脚本生成。
- Linux 协调端和可选钉钉适配器沿用下方 Docker Compose 流程。

## 单机 Docker 部署

目标环境为 Linux Docker Engine 和 Compose v2。Compose 启动一个 Rust 协调服务。可选 `dingtalk` profile 增加同机 Node Stream 适配容器。两个服务均无宿主机端口映射。协调服务只加入内部 `control` 网络，钉钉适配器还通过 `stream-egress` 主动发起外部 Stream 连接。[Compose 网络说明](https://docs.docker.com/reference/compose-file/networks/)

### 配置和启动

在仓库根目录运行。将 `deploy/.env.example` 复制为本地 `deploy/.env`，限制文件访问权限，配置互不相同的入口和 Inspector 令牌，以及各 Runner 的节点绑定。启用钉钉时再配置其应用凭据和 [会话授权绑定](../adapters/dingtalk/README.md)。本地 `.env` 由 Git 和构建上下文排除。也可由有权的部署环境直接注入这些变量。`config --quiet` 仅检查配置，避免把展开的凭据输出到终端。

私有网络部署启用 `project-required`。给 `COORDINATOR_RUNNER_BINDINGS` 配置 JSON 数组，每项包含 `token_sha256`（64 位小写十六进制）、`runner_id`、非空 `projects` 和 `roles`。各节点 ID 和令牌摘要必须唯一，令牌摘要不得与其他服务或人工凭据重复。节点以 `RUNNER_ID` 使用同一节点 ID，从节点受权的秘密管理渠道读取该令牌原值并注入 `COORDINATOR_RUNNER_TOKEN`。绑定在协调服务启动时读取，变更后按部署流程重启。只在本机合成夹具模式下，协调服务接受全局 Runner 测试令牌。

```sh
docker compose --env-file deploy/.env -f deploy/compose.yaml config --quiet
docker compose --env-file deploy/.env -f deploy/compose.yaml up --build -d coordinator
docker compose --env-file deploy/.env -f deploy/compose.yaml exec coordinator curl -fsS http://127.0.0.1:8787/healthz
```

取得试点租户授权并注入凭据后，可另行启动钉钉适配器。保持 `DINGTALK_SEND_RECEIPT=0` 时，样例只发送处置所需的 Stream 回调 ACK。开启会话文本回执前先确认试点范围。

```sh
docker compose --env-file deploy/.env -f deploy/compose.yaml --profile dingtalk up --build -d
```

Compose 显式选择协调服务的 `private-network` 监听范围。钉钉适配器以精确 origin `http://coordinator:8787` 走内网，并继续携带入口令牌。直接运行 Node 进程时仍默认走回环地址。此部署面向受控同机网络，远程 Runner 和 MCP 的连接另行接入获授权的私网或 TLS 入口。

### 持久化与核验

私网运行时，Runner 根据配置的项目、角色和凭据摘要领取。绑定的可选 `expires_at` 使用 Unix 秒。启用 `COORDINATOR_RUNNER_ADMIN_TOKEN` 可撤销确切的凭据。此令牌及用于登记项目成员的 `COORDINATOR_HUMAN_ADMIN_TOKEN` 需要分别注入。默认工作台仍只允许本机回环。

`state` 命名卷挂载到 `/var/lib/abts`。SQLite 数据库、WAL 和 SHM 都位于 `db/`，证据位于 `evidence/`。`assets/skills/` 和 `assets/knowledge/` 是持久目录，资产本体向 Runner 分发的服务能力仍待实现。已有卷目录须对协调服务运行 UID/GID `10001:10001` 可写。一次只在同一卷运行一个协调服务实例。

备份应在协调服务停止写入后，对整个卷取一致快照，包含数据库目录、资产和证据。恢复到空闲的新卷后，先确认权限，再验证健康、旧任务和证据回查。正常更新用 `compose up` 复用原卷，勿用删除卷的命令做普通重启。

部署机可执行纯内网连通性检查。它绕过 Stream 适配器入口，无须启动机器人或连接租户。

```sh
docker compose --env-file deploy/.env -f deploy/compose.yaml --profile dingtalk build dingtalk
docker compose --env-file deploy/.env -f deploy/compose.yaml --profile dingtalk run --rm --no-deps --entrypoint node dingtalk \
  -e 'fetch("http://coordinator:8787/healthz").then(r => { if (r.status !== 204) process.exitCode = 1 }).catch(() => { process.exitCode = 1 })'
```

Compose YAML、绑定约束和本机适配器可单独验证。容器镜像构建、实际启动、卷恢复和钉钉租户行为需在目标机取证。
