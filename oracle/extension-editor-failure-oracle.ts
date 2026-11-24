import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

async function main(): Promise<void> {
	const [source, requestJson, trace] = process.argv.slice(2);
	const request: {
		command: string;
		stopError?: boolean;
		resumeError?: boolean;
		tmpdir?: string;
		renderWidth: number;
	} = JSON.parse(requestJson!);
	const { ExtensionEditorComponent } = await import(
		pathToFileURL(`${source}/modes/interactive/components/extension-editor.ts`)
			.href
	);
	const { KeybindingsManager } = await import(
		pathToFileURL(`${source}/core/keybindings.ts`).href
	);
	const themes = await import(
		pathToFileURL(`${source}/modes/interactive/theme/theme.ts`).href
	);
	themes.setThemeInstance(
		new themes.Theme(
			{ accent: 0, text: 0, muted: 0, dim: 0, error: 0, border: 0, borderMuted: 0 },
			{},
			"256color",
		),
	);
	const events: string[] = [];
	const submissions: number[][] = [];
	let finish!: () => void;
	const hintUpdated = new Promise<void>((resolve) => {
		finish = resolve;
	});
	let inputReturned = false;
	const record = (event: string): void => {
		events.push(event);
	};
	const host = {
		terminal: { rows: 24 },
		requestRender(force?: boolean) {
			if (force) record("render");
			else if (inputReturned) finish();
		},
		createFixedCell() {
			return {
				place() {},
				clear() {},
				update() {
					return false;
				},
			};
		},
		stop() {
			record("stop");
			if (request.stopError) throw new Error("stop fixture");
		},
		start() {
			record("start");
			if (request.resumeError)
				throw new Error("Failed to enable terminal raw mode: resume fixture");
		},
	};
	const editor = new ExtensionEditorComponent(
		host,
		new KeybindingsManager(),
		"Compose",
		String.fromCharCode(65, 0xd800, 0xd83d, 0xde00),
		(value: string) => submissions.push(Array.from({ length: value.length }, (_, index) => value.charCodeAt(index))),
		() => {},
		undefined,
		request.command,
	);
	if (request.tmpdir !== undefined) process.env.TMPDIR = request.tmpdir;
	editor.focused = true;
	const units = (text: string): number[] =>
		Array.from({ length: text.length }, (_, index) => text.charCodeAt(index));
	const snapshot = (): number[][] => {
		let inTemporaryName = false;
		return editor.render(request.renderWidth).map((line: string) => {
			const plain = line.replace(/\x1b\[[0-9;]*m/g, "");
			inTemporaryName ||= plain.includes("pi-extension-editor-");
			const normalized = inTemporaryName ? plain.replace(/\d/g, "0") : plain;
			inTemporaryName &&= !normalized.includes(".md");
			return units(normalized);
		});
	};
	const before = snapshot();
	editor.handleInput("\x07");
	events.push("input-returned");
	inputReturned = true;
	let timeout: ReturnType<typeof setTimeout> | undefined;
	const timedOut = new Promise<never>((_, reject) => {
		timeout = setTimeout(() => reject(new Error("external editor timeout")), 3000);
	});
	try {
		await Promise.race([hintUpdated, timedOut]);
	} finally {
		if (timeout !== undefined) clearTimeout(timeout);
	}
	const after = snapshot();
	editor.handleInput("\r");
	writeFileSync(
		trace!,
		JSON.stringify({ events, submissions, report: null, focused: editor.focused, before, after }),
	);
}
void main();
