import { writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const [source, worker] = process.argv.slice(2);
const { RpcProcessInstance } = await import(pathToFileURL(`${source}/packages/orchestrator/src/rpc-process.ts`));
RpcProcessInstance.prototype.getSpawnCommand = () => ({ command: 'python3', args: [worker] });
const rpc = new RpcProcessInstance({ cwd: process.cwd() });
const exits = [];
rpc.onExit(error => exits.push(error.message));
const draining = new Promise(resolve => rpc.onEvent(resolve));
const answer = rpc.send({ type: 'get_state', id: 'a' });
const missing = rpc.send({ type: 'get_messages', id: 'b' }).catch(error => error.message);
const event = await draining;
let stopped;
try { await rpc.send({ type: 'get_state', id: 'c' }); } catch (error) { stopped = error.message; }
writeFileSync('release-stdout', '');
const response = await answer;
const exitsBeforeClose = exits.length;
writeFileSync('release-stderr', '');
console.log(JSON.stringify({ event, stopped, response, exitsBeforeClose, missing: await missing, exits }));
