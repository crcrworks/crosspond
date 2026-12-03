# 0054 — A tool of another context says where it appears

Date: 2026-12-03
Status: accepted

## Context

A bot's tools depend on the context it runs in: `offered` withholds the
collaboration tools outside a collaboration thread, the task workflow tools
outside a bot's workspace, `wait_on_background` on a runtime that never wakes
its agent, and so on. That is deliberate — a tool that cannot succeed is not
offered.

What was missing is what the model is told about the gap. A bot's own
conversation is told about collaboration threads by name (`OTHER_BOTS` names
`collaboration_say`, `collaboration_decline`, `collaboration_close`), yet its
list offers only `start_collaboration`. Issue #271's evidence is the Tester
bot's devin session (2026-12-02 05:34): the prompt named the tool, the
conversation's list had no such tool, and the bot spent eight calls before its
first useful one discovering the surface —

1. `mcp_list_tools` — the complete 74-tool listing, 124,416 bytes, which devin
   wrote to `devin-overflows-501/d1799d32/content.txt` and showed truncated;
2. three `grep`s and a `read` of that file, looking for
   `"name": "collaboration_say"` — which is not there, because the server
   correctly does not offer it here;
3. two `exec`s;
4. `list_bots`;
5. finally `start_collaboration`, 47 seconds in.

The session's own log shows the wrong conclusion being reasoned from the file
the listing was written to, not from the tools. Calling `collaboration_say`
anyway answered `unknown tool`, which reads as "this feature is gone" rather
than "not in this context".

So the surface was technically right and practically unreadable: a listing too
long for a harness's tool output, and a filtered tool indistinguishable from a
missing one.

## Decision

**The tool list is the whole surface for the context it is offered in, and a
tool that belongs elsewhere says where.**

- `describe_tool` is offered everywhere. With no `name` it returns the names
  this chat is offered plus `elsewhere`: every built-in tool this context is
  *not* offered, each with the rule for where it appears. With a `name` it
  returns that tool's full declaration, `offered`, and `appears`. It answers in
  one small reply (4 KB for the names of a bot's 75-tool surface; 3.5 KB for a
  full declaration) instead of a listing a harness may truncate.
- The rules are one source: `tools::appears_rule` matches the tool constants
  that `offered` filters on to the sentence describing where they appear, and
  `every_filtered_tool_says_where_it_appears` fails if a filtered tool has no
  rule or a rule describes no filtered tool. The filter and the words cannot
  drift apart.
- A `tools/call` for a built-in this context is not offered answers where it
  appears, as an `isError` result, instead of `unknown tool`. Names that are no
  tool at all keep `unknown tool`.
- The prompt says the same thing: `initialize`'s instructions state that a tool
  its instructions name but its list lacks belongs to another context, and
  `OTHER_BOTS` says which of the collaboration tools are in the bot's own
  conversation and which appear inside the thread.

## Consequences

A bot that reads its prompt now knows the split before it calls anything, and
one that still wants a schema spends one call for one declaration. The discovery
loop this issue measured is not reachable through any of the three paths the bot
used: the listing is never required, the overflow file has nothing the answer
does not, and a filtered tool is never `unknown`.

The listing grows by one tool. It stays large on the bot surface (~95 KB compact,
75 tools), so a harness may still truncate `mcp_list_tools`; that is now a
display problem only, since names and declarations are both askable, and the
engine's own record of the handed surface (`SessionStarted.tools`) is unchanged.

The rules are maintained by hand beside the filter. The coverage test makes an
omission fail loudly, but it cannot check that a sentence is *true* of a context
the test only enumerates — a new filtered tool needs its sentence written, not
just added to the match.
