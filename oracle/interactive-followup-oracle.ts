import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { createInterface } from "node:readline";
import { runInNewContext } from "node:vm";

const source = process.argv[2];
const packageRoot = source.slice(0, source.indexOf("/packages/"));
const ts = createRequire(resolve(packageRoot, "package.json"))("typescript");
const contents = readFileSync(source, "utf8");
const ast = ts.createSourceFile(source, contents, ts.ScriptTarget.Latest, true);
const declarations = ast.statements.filter((statement: import("typescript").Statement) => {
	if (ts.isFunctionDeclaration(statement)) return statement.name?.text === "formatFollowUpPreview";
	return ts.isVariableStatement(statement) && statement.declarationList.declarations.some(
		(declaration: import("typescript").VariableDeclaration) =>
			ts.isIdentifier(declaration.name) && declaration.name.text === "FOLLOW_UP_BODY_PREVIEW_LENGTH",
	);
});
if (declarations.length !== 2) throw new Error("Frozen followup helper declarations missing");
const goalContinuationPath = resolve(packageRoot, "packages/coding-agent/src/supervisor/goal-continuation.ts");
const goalContinuationContents = readFileSync(goalContinuationPath, "utf8");
const goalContinuationAst = ts.createSourceFile(
	goalContinuationPath,
	goalContinuationContents,
	ts.ScriptTarget.Latest,
	true,
);
const goalContinuationDeclaration = goalContinuationAst.statements
	.flatMap((statement: import("typescript").Statement) =>
		ts.isVariableStatement(statement) ? statement.declarationList.declarations : [],
	)
	.find(
		(declaration: import("typescript").VariableDeclaration) =>
			ts.isIdentifier(declaration.name) && declaration.name.text === "GENERIC_GOAL_CONTINUATION",
	);
if (!goalContinuationDeclaration?.initializer) throw new Error("Frozen goal continuation value missing");
const goalContinuation = `const GENERIC_GOAL_CONTINUATION = ${goalContinuationDeclaration.initializer.getText(goalContinuationAst)};`;
const javascript = ts.transpileModule(
	declarations.map((statement: import("typescript").Statement) => statement.getText(ast)).join("\n") +
		`\n${goalContinuation}\nglobalThis.preview = formatFollowUpPreview;`,
	{ compilerOptions: { target: ts.ScriptTarget.ES2022 } },
).outputText;
const context: { preview?: (message: string) => string } = {};
runInNewContext(javascript, context);
if (!context.preview) throw new Error("Frozen followup helper did not initialize");
const preview = context.preview;
async function runRequests(): Promise<void> {
	for await (const line of createInterface({ input: process.stdin })) {
		const request = JSON.parse(line) as { message: string };
		process.stdout.write(JSON.stringify(preview(request.message)) + "\n");
	}
}
void runRequests().catch((error: unknown) => {
	console.error(error);
	process.exitCode = 1;
});
