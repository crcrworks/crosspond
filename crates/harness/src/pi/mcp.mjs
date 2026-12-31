// Per-run Zeron delegation bridge. No global settings or packages are modified.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { chmodSync, mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";

/// Every tool call may name its own `timeout_secs`; the transport must outlast
/// it, or a wait the schema accepts is killed by the bridge instead (issue
/// #390). The bound follows the call, with a grace for the reply; 660 s stays
/// the fallback for a call that names no timeout.
export const TOOL_CALL_FALLBACK_MS = 660_000;
export const TOOL_CALL_GRACE_MS = 30_000;

/// The tools registered directly on Pi and paid for on every request (issue
/// #691). Everything else the MCP server lists stays deferred and is reached
/// through `<prefix>_tool_search` / `<prefix>_tool_call`. Keep this list in
/// sync with `PI_DIRECT_TOOLS` in `crates/mcp/src/tools/declarations.rs`:
/// those declarations stay compact while deferred ones keep their full text
/// for the search result.
export const CORE_TOOL_NAMES = Object.freeze([
  "whoami",
  "list_devices",
  "list_projects",
  "list_chats",
  "get_chat",
  "read_chat",
  "send_message",
  "send_messages",
  "wait_for_turn",
  "create_chat",
  "create_chats",
  "create_thread",
  "start_task",
  "update_task",
  "tasks",
  "list_bots",
  "message_bot",
  "new_bot_conversation",
  "memory_search",
  "run_command",
  "command_output",
  "stop_command",
  "list_commands",
  "workflow_state",
  "advance",
  "workflow_criteria",
  "workflow_skill",
  "workflow_templates",
  "workflow_artifact",
  "workflow_merge",
  "workflow_review",
  "workflow_verdict",
  "workflow_fanout",
  "workflow_wait",
  "workflow_child_report",
]);

export const TOOL_SEARCH_DEFAULT_LIMIT = 5;
export const TOOL_SEARCH_MAX_LIMIT = 10;
/// At most this many strong matches (an exact name, or a query naming every
/// word of the tool's local name) carry their input schema: a model that
/// searched for one tool calls it without a second describe step, while a
/// broad search stays a short list of names and descriptions.
export const TOOL_SEARCH_SCHEMA_MATCHES = 3;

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
  return `Crosspond MCP ${name} did not answer within ${Math.round(bound / 1000)} s, so the bridge gave up ` +
    "waiting for it. The chat may still be working: call get_chat before waiting again.";
}

const TOOL_SEARCH_NAME = "tool_search";
const TOOL_CALL_NAME = "tool_call";

const STOP_WORDS = new Set([
  "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it",
  "of", "on", "or", "that", "the", "this", "to", "with",
]);

function tokenize(text) {
  const normalized = String(text ?? "")
    .normalize("NFC")
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}]+/gu, " ")
    .trim();
  if (!normalized) return [];
  return normalized
    .split(/\s+/)
    .filter(word => word.length > 0 && !STOP_WORDS.has(word))
    .map(word => {
      if (!/^[a-z0-9]+$/.test(word) || word.length <= 3) return word;
      if (word.endsWith("ies") && word.length > 4) return `${word.slice(0, -3)}y`;
      if (/(ches|shes|sses|xes|zes)$/.test(word)) return word.slice(0, -2);
      if (word.endsWith("s") && !word.endsWith("ss")) return word.slice(0, -1);
      return word;
    });
}

function schemaText(schema, parts) {
  if (!schema || typeof schema !== "object" || Array.isArray(schema)) return;
  if (typeof schema.description === "string") parts.push(schema.description);
  if (schema.properties && typeof schema.properties === "object") {
    for (const [name, property] of Object.entries(schema.properties)) {
      parts.push(name);
      schemaText(property, parts);
    }
  }
  if (schema.items) schemaText(schema.items, parts);
  for (const keyword of ["anyOf", "oneOf", "allOf"]) {
    if (Array.isArray(schema[keyword])) for (const variant of schema[keyword]) schemaText(variant, parts);
  }
}

function normalizeName(name) {
  return String(name ?? "").trim().toLowerCase().replace(/[^a-z0-9_$]/g, "_");
}

function nameMatchesQuery(query, names) {
  const wanted = normalizeName(query);
  return names.some(name => {
    const candidate = normalizeName(name);
    return wanted === candidate || wanted.endsWith(`__${candidate}`) || wanted.endsWith(`_${candidate}`);
  });
}

