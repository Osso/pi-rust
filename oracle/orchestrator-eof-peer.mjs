// Socket peer for the native CLI. Use the source checkout's actual protocol and line reader.
import { createServer } from 'node:net';
import { pathToFileURL } from 'node:url';

const [root, path] = process.argv.slice(2);
const load = name => import(pathToFileURL(`${root}/packages/orchestrator/src/${name}.ts`));
const { readRpcLines } = await load('rpc-lines');
const { encodeMessage, parseRequestLine, parseRpcClientMessage } = await load('ipc/protocol');
const server = createServer(socket => {
    let opening = true;
    socket.on('data', bytes => process.stdout.write(bytes));
    readRpcLines(socket, line => {
        if (opening) {
            if (parseRequestLine(line).type !== 'rpc_stream') throw Error('expected rpc_stream');
            opening = false;
            return;
        }
        const { id, type } = parseRpcClientMessage(line);
        const reply = encodeMessage({ type: 'response', id, command: type, success: true });
        // A premature socket FIN would close this peer before the late reply.
        if (type === 'get_messages') setTimeout(() => socket.end(reply), 50);
        else socket.write(reply);
    });
    socket.on('close', () => server.close());
});
server.listen(path, () => process.stderr.write('ready\n'));
