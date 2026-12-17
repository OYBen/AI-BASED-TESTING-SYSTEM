# 本机合成退款演练

准备仓库指定的 Rust 工具链、Node.js 22，以及 Playwright 和其 Chromium。首次配置时在仓库根目录运行 `npm ci` 和 `npx playwright-core install chromium`。如果 Chromium 已安装在其他缓存目录，可以用 Playwright 的 `PLAYWRIGHT_BROWSERS_PATH` 指向它。

从仓库根目录启动。

```sh
npm run walkthrough
```

终端输出 `walkthrough` 的本机地址和 `session` 的独立目录。保持终端运行，在浏览器打开 `walkthrough`。每次启动使用新建 SQLite、证据目录和动态回环端口。构建缓存位于 `artifacts/walkthrough-build/`，各会话位于 `artifacts/walkthrough-sessions/`。关闭演练时在启动终端按 Ctrl+C。

1. 发起合成需求并取得含 A、B 的计划。
2. 采纳计划，观察 B 执行和独立复核后 A 仍在等待。
3. 核对旧依据被拒，持当前版本放行 A。演练复核相同放行申请仍关联同一任务。
4. 执行并独立复核 A。两条分支复核通过后，复制页面生成的本次项目验收凭据，打开带需求编号的工作台，在「审核与验收」中预览报告并手动决定是否归档。

页面在动作回执丢失时自动读取状态。遇到无法确定的步骤可用「刷新状态」查询。项目验收凭据保留在会话内存中，由页面复制并手动粘贴到工作台。工作台链接只带任务编号。

演练使用本机 Rust 协调端、实际 Chromium、HTTP API 和合成资料。账号、外部渠道和模型调用均未启用。
