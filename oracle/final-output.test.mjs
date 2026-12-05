import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { setTimeout } from "node:timers/promises";
import test from "node:test";

const moduleUrl = new URL("./final-output.mjs", import.meta.url).href;
const frame = `${JSON.stringify({ text: "中".repeat(1024 * 1024) })}\n`;

async function collect(stream) {
	const chunks = [];
	for await (const chunk of stream) chunks.push(chunk);
	return Buffer.concat(chunks).toString("utf8");
}

async function runUnderBackpressure(source, signal) {
	const child = spawn(process.execPath, ["--input-type=module", "-e", source], {
		stdio: ["ignore", "pipe", "pipe"],
		signal,
	});
	const exited = once(child, "exit");
	try {
		await once(child.stdout, "readable", { signal });
		// Let a frame larger than the pipe buffer accumulate before draining stdout.
		await Promise.race([exited, setTimeout(100, undefined, { signal })]);
		const [stdout, stderr, status] = await Promise.all([
			collect(child.stdout), collect(child.stderr), exited,
		]);
		return { stdout, stderr, status };
	} finally {
		child.kill();
	}
}

const setup = `import { writeFinalStdout, exitAfterOutput } from ${JSON.stringify(moduleUrl)};
const frame = JSON.stringify({ text: "中".repeat(1024 * 1024) }) + "\\n";`;

test("exit listener writes the complete UTF-8 frame under backpressure", { timeout: 15_000 }, async ({ signal }) => {
	const result = await runUnderBackpressure(`${setup}
process.once("exit", () => writeFinalStdout(frame));
process.exit(0);`, signal);
	assert.deepEqual(result.status, [0, null]);
	assert.equal(result.stdout, frame);
	assert.equal(result.stderr, "");
});

test("forced exit drains both output streams in order", { timeout: 15_000 }, async ({ signal }) => {
	const result = await runUnderBackpressure(`${setup}
process.stdout.write("first\\n");
process.stdout.write(frame);
process.stderr.write(frame);
await exitAfterOutput(7);`, signal);
	assert.deepEqual(result.status, [7, null]);
	assert.equal(result.stdout, `first\n${frame}`);
	assert.equal(result.stderr, frame);
});