function buildDocument(tool, index, prefix) {
  const prefixedName = `${prefix}_${tool.name}`;
  const localTerms = [...new Set(tokenize(tool.name))];
  const nameTerms = new Set(tokenize(`${prefixedName} ${tool.name}`));
  const descriptionTerms = new Set(tokenize(tool.description));
  const schemaParts = [];
  schemaText(tool.inputSchema ?? tool.input_schema, schemaParts);
  const schemaTerms = new Set(tokenize(schemaParts.join(" ")));
  return {
    tool,
    index,
    name: prefixedName,
    localName: tool.name,
    localTerms,
    nameTerms,
    descriptionTerms,
    schemaTerms,
  };
}

function scoreDocument(document, queries, queryTerms) {
  const exact = queries.some(query =>
    nameMatchesQuery(query, [document.localName, document.name]),
  );
  let covered = 0;
  let score = 0;
  for (const term of queryTerms) {
    const inName = document.nameTerms.has(term);
    const inDescription = document.descriptionTerms.has(term);
    const inSchema = document.schemaTerms.has(term);
    if (inName || inDescription || inSchema) covered += 1;
    score += (inName ? 5 : 0) + (inDescription ? 2 : 0) + (inSchema ? 1 : 0);
  }
  const strong = exact || (
    document.localTerms.length > 0 &&
    document.localTerms.every(term => queryTerms.has(term))
  );
  return { exact, strong, covered, score };
}

/// Deterministic keyword search over deferred tools: exact names first, then
/// the widest query coverage, then name/description/schema matches; ties keep
/// catalog order. Returns at most `limit` matches, with input schemas on up to
/// `TOOL_SEARCH_SCHEMA_MATCHES` strong matches.
export function searchTools(tools, prefix, input) {
  const query = typeof input?.query === "string" ? input.query.trim() : "";
  const extraQueries = Array.isArray(input?.queries)
    ? input.queries
    : typeof input?.queries === "string" ? [input.queries] : [];
  const queries = [query, ...extraQueries.map(value => String(value ?? "").trim())]
    .filter(Boolean);
  if (!queries.length) throw new Error("query must not be empty");
  const queryTerms = new Set(queries.flatMap(tokenize));
  if (!queryTerms.size) throw new Error("query must contain at least one word");

  const max = input?.limit === undefined ? TOOL_SEARCH_DEFAULT_LIMIT : Number(input.limit);
  if (!Number.isInteger(max) || max <= 0) throw new Error("limit must be a positive integer");
  const limit = Math.min(max, TOOL_SEARCH_MAX_LIMIT);

  const direct = new Set(CORE_TOOL_NAMES);
  const deferred = tools
    .filter(tool => tool && typeof tool.name === "string" && !direct.has(tool.name))
    .map((tool, index) => buildDocument(tool, index, prefix));

  const matches = deferred
    .map(document => ({ document, ...scoreDocument(document, queries, queryTerms) }))
    .filter(match => match.covered > 0 || match.exact)
    .sort((left, right) =>
      Number(right.exact) - Number(left.exact) ||
      right.covered - left.covered ||
      right.score - left.score ||
      left.document.index - right.document.index
    )
    .slice(0, limit);

  let schemasLeft = TOOL_SEARCH_SCHEMA_MATCHES;
  const results = matches.map(({ document, strong }) => {
    const result = {
      name: document.name,
      tool: document.localName,
      description: document.tool.description ?? "",
    };
    if (strong && schemasLeft > 0) {
      result.inputSchema = document.tool.inputSchema ?? document.tool.input_schema ?? { type: "object", properties: {} };
      schemasLeft -= 1;
    }
    return result;
  });
  return {
    queries,
    tools: results,
    note: results.length === 0
      ? `No deferred tool matched. Core tools are already registered directly; call them without ${TOOL_CALL_NAME}.`
      : results.some(result => !result.inputSchema)
        ? `Call a result with ${TOOL_CALL_NAME} {name, arguments}. Search a tool's exact name to include its input schema.`
        : `Call a result with ${TOOL_CALL_NAME} {name, arguments}.`,
  };
}

export function registeredToolName(prefix, name) {
  return `${prefix}_${name}`;
}

const BUILTIN_PREFIXES = ["crosspond", "zeron"];

