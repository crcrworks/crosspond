import assert from 'node:assert/strict';
import {createInterface} from 'node:readline';

if (process.argv[2] === 'server') {
  createInterface({input: process.stdin}).on('line', line => {
    const msg = JSON.parse(line);
    let result;
    if (msg.method === 'initialize') result = {protocolVersion: '2024-11-05', capabilities: {tools:{}}, serverInfo: {name:'test',version:'1'}};
    else if (msg.method === 'tools/list') result = {tools:['whoami','create_chat','create_chats','read_chat','send_message','wait_for_turn'].map(name => ({name,description:'Zeron delegation',inputSchema:{type:'object',properties:{mode:{type:'string'}}}}))};
    else if (msg.method === 'tools/call') {
      if (msg.params.arguments.mode === 'hang') return;
      if (msg.params.arguments.mode === 'crash') process.exit(1);
      result = {content:[{type:'text',text:process.env.ZERON_CHAT_ID}], isError:msg.params.arguments.mode === 'error'};
    } else return;
    process.stdout.write(JSON.stringify({jsonrpc:'2.0', id:msg.id, result})+'\n');
  });
} else {
  const {default: extension, toolCallBound, toolCallTimeoutMessage, TOOL_CALL_FALLBACK_MS} = await import(process.argv[2]);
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
  for (const chat of ['first', 'second']) {
    process.env.ZERON_PI_MCP = JSON.stringify({name:'zeron',command:process.execPath,args:[process.argv[1],'server'],env:{ZERON_CHAT_ID:chat}});
    const handlers = {}, tools = {};
    extension({on:(event,fn)=>handlers[event]=fn,registerTool:tool=>tools[tool.name]=tool});
    try {
      await handlers.session_start();
      for (const name of ['create_chat','create_chats','read_chat','send_message','wait_for_turn']) {
        assert.equal((await tools[`zeron_${name}`].execute('delegation',{})).content[0].text, chat);
      }
      const tool = tools.zeron_whoami;
      assert.equal(tool.parameters.type,'object');
      const result = await tool.execute('call',{});
      assert.equal(result.content[0].text,chat);
      await assert.rejects(tool.execute('call',{mode:'error'}), new RegExp(chat));
      const controller = new AbortController();
      const waiting = tool.execute('call',{mode:'hang'},controller.signal);
      controller.abort();
      await assert.rejects(waiting,/cancelled/);
      await assert.rejects(tool.execute('call',{mode:'crash'}),/exited/);
      // A dead child does not take the session with it: the next call spawns
      // and initializes a fresh one, without waiting for a session_start.
      assert.equal((await tools.zeron_whoami.execute('call',{})).content[0].text,chat);
      assert.equal((await tools.zeron_create_chat.execute('call',{})).content[0].text,chat);
      assert.equal(handlers.message_end, undefined, "native RPC reports provider failures directly");
      // Restarting the session must not let an old child's exit fail new RPCs.
      await handlers.session_start();
      assert.equal((await tools.zeron_whoami.execute('call',{})).content[0].text,chat);
    } finally { handlers.session_shutdown(); }
    await assert.rejects(tools.zeron_whoami.execute('call',{}),/not connected/);
  }
}
