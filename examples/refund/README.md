# 可控退款样例

Node.js 22 可直接启动，无需安装依赖。从仓库根目录运行：

```powershell
node examples/refund/server.mjs
```

服务只绑定 `127.0.0.1`，默认动态分配端口。可通过 `REFUND_PORT` 指定端口。第一行标准输出为 `{"base_url":"http://127.0.0.1:<port>"}`。访问 `/` 或 `/ui/{scenario}` 查看观测页面，访问 `/refunds/{scenario}` 读取同一条观测。`scenario` 可选 `normal`、`violation`、`missing`。页面以 `data-field` 标出 `refund-id`、`order-id`，以 `data-receipt` 容纳 `status`、`amount-minor`、`currency`。无回单时页面省略该容器，JSON 的 `receipt` 为 `null`。未配置的路径返回 404。

任务执行输入只提供目标回单的业务预期和本地观察端点。验收参考另见 [固定业务依据](acceptance/expected-outcomes.json)。该文件不由服务提供，也不应挂载到实际执行工作区或放进 Runner 执行清单。路径命名便于工程调试，判断依据仍是业务预期与实际观测。所有账号、业务编号和金额均为固定样例数据。

执行 `node --test examples/refund/server.test.mjs` 核对本机响应、页面和缺观测行为。这些结果用于可控样例验证。