function acceptedPrefixes(prefix) {
  return BUILTIN_PREFIXES.includes(prefix)
    ? [...new Set([prefix, ...BUILTIN_PREFIXES])]
    : [prefix];
}

export function resolveToolName(tools, prefix, input) {
  const raw = String(input ?? "").trim();
  if (!raw) return undefined;
  const byName = new Map(tools.map(tool => [tool.name, tool]));
  if (byName.has(raw)) return byName.get(raw);
  for (const alias of acceptedPrefixes(prefix)) {
    const markers = [
      `mcp__${alias}__`,
      `${alias}__`,
      `${alias}_`,
      `${alias}.`,
    ];
    for (const marker of markers) {
      if (raw.startsWith(marker)) {
        const bare = raw.slice(marker.length);
        if (byName.has(bare)) return byName.get(bare);
      }
    }
  }
  return undefined;
}

function toolSearchParameters() {
  return {
    type: "object",
    properties: {
      query: {
        type: "string",
        description: "What to search for among deferred tools: a tool name, words from its description, or a field name.",
      },
      queries: {
        type: "array",
        items: { type: "string" },
        description: "Optional several search queries combined into one deterministic search.",
      },
      limit: {
        type: "integer",
        minimum: 1,
        maximum: TOOL_SEARCH_MAX_LIMIT,
        default: TOOL_SEARCH_DEFAULT_LIMIT,
        description: `Maximum matches to return (default ${TOOL_SEARCH_DEFAULT_LIMIT}, at most ${TOOL_SEARCH_MAX_LIMIT}).`,
      },
    },
  };
}

function toolCallParameters() {
  return {
    type: "object",
    properties: {
      name: {
        type: "string",
        description: "The tool to call, with or without the server prefix (e.g. `create_plugin` or `crosspond_create_plugin`).",
      },
      tool: {
        type: "string",
        description: "Alias for `name`, accepted because models sometimes guess one or the other.",
      },
      arguments: {
        type: "object",
        description: "Arguments to pass to the tool; omit for an empty object.",
        additionalProperties: true,
      },
    },
    additionalProperties: true,
  };
}

function parseCallArguments(args) {
  const rawName = args?.name ?? args?.tool;
  if (typeof rawName !== "string" || !rawName.trim()) {
    throw new Error("tool_call needs a tool `name` (or `tool` alias)");
  }
  let value = args?.arguments ?? args?.args ?? {};
  if (typeof value === "string") {
    try {
      value = JSON.parse(value);
    } catch {
      throw new Error("tool_call `arguments` must be a JSON object");
    }
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("tool_call `arguments` must be an object");
  }
  return { name: rawName.trim(), arguments: value };
}

/// Entry cap for tool results on their way into Pi's session transcript. A
/// result over this many characters would be paid for on every later request
/// (measured: 1,533 results over 20k characters in 48h). Bigger results are
/// persisted whole by this extension and replaced by a head/tail preview with
/// a file pointer, so the model can page the file instead of re-running a tool
/// or re-reading a file into another huge transcript entry.
export const TOOL_RESULT_CAP_CHARS = 20_000;
export const TOOL_RESULT_PREVIEW_HEAD_CHARS = 4_000;
export const TOOL_RESULT_PREVIEW_TAIL_CHARS = 2_000;
export const TOOL_OUTPUT_DIR_ENV = "ZERON_TOOL_OUTPUT_DIR";
/// Pi's own read tool already caps at 50KB and has offset/limit continuation;
/// capping its result again would only make the model re-read the same file.
const READ_LIKE_TOOLS = new Set(["read", "read_file"]);

/// Stale-result pruning is cache-safe: it runs in one batch only on a cold
/// cache boundary (session start/resume or after compaction), protects the
/// newest 40k tokens, ignores tiny results, and only acts when it saves at
/// least 20k tokens. Between those boundaries the pruned prefix is fixed, so
/// later requests reuse the provider's prompt cache.
export const PRUNE_KEEP_RECENT_TOKENS = 40_000;
export const PRUNE_MIN_SAVINGS_TOKENS = 20_000;
export const PRUNE_MIN_TOKENS = 50;

function charCount(text) {
  let count = 0;
  for (const _ of String(text ?? "")) count += 1;
  return count;
}

function headChars(text, limit) {
  let out = "", index = 0;
  for (const ch of String(text ?? "")) {
    if (index++ >= limit) break;
    out += ch;
  }
  return out;
}

