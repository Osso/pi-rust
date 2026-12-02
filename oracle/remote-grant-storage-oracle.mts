import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { selectApprovedModule } from "./approved-delta.mjs";

const fixtureGrantor = "fixture-grantor";
const modulePath = selectApprovedModule(
	process.argv[2],
	"packages/coding-agent/src/cli/server-remote-grants.ts",
	"77cc3aa7991052cf2c65bff8a839d1aff8e12991",
);
const grants = await import(pathToFileURL(modulePath).href);

type Grantee = { hostId: string; sessionId: string };
type Held = { sessionId: string; grantorHostId: string };
type Request =
	| (Held & { op: "storeHeld"; token: string })
	| (Held & { op: "heldMatches"; token?: string })
	| { op: "copyHeld"; from: string; to: string }
	| { op: "issue"; grantee: Grantee; slot: string }
	| { op: "isIssued" | "revokeToken"; slot: string }
	| { op: "revokePair"; grantee: Grantee }
	| { op: "list" };

function listMetadata(): Record<string, unknown>[] {
	const records: Record<string, unknown>[] = grants.listIssuedRemoteGrants();
	for (const record of records) {
		const keys = Object.keys(record);
		if (keys.join(",") !== "hostId,sessionId,createdAt" || keys.some((key) => typeof record[key] !== "string")) {
			throw new Error("Pinned listing did not return the expected metadata shape");
		}
	}
	return records;
}

function probeHeld(request: Extract<Request, { sessionId: string }>): boolean {
	const { sessionId, grantorHostId, token } = request;
	if (request.op === "heldMatches") return grants.readHeldRemoteGrant(sessionId, grantorHostId) === token;
	grants.storeHeldRemoteGrant(sessionId, grantorHostId, token);
	return true;
}

function probe(request: Request): boolean | Record<string, unknown>[] {
	switch (request.op) {
		case "storeHeld":
		case "heldMatches":
			return probeHeld(request);
		case "copyHeld":
			grants.copyHeldRemoteGrants(request.from, request.to);
			return true;
		case "issue": {
			const token = grants.issueRemoteGrant(request.grantee);
			// Pass throwaway tokens between the runtimes only in the private held store.
			grants.storeHeldRemoteGrant(request.slot, fixtureGrantor, token);
			return true;
		}
		case "isIssued": {
			const token = grants.readHeldRemoteGrant(request.slot, fixtureGrantor);
			const hash = grants.findIssuedRemoteGrantHash(token);
			return hash !== undefined && grants.isIssuedRemoteGrantHash(hash);
		}
		case "revokeToken": {
			const token = grants.readHeldRemoteGrant(request.slot, fixtureGrantor);
			if (token === undefined) throw new Error("Missing held fixture token");
			grants.revokeRemoteGrantToken(token);
			return true;
		}
		case "revokePair":
			grants.revokeRemoteGrants(request.grantee);
			return true;
		case "list":
			return listMetadata();
	}
}

for await (const line of createInterface({ input: process.stdin })) {
	try {
		console.log(JSON.stringify(probe(JSON.parse(line) as Request)));
	} catch {
		// Neither the request nor an exception from JSON parsing may reach test output.
		throw new Error("Pinned remote grant storage probe failed");
	}
}
