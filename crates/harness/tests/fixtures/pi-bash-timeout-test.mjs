import assert from 'node:assert/strict';

const {
  default: extension,
  DEFAULT_BASH_TIMEOUT_SECS,
  MAIN_CHAT_BASH_TIMEOUT_SECS,
  MAIN_CHAT_TIMEOUT_NOTICE,
} = await import(process.argv[2]);

assert.ok(Number.isInteger(DEFAULT_BASH_TIMEOUT_SECS));
assert.equal(DEFAULT_BASH_TIMEOUT_SECS, 600);
assert.equal(MAIN_CHAT_BASH_TIMEOUT_SECS, 30);
assert.match(MAIN_CHAT_TIMEOUT_NOTICE, /thread/);
assert.match(MAIN_CHAT_TIMEOUT_NOTICE, /automation/);

function hooks(context) {
  const handlers = {};
  extension({on: (event, handler) => { handlers[event] = handler; }}, context);
  return handlers;
}

async function run(handlers, input, toolName = 'bash') {
  const event = {toolName, input};
  await handlers.tool_call(event);
  return event.input;
}

// Main chat: an omitted timeout gets 30 s.
const main = hooks('main');
assert.equal(typeof main.tool_call, 'function', 'extension registers a tool_call hook');
assert.equal(typeof main.tool_result, 'function', 'main registers a tool_result hook');
const mainOmitted = await run(main, {command: 'sleep 3600'});
assert.equal(mainOmitted.timeout, 30);
assert.deepEqual(Object.keys(mainOmitted).sort(), ['command', 'timeout']);

// Main chat preserves an explicit timeout exactly, whether longer or shorter.
assert.equal((await run(main, {command: 'cargo test', timeout: 3600})).timeout, 3600);
assert.equal((await run(main, {command: 'ls', timeout: 5})).timeout, 5);

// Thread: an omitted timeout gets 600 s.
const thread = hooks('thread');
const threadOmitted = await run(thread, {command: 'cargo test'});
assert.equal(threadOmitted.timeout, 600);

// Unknown context keeps the legacy fallback 600 s.
const unknown = hooks(undefined);
assert.equal((await run(unknown, {command: 'ls'})).timeout, 600);

// Other tools are left untouched.
assert.deepEqual(await run(main, {command: 'anything'}, 'read'), {command: 'anything'});

// The 30 s timeout result carries the bot-facing notice and keeps the output.
const original = [
  {type: 'text', text: 'partial build output'},
  {type: 'text', text: 'Command timed out after 30 seconds'},
];
const timedOut = await main.tool_result({
  toolName: 'bash',
  input: {command: 'cargo build'},
  content: original,
  isError: true,
});
assert.ok(timedOut && Array.isArray(timedOut.content));
assert.equal(timedOut.content.length, 3);
assert.equal(timedOut.content[0].text, 'partial build output');
assert.ok(timedOut.content[2].text.includes(MAIN_CHAT_TIMEOUT_NOTICE));
assert.ok(timedOut.content[2].text.includes('automation'));
assert.ok(timedOut.content[2].text.includes('thread: child'));
assert.ok(timedOut.content[2].text.includes('may already have changed'));

// A non-timeout result is unchanged, and a timed-out bash in a thread gets no
// main-chat guidance.
assert.equal(await main.tool_result({toolName: 'bash', content: [{type: 'text', text: 'ok'}]}), undefined);
assert.equal(await thread.tool_result({toolName: 'bash', content: original}), undefined);
