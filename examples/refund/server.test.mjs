import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { createRefundServer } from './server.mjs';

test('returns equivalent browser and API observations for all three sample cases', async (t) => {
  const reference = JSON.parse(await readFile(new URL('./acceptance/expected-outcomes.json', import.meta.url)));
  const server = createRefundServer();
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => new Promise((resolve) => server.close(resolve)));
  const base = `http://127.0.0.1:${server.address().port}`;

  for (const [scenario, expectedOutcome] of Object.entries(reference.expected_outcomes)) {
    const api = await fetch(`${base}/refunds/${scenario}`);
    assert.equal(api.status, 200);
    const observed = await api.json();
    assert.equal(observed.refund_id, reference.business_reference.refund_id);
    assert.equal(observed.order_id, reference.business_reference.order_id);

    const page = await fetch(`${base}/ui/${scenario}`);
    assert.equal(page.status, 200);
    assert.match(page.headers.get('content-type'), /^text\/html/);
    const html = await page.text();
    const amount = observed.receipt?.amount_minor;
    assert.ok(html.includes(`data-field="refund-id">${observed.refund_id}</dd>`));
    assert.ok(html.includes(`data-field="order-id">${observed.order_id}</dd>`));
    if (observed.receipt) {
      assert.ok(html.includes('<dl data-receipt>'));
      assert.ok(html.includes(`data-field="amount-minor">${amount}</dd>`));
      assert.ok(html.includes(`data-field="status">${observed.receipt.status}</dd>`));
      assert.ok(html.includes(`data-field="currency">${observed.receipt.currency}</dd>`));
    } else {
      assert.ok(!html.includes('data-receipt'));
      assert.ok(html.includes('暂无回单，待核实。'));
    }
    if (expectedOutcome === 'passed') assert.deepEqual(observed.receipt, reference.business_reference.approved_refund);
    if (expectedOutcome === 'failed') assert.notEqual(amount, reference.business_reference.approved_refund.amount_minor);
    if (expectedOutcome === 'inconclusive') assert.equal(observed.receipt, null);
  }

  const root = await fetch(base);
  assert.equal(root.status, 200);
  await root.text();
  const privateReference = await fetch(`${base}/acceptance/expected-outcomes.json`);
  assert.equal(privateReference.status, 404);
  await privateReference.text();
});
