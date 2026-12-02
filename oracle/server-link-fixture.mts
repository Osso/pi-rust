// Enter the real pinned CLI handler without importing unrelated interactive/provider code.
const [modulePath, ...args] = process.argv.slice(2);
const { handleServerCommand } = await import(modulePath);
if (!(await handleServerCommand(args))) throw new Error("Expected a server command");
