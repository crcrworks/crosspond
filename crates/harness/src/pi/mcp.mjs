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
  let child, lines, nextId = 0, connecting, stopped = false;
  const pending = new Map();
  function fail(error) {
    for (const request of [...pending.values()]) request.reject(error);
  }
  /// The child is gone: stop pointing at it, fail what it owed, and let the
  /// next call start a fresh one. Guarded by identity so a late exit from an
  /// old child can never clear the connection that replaced it.
  function forget(owned, error) {
    if (child !== owned) return;
    child = undefined;
    lines?.close();
    lines = undefined;
    owned.kill();
    fail(error);
  }
  function close() {
    const owned = child;
    child = undefined;
    connecting = undefined;
    lines?.close();
    lines = undefined;
    fail(new Error("Zeron MCP connection closed"));
    owned?.kill();
  }
  /// Send on one child without connecting: `connect` uses this for its own
  /// handshake, and `rpc` only after the connection is ready.
  function send(target, method, params, signal) {
    if (!target?.stdin?.writable) return Promise.reject(new Error("Zeron MCP is not connected"));
    if (signal?.aborted) return Promise.reject(new Error("Zeron MCP request cancelled"));
    return new Promise((resolve, reject) => {
      const id = ++nextId;
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        pending.delete(id);
      };
      const abort = () => {
        target.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/cancelled", params: {requestId: id}}) + "\n");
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
      target.stdin.write(JSON.stringify({jsonrpc: "2.0", id, method, params}) + "\n", error => {
        if (error) pending.get(id)?.reject(error);
      });
    });
  }
  /// Spawn and initialize one server, memoised: `session_start` and every
  /// later call share the attempt, so concurrent calls await one handshake.
  /// A failed attempt is forgotten, not cached, and the next call tries again.
  function connect() {
    if (stopped) return Promise.reject(new Error("Zeron MCP is not connected"));
    if (connecting) return connecting;
    if (child?.stdin.writable) return Promise.resolve();
    const attempt = (async () => {
      let owned;
      try {
        owned = spawn(config.command, config.args, {
          env: {...process.env, ...config.env}, stdio: ["pipe", "pipe", "inherit"],
        });
        child = owned;
        const broken = error => forget(owned, error);
        owned.on("error", broken);
        owned.on("exit", () => broken(new Error("Zeron MCP server exited")));
        owned.stdin.on("error", broken);
        lines = createInterface({input: owned.stdout});
        lines.on("line", line => {
          if (child !== owned) return;
          let message;
          try { message = JSON.parse(line); } catch { return; }
          const request = pending.get(message.id);
          if (!request) return;
          if (message.error) request.reject(new Error(message.error.message));
          else request.resolve(message.result);
        });
        await send(owned, "initialize", {protocolVersion: "2024-11-05", capabilities: {}, clientInfo: {name: "zeron-pi", version: "1"}});
        if (child !== owned) throw new Error("Zeron MCP connection closed");
        owned.stdin.write(JSON.stringify({jsonrpc: "2.0", method: "notifications/initialized"}) + "\n");
      } catch (error) {
        if (owned) forget(owned, error);
        throw error;
      }
    })();
    connecting = attempt;
    attempt.then(
      () => { if (connecting === attempt) connecting = undefined; },
      () => { if (connecting === attempt) connecting = undefined; },
    );
    return attempt;
  }
  /// A call heals a dead connection: the next one after a child dies starts a
  /// fresh child rather than failing this chat forever.
  async function rpc(method, params, signal) {
    if (signal?.aborted) return Promise.reject(new Error("Zeron MCP request cancelled"));
    await connect();
    return send(child, method, params, signal);
  }
  pi.on("session_start", async () => {
    stopped = false;
    close();
    try {
      await connect();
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
  pi.on("session_shutdown", () => {
    stopped = true;
    close();
  });
  process.once("exit", () => {
    stopped = true;
    close();
  });
}
