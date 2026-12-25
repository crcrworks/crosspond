import assert from 'node:assert/strict';

const {default: extension, DEFAULT_BASH_TIMEOUT_SECS} = await import(process.argv[2]);

assert.ok(Number.isInteger(DEFAULT_BASH_TIMEOUT_SECS));
assert.ok(DEFAULT_BASH_TIMEOUT_SECS >= 600 && DEFAULT_BASH_TIMEOUT_SECS <= 900);

const handlers = {};
extension({on: (event, handler) => { handlers[event] = handler; }});
assert.equal(typeof handlers.tool_call, 'function', 'extension registers a tool_call hook');

async function run(input, toolName = 'bash') {
  const event = {toolName, input};
  await handlers.tool_call(event);
  return event.input;
}

// An omitted timeout gets the finite default.
const omitted = await run({command: 'sleep 3600'});
assert.equal(omitted.timeout, DEFAULT_BASH_TIMEOUT_SECS);
assert.deepEqual(Object.keys(omitted).sort(), ['command', 'timeout']);

// An explicit timeout is preserved exactly, whether longer or shorter.
assert.equal((await run({command: 'cargo test', timeout: 3600})).timeout, 3600);
assert.equal((await run({command: 'ls', timeout: 5})).timeout, 5);

// Other tools are left untouched.
assert.deepEqual(await run({command: 'anything'}, 'read'), {command: 'anything'});
