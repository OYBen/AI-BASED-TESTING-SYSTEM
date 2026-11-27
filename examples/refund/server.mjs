import { createServer } from 'node:http';
import { pathToFileURL } from 'node:url';

const host = '127.0.0.1';
const receipts = new Map([
  ['normal', { status: 'settled', amount_minor: 1999, currency: 'CNY' }],
  ['violation', { status: 'settled', amount_minor: 2499, currency: 'CNY' }],
  ['missing', null],
]);

function observe(scenario, regressed, repaired) {
  const receiptKey = repaired && scenario === 'violation' ? 'normal'
    : regressed && scenario === 'normal' ? 'violation'
    : scenario;
  return {
    build_id: repaired ? 'refund-fixture-v3' : regressed ? 'refund-fixture-v2' : 'refund-fixture-v1',
    refund_id: 'RF-DEMO-001',
    order_id: 'ORD-DEMO-001',
    receipt: receipts.get(receiptKey),
  };
}

function observationPage({ build_id, refund_id, order_id, receipt }) {
  const identifiers = [
    ['样例构建', 'build_id', build_id],
    ['退款编号', 'refund_id', refund_id],
    ['订单编号', 'order_id', order_id],
  ];
  // Labels and observations come only from fixed local fixtures.
  const list = (fields, attributes = '') => `<dl${attributes}>${fields.map(([label, key, value]) =>
    `<dt>${label}</dt><dd data-observation="${key}" data-field="${key.replaceAll('_', '-')}">${value}</dd>`).join('\n')}</dl>`;
  const details = receipt ? list([
    ['回单状态', 'status', receipt.status],
    ['退款金额（最小货币单位）', 'amount_minor', receipt.amount_minor],
    ['币种', 'currency', receipt.currency],
  ], ' data-receipt') : '<p>暂无回单，待核实。</p>';
  return `<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>退款观测</title>
  <style>
    body { margin: 2rem auto; padding: 0 1rem; max-width: 34rem; font: 1rem/1.5 system-ui, sans-serif; color: #1e293b; }
    h1 { font-size: 1.5rem; }
    dl { display: grid; grid-template-columns: minmax(8rem, 1fr) minmax(8rem, 1fr); border-top: 1px solid #cbd5e1; }
    dt, dd { margin: 0; padding: .65rem 0; border-bottom: 1px solid #cbd5e1; overflow-wrap: anywhere; }
    dd { font-variant-numeric: tabular-nums; }
  </style>
</head>
<body><main><h1>退款观测</h1>${list(identifiers)}${details}</main></body>
</html>`;
}

function respond(res, status, contentType, body) {
  res.writeHead(status, {
    'content-type': `${contentType}; charset=utf-8`,
    'cache-control': 'no-store',
    'x-content-type-options': 'nosniff',
    'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
  });
  res.end(body);
}

export function createRefundServer({
  regressionEnabled = () => false,
  repairEnabled = () => false,
} = {}) {
  return createServer((req, res) => {
    if (req.method !== 'GET') {
      res.setHeader('allow', 'GET');
      respond(res, 405, 'application/json', JSON.stringify({ error: 'method_not_allowed' }));
      return;
    }

    const path = req.url.split('?', 1)[0];
    const route = /^\/(refunds|ui)\/([a-z]+)$/.exec(path);
    const scenario = path === '/' ? 'normal' : route?.[2];
    if (!receipts.has(scenario)) {
      respond(res, 404, 'application/json', JSON.stringify({ error: 'not_found' }));
      return;
    }
    const repaired = repairEnabled();
    const observed = observe(scenario, !repaired && regressionEnabled(), repaired);
    if (route?.[1] === 'refunds') {
      respond(res, 200, 'application/json', JSON.stringify(observed));
      return;
    }
    respond(res, 200, 'text/html', observationPage(observed));
  });
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const port = Number(process.env.REFUND_PORT ?? '0');
  if (!Number.isInteger(port) || port < 0 || port > 65535) {
    throw new Error('REFUND_PORT must be an integer between 0 and 65535');
  }
  const build = process.env.REFUND_FIXTURE_BUILD ?? 'v1';
  if (!['v1', 'v2', 'v3'].includes(build)) {
    throw new Error('REFUND_FIXTURE_BUILD must be v1, v2 or v3');
  }
  const server = createRefundServer({
    regressionEnabled: () => build === 'v2',
    repairEnabled: () => build === 'v3',
  });
  server.on('error', (error) => {
    console.error(`Refund sample failed to start: ${error.code ?? 'unknown_error'}`);
    process.exitCode = 1;
  });
  server.listen(port, host, () => {
    console.log(JSON.stringify({ base_url: `http://${host}:${server.address().port}` }));
  });
}
