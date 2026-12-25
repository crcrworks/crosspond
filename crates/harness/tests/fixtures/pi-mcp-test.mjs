import assert from 'node:assert/strict';
import {mkdtempSync, readFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {createInterface} from 'node:readline';

const TOOLS = [
  ['whoami', 'Which chat and device this server speaks for.', {type: 'object', properties: {}}],
  ['create_chat', 'Create a child chat to delegate work to.', {type: 'object', properties: {mode: {type: 'string'}, prompt: {type: 'string'}}}],
  ['create_chats', 'Create several child chats at once.', {type: 'object', properties: {mode: {type: 'string'}}}],
  ['read_chat', 'Read a chat transcript as plain messages.', {type: 'object', properties: {mode: {type: 'string'}}}],
  ['send_message', 'Send a message to a chat.', {type: 'object', properties: {mode: {type: 'string'}}}],
  ['wait_for_turn', 'Block until a chat turn settles.', {type: 'object', properties: {mode: {type: 'string'}}}],
  ['create_plugin', 'Create a Crosspond plugin on this device.', {
    type: 'object',
    properties: {id: {type: 'string', description: 'Plugin folder id.'}, name: {type: 'string'}},
    required: ['id', 'name'],
  }],
  ['show_visual', 'Show a visual in this chat with a Luau script.', {
    type: 'object',
    properties: {script: {type: 'string', description: 'The Luau script.'}},
    required: ['script'],
  }],
  ['automation', 'A standing wiring that wakes you on a schedule or an event.', {
    type: 'object',
    properties: {action: {type: 'string'}, name: {type: 'string'}},
    required: ['action'],
  }],
  ['browser', 'Operate Crosspond browser tabs one step at a time.', {
    type: 'object',
    properties: {action: {type: 'string'}},
  }],
];

if (process.argv[2] === 'server') {
  createInterface({input: process.stdin}).on('line', line => {
    const msg = JSON.parse(line);
    let result;
    if (msg.method === 'initialize') result = {protocolVersion: '2024-11-05', capabilities: {tools:{}}, serverInfo: {name:'test',version:'1'}};
    else if (msg.method === 'tools/list') result = {tools: TOOLS.map(([name, description, inputSchema]) => ({name, description, inputSchema}))};
    else if (msg.method === 'tools/call') {
      if (msg.params.arguments?.mode === 'hang') return;
      if (msg.params.arguments?.mode === 'crash') process.exit(1);
      result = {content:[{type:'text',text:process.env.ZERON_CHAT_ID}], isError:msg.params.arguments?.mode === 'error'};
    } else return;
    process.stdout.write(JSON.stringify({jsonrpc:'2.0', id:msg.id, result})+'\n');
  });
} else {
  const {
    default: extension, toolCallBound, toolCallTimeoutMessage, TOOL_CALL_FALLBACK_MS, CORE_TOOL_NAMES, searchTools,
    capToolResultPayload, pruneStaleToolResults, TOOL_RESULT_CAP_CHARS,
  } = await import(process.argv[2]);
  // The transport bound follows the call's own `timeout_secs` (issue #390): a
  // wait the schema accepts up to 3600 s must not be cut by the bridge, and a
  // call that names nothing keeps the old fallback.
  assert.equal(toolCallBound({arguments: {}}), TOOL_CALL_FALLBACK_MS);
  assert.equal(toolCallBound({arguments: {timeout_secs: 1200}}), 1200_000 + 30_000);
  assert.equal(toolCallBound({arguments: {timeout_secs: "900"}}), 900_000 + 30_000);
  assert.equal(toolCallBound({arguments: {timeout_secs: 0}}), TOOL_CALL_FALLBACK_MS);
  // A batch waits for its longest request, whichever order they came in.
  assert.equal(toolCallBound({arguments: {requests: [{timeout_secs: 30}, {timeout_secs: 600}]}}), 600_000 + 30_000);
  assert.equal(toolCallBound({arguments: {timeout_secs: 60, requests: [{timeout_secs: 900}]}}), 900_000 + 30_000);
  // What a bot reads names the bound it waited and points at get_chat.
  const cut = toolCallTimeoutMessage({name: 'wait_for_turn'}, 900_000 + 30_000);
  assert.match(cut, /wait_for_turn/);
  assert.match(cut, /930 s/);
  assert.match(cut, /get_chat/);

  // Issue #691: only the curated core tools are direct; everything else is
  // deferred behind tool_search / tool_call, and search is deterministic.
  assert.ok(CORE_TOOL_NAMES.includes('create_chat'));
  assert.ok(!CORE_TOOL_NAMES.includes('create_plugin'));
  const fixtures = TOOLS.map(([name, description, inputSchema]) => ({name, description, inputSchema}));
  const searched = searchTools(fixtures, 'zeron', {query: 'create plugin'});
  assert.equal(searched.tools[0].name, 'zeron_create_plugin');
  assert.equal(searched.tools[0].tool, 'create_plugin');
  assert.equal(searched.tools[0].inputSchema.properties.id.type, 'string');
  const exact = searchTools(fixtures, 'zeron', {query: 'zeron_show_visual'});
  assert.equal(exact.tools[0].name, 'zeron_show_visual');
  assert.deepEqual(exact.tools[0].inputSchema.required, ['script']);
  const directOnly = searchTools(fixtures, 'zeron', {query: 'whoami'});
  assert.equal(directOnly.tools.length, 0);
  assert.match(directOnly.note, /already registered directly/);
  const limited = searchTools(fixtures, 'zeron', {query: 'crosspond', limit: 1});
  assert.equal(limited.tools.length, 1);
  assert.equal(searchTools(fixtures, 'zeron', {query: 'crosspond', limit: 1}).tools[0].name, limited.tools[0].name);
  assert.throws(() => searchTools(fixtures, 'zeron', {query: ''}), /query must not be empty/);
  assert.throws(() => searchTools(fixtures, 'zeron', {query: 'plugin', limit: 0}), /limit must be a positive integer/);

  // Entry cap: normal results are untouched; reads are skipped so Pi's own
  // read tool cannot loop; a huge result becomes a preview + pointer, and the
  // pointer's file holds the exact full output.
  const capDir = mkdtempSync(path.join(tmpdir(), 'zeron-pi-cap-'));
  assert.equal(capToolResultPayload({toolName: 'bash', content: [{type: 'text', text: 'short'}]}, capDir, 'chat'), undefined);
  const huge = '0123456789'.repeat(Math.ceil((TOOL_RESULT_CAP_CHARS + 500) / 10));
  assert.equal(capToolResultPayload({toolName: 'read', content: [{type: 'text', text: huge}]}, capDir, 'chat'), undefined);
  const capped = capToolResultPayload({
    toolName: 'bash',
    content: [{type: 'text', text: huge}, {type: 'image', mimeType: 'image/png', data: 'aGVsbG8='}],
    details: {ok: true},
    structuredContent: {text: huge},
  }, capDir, 'chat');
  assert.ok(capped);
  const preview = capped.content[0].text;
  assert.match(preview, /saved at /);
  assert.match(preview, /do not re-run the tool/);
  assert.ok(preview.length < TOOL_RESULT_CAP_CHARS);
  assert.equal(capped.content[1].type, 'image');
  assert.equal(capped.structuredContent, undefined);
  assert.deepEqual(capped.details, {ok: true});
  const savedPath = /saved at (.+?) \(\d+ bytes/.exec(preview)[1];
  assert.equal(readFileSync(savedPath, 'utf8'), huge);

  // Cache-safe stale pruning: below the savings threshold nothing changes;
  // old huge tool results are cleared in one batch, recent ones preserved.
  const oldHuge = 'o'.repeat(100_000); // ~25k tokens each
  const oldMessages = [
    {role: 'toolResult', toolCallId: 'old-1', toolName: 'bash', content: [{type: 'text', text: oldHuge}], isError: false},
    {role: 'toolResult', toolCallId: 'old-2', toolName: 'bash', content: [{type: 'text', text: oldHuge}], isError: false},
    {role: 'toolResult', toolCallId: 'old-3', toolName: 'bash', content: [{type: 'text', text: oldHuge}], isError: false},
    {role: 'assistant', content: [{type: 'text', text: 'r'.repeat(240_000)}]},
    {role: 'toolResult', toolCallId: 'recent', toolName: 'bash', content: [{type: 'text', text: 'small recent'}]},
  ];
  assert.equal(pruneStaleToolResults(oldMessages, {minSavingsTokens: 1_000_000}).changed, false);
  const pruned = pruneStaleToolResults(oldMessages);
  assert.equal(pruned.changed, true);
  assert.ok(pruned.savedTokens >= 20_000);
  assert.equal(pruned.messages[0].content[0].text, '[Output truncated - 25000 tokens]');
  assert.equal(pruned.messages[4].content[0].text, 'small recent');
  // Tiny results are not worth clearing.
  const tiny = pruneStaleToolResults([
    {role: 'toolResult', toolCallId: 'tiny', content: [{type: 'text', text: 't'.repeat(100)}]},
    {role: 'assistant', content: [{type: 'text', text: 'r'.repeat(240_000)}]},
  ], {minSavingsTokens: 1});
  assert.equal(tiny.changed, false);

  for (const chat of ['first', 'second']) {
    process.env.ZERON_PI_MCP = JSON.stringify({name:'zeron',command:process.execPath,args:[process.argv[1],'server'],env:{ZERON_CHAT_ID:chat,ZERON_TOOL_OUTPUT_DIR:capDir}});
    const handlers = {}, tools = {};
    extension({on:(event,fn)=>handlers[event]=fn,registerTool:tool=>tools[tool.name]=tool});
    try {
      await handlers.session_start();
      // The registered hook caps oversized results for this chat; the context
      // hook applies its remembered pruning stably on later requests.
      const hooked = await handlers.tool_result({toolName:'bash',content:[{type:'text',text:'z'.repeat(25000)}],isError:false});
      assert.ok(hooked && hooked.content[0].text.includes('saved at'));
      assert.equal(typeof handlers.context, 'function');
      const firstContext = await handlers.context({messages: oldMessages});
      assert.equal(firstContext.messages[0].content[0].text, '[Output truncated - 25000 tokens]');
      const secondContext = await handlers.context({messages: oldMessages});
      assert.deepEqual(secondContext.messages, firstContext.messages, 'stable prefix across later requests');
      // Existing direct tools remain directly registered, so their
      // discoverability does not depend on search.
      for (const name of ['whoami','create_chat','create_chats','read_chat','send_message','wait_for_turn']) {
        assert.equal((await tools[`zeron_${name}`].execute('delegation',{})).content[0].text, chat);
      }
      assert.equal(tools.zeron_create_plugin, undefined, 'deferred tool is not registered directly');
      assert.equal(tools.zeron_show_visual, undefined, 'deferred visual is not registered directly');
      assert.ok(tools.zeron_tool_search, 'discovery search is directly registered');
      assert.ok(tools.zeron_tool_call, 'deferred call router is directly registered');
      assert.equal(tools.zeron_tool_search.parameters.type, 'object');
      assert.equal(tools.zeron_tool_call.parameters.type, 'object');

      const found = await tools.zeron_tool_search.execute('search', {query: 'create plugin'});
      const foundPayload = JSON.parse(found.content[0].text);
      assert.equal(foundPayload.tools[0].name, 'zeron_create_plugin');
      assert.equal(foundPayload.tools[0].inputSchema.properties.id.type, 'string');
      assert.equal(found.details.tools[0].name, 'zeron_create_plugin');
      const byToolAlias = await tools.zeron_tool_search.execute('search', {queries: ['standalone wiring automation']});
      assert.ok(JSON.parse(byToolAlias.content[0].text).tools.some(tool => tool.name === 'zeron_automation'));

      // tool_call accepts the bare name and the registered name, preserves
      // the server call/error/cancel/reconnect path, and rejects unknown tools.
      assert.equal((await tools.zeron_tool_call.execute('call', {name: 'create_plugin', arguments: {id: 'x', name: 'X'}})).content[0].text, chat);
      assert.equal((await tools.zeron_tool_call.execute('call', {tool: 'zeron_create_plugin', arguments: {}})).content[0].text, chat);
      assert.equal((await tools.zeron_tool_call.execute('call', {name: 'zeron_whoami', arguments: {}})).content[0].text, chat);
      await assert.rejects(
        tools.zeron_tool_call.execute('call', {name: 'create_plugin', arguments: {mode: 'error'}}),
        new RegExp(chat),
      );
      await assert.rejects(tools.zeron_tool_call.execute('call', {name: 'does_not_exist'}), /No Crosspond tool named/);
      await assert.rejects(tools.zeron_tool_call.execute('call', {}), /needs a tool `name`/);
      await assert.rejects(tools.zeron_tool_call.execute('call', {name: 'create_plugin', arguments: []}), /must be an object/);
      const controller = new AbortController();
      const waiting = tools.zeron_tool_call.execute('call', {name: 'create_plugin', arguments: {mode: 'hang'}}, controller.signal);
      controller.abort();
      await assert.rejects(waiting, /cancelled/);

      const tool = tools.zeron_whoami;
      assert.equal(tool.parameters.type,'object');
      const result = await tool.execute('call',{});
      assert.equal(result.content[0].text,chat);
      await assert.rejects(tool.execute('call',{mode:'error'}), new RegExp(chat));
      const directController = new AbortController();
      const directWaiting = tool.execute('call',{mode:'hang'},directController.signal);
      directController.abort();
      await assert.rejects(directWaiting,/cancelled/);
      await assert.rejects(tool.execute('call',{mode:'crash'}),/exited/);
      // A dead child does not take the session with it: the next call spawns
      // and initializes a fresh one, without waiting for a session_start.
      assert.equal((await tools.zeron_whoami.execute('call',{})).content[0].text,chat);
      assert.equal((await tools.zeron_create_chat.execute('call',{})).content[0].text,chat);
      assert.equal((await tools.zeron_tool_call.execute('call',{name:'create_plugin',arguments:{}})).content[0].text,chat);
      assert.equal(handlers.message_end, undefined, "native RPC reports provider failures directly");
      // Restarting the session must not let an old child's exit fail new RPCs.
      await handlers.session_start();
      assert.equal((await tools.zeron_whoami.execute('call',{})).content[0].text,chat);
      assert.equal((await tools.zeron_tool_call.execute('call',{name:'show_visual',arguments:{script:'return nil'}})).content[0].text,chat);
    } finally { handlers.session_shutdown(); }
    await assert.rejects(tools.zeron_whoami.execute('call',{}),/not connected/);
  }
}
