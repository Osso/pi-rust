import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import { setTimeout } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const { worktree } = JSON.parse(await readFile(join(root, "docs/porting/source-lock.json"), "utf8"));

async function importFixture(directory) {
	const cwd = join(directory, "project");
	await mkdir(cwd);
	const skillPath = join(directory, "SKILL.md");
	await writeFile(skillPath, "---\nname: import-probe\ndescription: Import fixture\n---\nbody\n");
	const importPath = join(directory, "imported session.jsonl");
	const timestamp = "1970-01-01T00:00:00.000Z";
	const entries = [
		{ type: "session", version: 3, id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", timestamp, cwd },
		{
			type: "message",
			id: "abc12345",
			parentId: null,
			timestamp,
			message: { role: "user", content: "Imported content", timestamp: 0 },
		},
		// Large persisted extension data increases the response size without adding rendered UI content.
		{
			type: "custom",
			id: "abc12346",
			parentId: "abc12345",
			timestamp,
			customType: "probe",
			data: "x".repeat(2 * 1024 * 1024),
		},
	];
	const file = entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n";
	await writeFile(importPath, file);
	const models = [
		{
			id: "faux-1",
			name: "Faux Model",
			api: "faux",
			provider: "faux",
			baseUrl: "http://localhost:0",
			reasoning: true,
			input: ["text"],
			cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
			contextWindow: 100000,
			maxTokens: 4096,
		},
	];
	return {
		file,
		request: { cwd, agentDir: cwd, skillPath, importPath, models, quiet: true, importFailure: "success" },
	};
}

async function requestWithBackpressure(request, signal) {
	const oracle = spawn(
		join(worktree, "node_modules/.bin/tsx"),
		[
			"--tsconfig",
			join(worktree, "tsconfig.json"),
			join(root, "oracle/interactive-startup-oracle.mts"),
			join(worktree, "packages/coding-agent/src"),
		],
		{ detached: true, stdio: ["pipe", "pipe", "inherit"] },
	);
	const exited = once(oracle, "exit");
	const stopOracle = () => {
		if (!oracle.pid || oracle.exitCode !== null || oracle.signalCode !== null) return;
		try {
			process.kill(-oracle.pid, "SIGKILL");
		} catch (error) {
			if (error.code !== "ESRCH") throw error;
		}
	};
	signal.addEventListener("abort", stopOracle, { once: true });
	try {
		oracle.stdin.end(`${JSON.stringify(request)}\n`);
		await once(oracle.stdout, "readable", { signal });
		// Leave stdout undrained while the exit handler fills the pipe.
		await Promise.race([exited, setTimeout(1000, undefined, { signal })]);
		const chunks = [];
		for await (const chunk of oracle.stdout) chunks.push(chunk);
		assert.deepEqual(await exited, [0, null]);
		return Buffer.concat(chunks).toString("utf8");
	} finally {
		signal.removeEventListener("abort", stopOracle);
		stopOracle();
		await exited;
	}
}

test("import exit response survives stdout backpressure", { timeout: 60_000 }, async ({ signal }) => {
	const directory = await mkdtemp(join(tmpdir(), "import-oracle-"));
	try {
		const { file, request } = await importFixture(directory);
		const response = await requestWithBackpressure(request, signal);
		assert.ok(response.endsWith("\n"), `incomplete response: ${response.length} bytes`);
		const result = JSON.parse(response);
		assert.equal(result.ok, true, result.error);
		assert.equal(result.output.exitCode, 0);
		assert.equal(result.output.copiedFile, file);
	} finally {
		await rm(directory, { recursive: true, force: true });
	}
});