function tailChars(text, limit) {
  const value = String(text ?? "");
  const skip = Math.max(0, charCount(value) - limit);
  let index = 0, out = "";
  for (const ch of value) {
    if (index++ < skip) continue;
    out += ch;
  }
  return out;
}

function lineCount(text) {
  const value = String(text ?? "");
  if (!value) return 0;
  const trimmed = value.endsWith("\n") ? value.slice(0, -1) : value;
  return trimmed.split("\n").length;
}

function safeChatDir(chatId) {
  const raw = String(chatId ?? "");
  if (!raw) return "_";
  let out = "";
  for (const byte of Buffer.from(raw, "utf8")) {
    const ch = String.fromCharCode(byte);
    if ((byte >= 48 && byte <= 57) || (byte >= 65 && byte <= 90) || (byte >= 97 && byte <= 122) || ch === "-" || ch === "_") {
      out += ch;
    } else {
      out += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
    }
  }
  return out || "_";
}

export function storeToolOutput(outputDir, chatId, toolName, text) {
  const dir = path.join(outputDir, safeChatDir(chatId));
  mkdirSync(dir, {recursive: true});
  const id = randomUUID().replaceAll("-", "");
  const file = path.join(dir, `${id}.txt`);
  const temp = path.join(dir, `.${id}.tmp`);
  writeFileSync(temp, text, {encoding: "utf8", mode: 0o600});
  try { chmodSync(temp, 0o600); } catch {}
  try {
    renameSync(temp, file);
  } catch (error) {
    try { rmSync(temp, {force: true}); } catch {}
    throw error;
  }
  return {id, path: file, bytes: Buffer.byteLength(text, "utf8"), chars: charCount(text), lines: lineCount(text)};
}

export function toolResultPreview(text, stored) {
  const total = charCount(text);
  const head = headChars(text, TOOL_RESULT_PREVIEW_HEAD_CHARS);
  const tail = tailChars(text, TOOL_RESULT_PREVIEW_TAIL_CHARS);
  const omitted = Math.max(0, total - TOOL_RESULT_PREVIEW_HEAD_CHARS - TOOL_RESULT_PREVIEW_TAIL_CHARS);
  const marker = `… [${omitted} chars omitted: full output saved at ${stored.path} (${stored.bytes} bytes, ${stored.lines} lines). ` +
    "Read it in chunks with offset/limit; do not re-run the tool or cat the whole file.]";
  return tail ? `${head}\n${marker}\n${tail}` : `${head}\n${marker}`;
}

function jsonLength(value) {
  if (value === undefined) return 0;
  try { return JSON.stringify(value).length; } catch { return 0; }
}

/// The `tool_result` patch for one Pi tool call, or `undefined` when the
/// result is normal (or a read tool result that must not be capped again).
export function capToolResultPayload(event, outputDir, chatId = "local") {
  if (!outputDir || !event || READ_LIKE_TOOLS.has(event.toolName)) return undefined;
  const content = Array.isArray(event.content) ? event.content : [];
  const texts = content.filter(block => block?.type === "text" && typeof block.text === "string");
  if (!texts.length) return undefined;
  const full = texts.map(block => block.text).join("\n");
  if (charCount(full) <= TOOL_RESULT_CAP_CHARS) return undefined;
  const stored = storeToolOutput(outputDir, chatId, event.toolName, full);
  const images = content.filter(block => block?.type === "image");
  const result = {content: [{type: "text", text: toolResultPreview(full, stored)}, ...images]};
  if (jsonLength(event.details) <= TOOL_RESULT_CAP_CHARS) {
    if (event.details !== undefined) result.details = event.details;
  } else {
    result.details = {truncated: true, outputPath: stored.path, bytes: stored.bytes, lines: stored.lines};
  }
  return result;
}

function contentChars(content) {
  if (typeof content === "string") return content.length;
  if (!Array.isArray(content)) return 0;
  let chars = 0;
  for (const part of content) {
    if (typeof part?.text === "string") chars += part.text.length;
    else if (typeof part?.thinking === "string") chars += part.thinking.length;
    else if (part?.type === "toolCall") {
      try { chars += JSON.stringify(part.arguments ?? {}).length; } catch {}
    }
  }
  return chars;
}

function messageTokens(message) {
  return Math.ceil(contentChars(message?.content) / 4);
}

