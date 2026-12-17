import { chromium } from 'playwright-core';
import { existsSync } from 'node:fs';

const [rawOrigin, scenario, ...extra] = process.argv.slice(2);
const url = new URL(rawOrigin);
if (extra.length || !['normal', 'violation', 'missing'].includes(scenario)) {
  throw new Error('usage: node scripts/observe-refund.mjs <origin> <normal|violation|missing>');
}
if (url.protocol !== 'http:' || url.hostname !== '127.0.0.1' || !url.port ||
    url.username || url.password || url.pathname !== '/' || url.search || url.hash) {
  throw new Error('refund sample must use a loopback HTTP origin and an explicit port');
}

const browser = await chromium.launch({
  headless: true, timeout: 7_000,
  ...(!existsSync(chromium.executablePath()) && process.platform === 'win32' ? { channel: 'chrome' } : {}),
});
try {
  const ctx = await browser.newContext({ acceptDownloads: false, serviceWorkers: 'block' });
  await ctx.route('**/*', (route) => (
    new URL(route.request().url()).origin === url.origin ? route.continue() : route.abort()
  ));
  const page = await ctx.newPage();
  page.setDefaultTimeout(2_000);
  const response = await page.goto(new URL(`/ui/${scenario}`, url).href, {
    waitUntil: 'domcontentloaded',
    timeout: 4_000,
  });
  if (!response?.ok() || new URL(page.url()).origin !== url.origin) {
    throw new Error('refund sample page could not be read');
  }
  const value = async (field, scope = page) => (
    (await scope.locator(`[data-field="${field}"]`).innerText()).trim()
  );
  const build_id = await value('build-id');
  const refund_id = await value('refund-id');
  const order_id = await value('order-id');
  const receiptNode = page.locator('[data-receipt]');
  let receipt = null;
  if (await receiptNode.count()) {
    const amount = await value('amount-minor', receiptNode);
    if (!/^\d+$/.test(amount) || !Number.isSafeInteger(Number(amount))) {
      throw new Error('refund receipt amount is unavailable');
    }
    receipt = {
      status: await value('status', receiptNode),
      amount_minor: Number(amount),
      currency: await value('currency', receiptNode),
    };
  }
  console.log(JSON.stringify({ build_id, refund_id, order_id, receipt }));
} finally {
  await browser.close();
}
