import { closeSync, readSync } from "node:fs";
import { createInterface } from "node:readline";

const reply = JSON.parse(process.env.PI_RPC_CLIENT_REPLY);
if (process.env.PI_RPC_STARTUP_SIGNAL)
	process.kill(process.pid, process.env.PI_RPC_STARTUP_SIGNAL);
if (process.env.PI_RPC_WRITING === "1") {
	process.on("SIGTERM", () => {});
	process.stdout.on("error", (error) => {
		process.stderr.write(`stdout-error:${error.code}\n`, () =>
			process.exit(42),
		);
	});
	setInterval(() => process.stdout.write('{"type":"pulse"}\n'), 10);
}
if (process.env.PI_RPC_BLOCK_INPUT === "close") {
	// Do not create a libuv stdin watcher for the descriptor we close.
	const bytesRead = readSync(0, Buffer.alloc(1));
	if (bytesRead === 0)
		throw new Error("stdin reached EOF before the first RPC request");
	closeSync(0);
	process.stdout.write('{"type":"stdin_closed"}\n');
	// Keep the child alive for the second write, until the client stops it.
	setInterval(() => {}, 1000);
} else if (process.env.PI_RPC_BLOCK_INPUT === "1") setInterval(() => {}, 1000);
else
	createInterface({ input: process.stdin }).on("line", (line) => {
		if (process.env.PI_RPC_DELAY_ACK === "1")
			setTimeout(() => respond(line), 100);
		else respond(line);
	});

function respond(line) {
	if (process.env.PI_RPC_EXIT_ON_LINE === "1") process.exit(9);
	const command = JSON.parse(line);
	if (command.type === "extension_ui_response") {
		process.stdout.write(`${JSON.stringify({ type: "ui_response_received", response: command })}\n`);
		return;
	}
	for (const event of JSON.parse(process.env.PI_RPC_EXTRA_EVENTS ?? "[]"))
		process.stdout.write(`${JSON.stringify(event)}\n`);
	process.stdout.write(`${JSON.stringify({ id: command.id, ...reply })}\n`);
	process.stdout.write(
		`${JSON.stringify({ type: "agent_end", willRetry: true, messages: [] })}\n`,
	);
	setTimeout(
		() => process.stdout.write(`${JSON.stringify({ type: "later" })}\n`),
		20,
	);
	setTimeout(
		() =>
			process.stdout.write(
				`${JSON.stringify({ type: "agent_settled", aborted: false })}\n`,
			),
		40,
	);
}