function toolResultTokens(message) {
  if (message?.role !== "toolResult") return 0;
  if (typeof message.content === "string") return Math.ceil(message.content.length / 4);
  if (!Array.isArray(message.content)) return 0;
  let chars = 0;
  for (const part of message.content) {
    if (part?.type === "text" && typeof part.text === "string") chars += part.text.length;
  }
  return Math.ceil(chars / 4);
}

/// Apply stored `[toolCallId, marker]` replacements to a message list without
/// touching the persisted session or recent messages.
export function applyToolResultReplacements(messages, replacements) {
  if (!Array.isArray(messages)) return {messages, changed: false};
  const map = replacements instanceof Map ? replacements : new Map(replacements ?? []);
  if (!map.size) return {messages, changed: false};
  let changed = false;
  const next = messages.map(message => {
    if (message?.role !== "toolResult" || !map.has(message.toolCallId)) return message;
    const marker = map.get(message.toolCallId);
    const content = Array.isArray(message.content)
      ? message.content
      : typeof message.content === "string" ? [{type: "text", text: message.content}] : [];
    const images = content.filter(part => part?.type === "image");
    const text = content.filter(part => part?.type === "text");
    if (text.length === 1 && text[0].text === marker && images.length === content.length - 1) {
      return message;
    }
    changed = true;
    return {...message, content: [{type: "text", text: marker}, ...images]};
  });
  return {messages: changed ? next : messages, changed};
}

/// OpenCode-style stale tool-result pruning, batched on cache-cold boundaries.
/// Returns the transformed messages plus the exact replacements to remember.
export function pruneStaleToolResults(messages, options = {}) {
  if (!Array.isArray(messages)) return {messages, changed: false, replacements: [], savedTokens: 0};
  const keepRecentTokens = options.keepRecentTokens ?? PRUNE_KEEP_RECENT_TOKENS;
  const minSavingsTokens = options.minSavingsTokens ?? PRUNE_MIN_SAVINGS_TOKENS;
  const minTokens = options.minTokens ?? PRUNE_MIN_TOKENS;
  let accumulated = 0;
  let cutoff = 0;
  for (let index = messages.length - 1; index >= 0; index--) {
    accumulated += messageTokens(messages[index]);
    cutoff = index;
    if (accumulated >= keepRecentTokens) break;
  }
  const replacements = [];
  let savedTokens = 0;
  for (let index = 0; index < cutoff; index++) {
    const message = messages[index];
    if (message?.role !== "toolResult" || typeof message.toolCallId !== "string") continue;
    const tokens = toolResultTokens(message);
    if (tokens < minTokens) continue;
    replacements.push([message.toolCallId, `[Output truncated - ${tokens} tokens]`]);
    savedTokens += tokens;
  }
  if (savedTokens < minSavingsTokens) {
    return {messages, changed: false, replacements: [], savedTokens: 0};
  }
  const map = new Map(replacements);
  const applied = applyToolResultReplacements(messages, map);
  return {messages: applied.messages, changed: applied.changed, replacements, savedTokens};
}

