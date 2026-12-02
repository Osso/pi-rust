import { selectApprovedModule } from "./approved-delta.mjs";

const approvedCommits = new Map([
	["historical", "0da55c1d3a5d58f978f4f185bf70775ba9f84a61"],
	["startup-session-reuse", "b9f0a260e30b53a55cc942501f4eb9b3bae52b13"],
	["reopen-session-cwd", "ebf931b92c83729b08212c7bebbbff271c5b7a9d"],
]);

export function selectSessionSource(pinnedPath, sourceModule) {
	const reference = process.env.PI_ORACLE_SESSION_SOURCE ?? "pinned";
	if (reference === "pinned") return pinnedPath;
	const commit = approvedCommits.get(reference);
	if (!commit) throw new Error(`Unknown session source reference: ${reference}`);
	if (process.env.PI_APPROVED_DELTA !== "1") throw new Error(`${reference} requires PI_APPROVED_DELTA=1`);
	return selectApprovedModule(pinnedPath, sourceModule, commit);
}
