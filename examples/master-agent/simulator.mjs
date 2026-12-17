import { writeFile } from 'node:fs/promises';
import { setTimeout as wait } from 'node:timers/promises';

// Synthetic subprocess for the build smoke, using the same stdin/result-file protocol
// as a future Master runtime. It has no coordinator client and cannot write business data.
const resultPath = process.argv[2];
if (process.argv.length !== 3 || !resultPath) process.exit(2);
const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const input = JSON.parse(Buffer.concat(chunks).toString('utf8'));
if (input.schema_version !== 1 || typeof input.objective !== 'string' ||
    !input.intake_key || !Number.isSafeInteger(input.turn_generation)) process.exit(3);

const [pattern] = input.objective.split(' ');
if (pattern === 'slow') await wait(900);
if (pattern === 'timeout') await wait(10_000);
if (pattern === 'nonzero') process.exit(4);
if (pattern === 'missing') process.exit(0);
if (pattern === 'malformed') {
  await writeFile(resultPath, '{"schema_version":1}{}', { flag: 'wx' });
  process.exit(0);
}
if (pattern === 'oversize') {
  await writeFile(resultPath, 'x'.repeat(256 * 1024 + 1), { flag: 'wx' });
  process.exit(0);
}
if (pattern === 'diagnostic') {
  await new Promise(resolve => process.stderr.write('synthetic diagnostic\n'.repeat(8000), resolve));
}
const item = (item_ref, objective, workspace_id = input.workspace_id) => ({
  item_ref,
  action: 'create_task',
  workspace_id,
  project_id: input.project_id,
  objective,
});
const items = [item('first', input.objective)];
if (pattern === 'two') items.push(item('second', input.objective + ' second'));
if (pattern === 'denied') items[0] = item('first', input.objective, 'room-b');
if (pattern === 'mixed') items.push(item('second', input.objective + ' denied', 'room-b'));
if (pattern === 'attribution') items[0].action = 'no_action';
if (pattern === 'clarify') items[0].action = input.turn_generation === 1 ? 'ask_clarification' : 'no_action';

await writeFile(resultPath, JSON.stringify({
  schema_version: 1,
  intake_key: input.intake_key,
  turn_generation: pattern === 'stale' ? input.turn_generation - 1 : input.turn_generation,
  items,
}), { flag: 'wx' });