export default function (pi) {
  const config = JSON.parse(process.env.ZERON_PI_MCP);
  const prefix = config.name;
  const display = BUILTIN_PREFIXES.includes(prefix) ? "Crosspond" : prefix;
  const outputDir = config.env?.[TOOL_OUTPUT_DIR_ENV] ||
    (config.env?.ZERON_DATA_DIR ? path.join(config.env.ZERON_DATA_DIR, "tool-outputs") : undefined);
  const chatId = config.env?.ZERON_CHAT_ID || "local";
  const pruned = new Map();
  let coldCache = true;
  let child, lines, nextId = 0, connecting, stopped = false;
  let catalog = [];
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
    fail(new Error("Crosspond MCP connection closed"));
    owned?.kill();
  }
  /// Send on one child without connecting: `connect` uses this for its own
  /// handshake, and `rpc` only after the connection is ready.
  function send(target, method, params, signal) {
    if (!target?.stdin?.writable) return Promise.reject(new Error("Crosspond MCP is not connected"));
    if (signal?.aborted) return Promise.reject(new Error("Crosspond MCP request cancelled"));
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
        reject(new Error("Crosspond MCP request cancelled"));
      };
      const bound = method === "tools/call" ? toolCallBound(params) : 15_000;
      const timer = setTimeout(() => {
        cleanup();
        reject(
          method === "tools/call"
            ? new Error(toolCallTimeoutMessage(params, bound))
            : new Error(`Crosspond MCP ${method} timed out`),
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
    if (stopped) return Promise.reject(new Error("Crosspond MCP is not connected"));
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
        owned.on("exit", () => broken(new Error("Crosspond MCP server exited")));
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
        if (child !== owned) throw new Error("Crosspond MCP connection closed");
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
    if (signal?.aborted) return Promise.reject(new Error("Crosspond MCP request cancelled"));
    await connect();
    return send(child, method, params, signal);
  }
  async function callTool(name, args, signal) {
    const result = await rpc("tools/call", {name, arguments: args ?? {}}, signal);
    if (result.isError) {
      throw new Error(result.content?.filter(c => c.type === "text").map(c => c.text).join("\n") || "Crosspond tool failed");
    }
    return {content: result.content, details: result.structuredContent ?? {}};
  }
  function registerDirect(tool) {
    pi.registerTool({
      name: registeredToolName(prefix, tool.name),
      label: `${display}: ${tool.name}`,
      description: tool.description,
      parameters: tool.inputSchema,
      async execute(_id, args, signal) {
        return callTool(tool.name, args, signal);
      },
    });
  }
  function registerDiscoveryTools() {
    pi.registerTool({
      name: registeredToolName(prefix, TOOL_SEARCH_NAME),
      label: `${display}: search deferred tools`,
      description:
        `Search ${display}'s deferred tools by name, description or schema field. ` +
        `Core tools are already registered directly; the rest (plugins, themes, automations, ` +
        `browser, visuals, settings, collaboration tools and others) are reached by searching here and ` +
        `calling the result with ${registeredToolName(prefix, TOOL_CALL_NAME)}. ` +
        `Returns up to \`limit\` deterministic matches; exact names and strong matches include the input schema.`,
      parameters: toolSearchParameters(),
      execute(_id, args) {
        const result = searchTools(catalog, prefix, args ?? {});
        return {
          content: [{type: "text", text: JSON.stringify(result)}],
          details: result,
        };
      },
    });
    pi.registerTool({
      name: registeredToolName(prefix, TOOL_CALL_NAME),
      label: `${display}: call a tool`,
      description:
        `Call a ${display} tool by name with \`arguments\`, including deferred tools found with ` +
        `${registeredToolName(prefix, TOOL_SEARCH_NAME)}. \`name\` accepts the tool name with or without ` +
        `the \`${prefix}_\` prefix; \`tool\` is an alias for \`name\`. Arguments, cancellation, errors and ` +
        `timeouts are the same as for a directly registered tool.`,
      parameters: toolCallParameters(),
      async execute(_id, args, signal) {
        const parsed = parseCallArguments(args);
        const target = resolveToolName(catalog, prefix, parsed.name);
        if (!target) {
          throw new Error(
            `No ${display} tool named \`${parsed.name}\`. Search for it with ${registeredToolName(prefix, TOOL_SEARCH_NAME)}.`,
          );
        }
        return callTool(target.name, parsed.arguments, signal);
      },
    });
  }
  if (outputDir) {
    pi.on("tool_result", async event => {
      try {
        return capToolResultPayload(event, outputDir, chatId);
      } catch {
        // Never fail a tool call because the store could not write; fall back
        // to the result as the tool returned it.
        return undefined;
      }
    });
    pi.on("context", async event => {
      if (!Array.isArray(event.messages)) return undefined;
      const applied = applyToolResultReplacements(event.messages, pruned);
      let messages = applied.messages;
      let changed = applied.changed;
      if (coldCache) {
        coldCache = false;
        const now = pruneStaleToolResults(messages);
        if (now.changed) {
          messages = now.messages;
          changed = true;
          for (const [id, marker] of now.replacements) pruned.set(id, marker);
        }
      }
      return changed ? {messages} : undefined;
    });
    pi.on("session_compact", () => {
      coldCache = true;
    });
  }
  pi.on("session_start", async () => {
    stopped = false;
    pruned.clear();
    coldCache = true;
    close();
    try {
      await connect();
      const {tools} = await rpc("tools/list", {});
      catalog = Array.isArray(tools) ? tools.filter(tool => tool && typeof tool.name === "string") : [];
      const core = new Set(CORE_TOOL_NAMES);
      for (const tool of catalog) {
        if (core.has(tool.name)) registerDirect(tool);
      }
      registerDiscoveryTools();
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
