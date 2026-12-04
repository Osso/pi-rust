import { requireCases, runOracle } from "./coding-agent-utils-oracle-support.ts";

type Case = { name: string; input: string };
type RawCase = { name: string; units: number[] };

function units(value: string): number[] {
	return Array.from({ length: value.length }, (_, index) => value.charCodeAt(index));
}

void runOracle((api, request) => {
	const stripAnsi = api.stripAnsi as (value: string) => string;
	if (request.operation === "coding_agent_ansi_raw_units") {
		const split = api.splitIncompleteAnsiSuffix as (value: string) => { complete: string; pending: string };
		return {
			results: requireCases(request).map((value) => {
				const input = value as RawCase;
				const text = String.fromCharCode(...input.units);
				const { complete, pending } = split(text);
				return {
					name: input.name,
					complete: units(complete),
					pending: units(pending),
					stripped: units(stripAnsi(text)),
				};
			}),
		};
	}
	return {
		results: requireCases(request).map((value) => {
			const input = value as Case;
			return { name: input.name, value: stripAnsi(input.input) };
		}),
	};
}).catch((error: unknown) => {
	process.stderr.write(`ansi oracle startup failed: ${String(error)}\n`);
	process.exitCode = 1;
});
