# ADR 0024: A bot's conversation appends on send

- Status: Accepted
- Date: 2026-12-01
- Issue: #56

## Context

Sending a message ran the transcript's **send glide**: the prompt stepped the
view clear of the end, rose from the composer to the view's top, and its reply's
room opened under it (the runway), in one ~380 ms animation. That fits a
synchronous command-and-reply chat — the send becomes the next thing to read,
and the view is re-framed around it.

A bot's own conversation is not that. The bot may answer later, work may already
be in flight, mail and thread results arrive on their own schedule, and future
group chat puts several bots in the same room. Re-framing the whole viewport
around one sent message is the wrong default there: it reads as a forced scroll
and refresh of the conversation. Worse, a send made while reading up in the
history **jumped to the end** (the non-glide path's `push(); to_end()`), pulling
the reader away from what they were reading.

## Decision

1. **A bot's conversation appends.** `ds/transcript` takes a
   `bot_conversation: (() -> boolean)?` prop; the session page sets it from the
   shown chat's `botId`. A send in such a transcript:
   - never runs the glide (`glide_from`), never steps clear of the end and never
     asks the list to hold a tail height;
   - holds **no runway** — a sent prompt's row reserves no room under itself for
     its reply (`need()` returns 0);
   - at the end, keeps following: the list follows the new row, as it follows
     any row that arrives while it rests at its end;
   - scrolled up, leaves the reader exactly where they were — the list's
     reading anchor and the rows in view don't move — and `Jump to latest` is
     the way down to what came (including the "New reply" while one is being
     written).

   A steered message in such a conversation appends the same way.

2. **An ordinary chat keeps the glide.** The person's own chat — and a thread a
   bot started, which is an ordinary chat that carries the bot's id for its
   badge (issue #33) — is a command and its reply, and is re-framed around the
   send exactly as before. The mode is the chat's, per transcript, not a global
   switch: switching chats in the one session page changes it.

## Consequences

- A bot's conversation stops feeling like a terminal that scrolls itself. The
  person's place is theirs; the way down is an affordance they press.
- Sending at the end no longer "prepares" the view for the reply: a streaming
  reply in a bot's conversation grows at the conversation's end and the view
  follows it, where an ordinary chat's sent turn grows into held room with the
  view still. That is the accepted trade: the room existed to make the glide
  land, and there is no glide.
- Nothing about the rows, the speaker cards (ADR 0021) or the engine changes;
  this is the view's behavior around a send.
- Not in this change: group conversations themselves, and any change to an
  ordinary chat's glide.
