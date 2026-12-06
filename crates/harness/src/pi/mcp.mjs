// Per-run Zeron delegation bridge. No global settings or packages are modified.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

/// Every tool call may name its own `timeout_secs`; the transport must outlast
/// it, or a wait the schema accepts is killed by the bridge instead (issue
/// #390). The bound follows the call, with a grace for the reply; 660 s stays
/// the fallback for a call that names no timeout.
export const TOOL_CALL_FALLBACK_MS = 660_000;
export const TOOL_CALL_GRACE_MS = 30_000;

export function toolCallBound(params) {
  // A batched tool carries one timeout per request, so the longest of them is
  // the one the bridge has to outlast.
  const args = params?.arguments;
  const requests = Array.isArray(args?.requests) ? args.requests : [];
  const named = [args?.timeout_secs, ...requests.map(request => request?.timeout_secs)]
    .map(Number)
    .filter(secs => Number.isFinite(secs) && secs > 0);
  if (!named.length) return TOOL_CALL_FALLBACK_MS;
  return Math.max(...named) * 1000 + TOOL_CALL_GRACE_MS;
}

/// What a bot reads when the bridge gives up: the bound it waited, and that the
/// chat may still be working, so its next call is a look rather than a retry.
export function toolCallTimeoutMessage(params, bound) {
  const name = params?.name ? `\`${params.name}\`` : "the tool";
  return `Zeron MCP ${name} did not answer within ${Math.round(bound / 1000)} s, so the bridge gave up ` +
    "waiting for it. The chat may still be working: call get_chat before waiting again.";
}

export default function (pi) {
  const config = JSON.parse(process.env.ZERON_PI_MCP);
  let child, lines, nextId = 0;
  const pending = new Map();
  function fail(error) {
    for (const request of [...pending.values()]) request.reject(error);
  }
  function close() {
    fail(new Error("Zeron MCP connection closed"));
    lines?.close();
    child?.kill();
    child = undefined;
  }
  function rpc(method, params, signal) {
    if (!child?.stdin.writable) return Promise.reject(new Error("Zeron MCP is not connected"));
    if (signal?.aborted) return Promise.reject(new Error("Zeron MCP request cancelled"));
    return new Promise((resolve, reject) => {
      const id = ++nextId;
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        pending.delete(id);
      };
      const abort = () => {
        child?.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/cancelled", params: {requestId: id}}) + "\n");
        cleanup();
        reject(new Error("Zeron MCP request cancelled"));
      };
      const bound = method === "tools/call" ? toolCallBound(params) : 15_000;
      const timer = setTimeout(() => {
        cleanup();
        reject(
          method === "tools/call"
            ? new Error(toolCallTimeoutMessage(params, bound))
            : new Error(`Zeron MCP ${method} timed out`),
        );
      }, bound);
      pending.set(id, {
        resolve: value => { cleanup(); resolve(value); },
        reject: error => { cleanup(); reject(error); },
      });
      signal?.addEventListener("abort", abort, {once: true});
      child.stdin.write(JSON.stringify({jsonrpc: "2.0", id, method, params}) + "\n", error => {
        if (error) pending.get(id)?.reject(error);
      });
    });
  }
  pi.on("session_start", async () => {
    close();
    child = spawn(config.command, config.args, {
      env: {...process.env, ...config.env}, stdio: ["pipe", "pipe", "inherit"],
    });
    const owned = child;
    const failed = error => { if (child === owned) fail(error); };
    child.on("error", failed);
    child.on("exit", () => failed(new Error("Zeron MCP server exited")));
    child.stdin.on("error", failed);
    lines = createInterface({input: child.stdout});
    lines.on("line", line => {
      let message;
      try { message = JSON.parse(line); } catch { return; }
      const request = pending.get(message.id);
      if (!request) return;
      if (message.error) request.reject(new Error(message.error.message));
      else request.resolve(message.result);
    });
    try {
      await rpc("initialize", {protocolVersion: "2024-11-05", capabilities: {}, clientInfo: {name: "zeron-pi", version: "1"}});
      child.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/initialized"}) + "\n");
      const {tools} = await rpc("tools/list", {});
      for (const tool of tools) {
        pi.registerTool({
          name: `${config.name}_${tool.name}`, label: `${config.name === "zeron" ? "Zeron" : config.name}: ${tool.name}`,
          description: tool.description, parameters: tool.inputSchema,
          async execute(_id, args, signal) {
            const result = await rpc("tools/call", {name: tool.name, arguments: args}, signal);
            if (result.isError) throw new Error(result.content?.filter(c => c.type === "text").map(c => c.text).join("\n") || "Zeron tool failed");
            return {content: result.content, details: result.structuredContent ?? {}};
          },
        });
      }
    } catch (error) {
      close();
      throw error;
    }
  });
  pi.on("session_shutdown", close);
  process.once("exit", close);
}
