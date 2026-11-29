# ADR 0011: A bot's conversation model picker reads and writes the bot's binding

- Status: Accepted (implemented: the composer's model picker in a bot's conversation)
- Date: 2026-11-29

## Context

Issue #18: in a bot's conversation, the composer's model picker showed a
default-looking entry — "Max Preview (Apr-21-2026) / Google", with "Google
Gemini account: None" — while the bot's binding carried no model at all. The
turn actually ran the harness's own configured default (pi's, in the report).

The confusion is structural, not cosmetic. A bot's conversation is an ordinary
chat whose row carries the bot's id (`botId`, ADR 0006/0009), but what its
turns run is the **bot's binding** (`BotBinding { harness, model?,
reasoning? }`), and the engine re-asserts that binding on the conversation's
chat config at creation and on every `SetBotBinding`
(`crates/engine/src/bots.rs::conversation_config`, `rpc/bots.rs::set_bot_binding`,
`workspace_host.rs::create_chat_hosted`). So the chat config is a *copy* — and a
copy the engine deliberately leaves stale: `SetBotBinding` writes the binding row
unconditionally but refreshes the chat config only when no turn is in flight
(`rpc/bots.rs::set_bot_binding`, `attach_conversation`). Picking a model through
the ordinary composer path (`chat.configure` → `setChatConfig`) would be
overwritten on the next turn — the picker would lie twice: about what runs now,
and about what a pick would do. Reading the copy would lie too, in the one
situation picks are made in: during a turn.

Two display paths made the current lie:

- **the chip.** The picker shows the agent's catalog default when no model is
  named (`default_model`, `ds/model_picker.luau::shown_id`), and the host's
  `model_label` names the catalog's first model of the agent
  (`src/chat.rs::session_value`, `Chats::label_of(harness, None)`). Both are
  guesses in the wrong direction: a model that is *not* what the turn runs.
- **the account row.** The account row follows the model shown
  (`ds/model_picker.luau::accounts`/`group`), so a fabricated "Google" model
  brought the Google account status with it. With nothing shown, there is no
  row — which is the honest answer when the binding pins no model.

The issue's open questions were settled by the window before implementation:
the picker binds to the bot's binding and writes it; an unpinned model is
shown as the agent's default in words, never as a model; the account row
shows only what the binding's harness actually uses; ordinary chats are
untouched.

## Decision

1. **The host tells the composer that a chat is a bot's conversation.** The
   open session's value carries `bot` (`src/chat.rs::session_value`, from the
   chat row's `botId`), and each bot in `WatchBots` carries its `backend` (the
   engine's `BotBinding`), `src/sessions.rs::bots_value`. Nothing is inferred
   in the UI from names or statuses.
2. **In a bot's conversation the picker reads the binding, not the chat
   config.** `screens/chat/composer.luau` takes `model` from
   `sessions.bots`' binding (`<agent>/<model>`, the picker's spelling) and
   never falls back to the catalog's default: `default_model` stays nil there.
3. **An unpinned model is said in words.** With no model pinned, the chip
   reads `chat.composer.harness_default` — "Agent default (Pi)" — with the
   agent's own name, and no model mark, reasoning slider, option rows or
   account row hangs off it (all of those need a `current()` model). Unknown
   stays unknown.
4. **A pick writes the binding.** The composer's choice effect calls
   `sessions.set_bot_binding` (host action → engine `SetBotBinding`), which
   validates the model and effort against what the harness declares and lands
   the binding on the conversation's row too — so the pick is reflected in
   subsequent turns without a second write path. A pick equal to the pinned
   model writes nothing; leaving the model at "agent default" pins none.
   A write in flight is not repeated (the row is the display's source), and a
   refusal shows a notice — nothing was changed.
5. **What the picker reads is the binding, never the conversation's chat
   config.** The config's copy lags a turn in flight (above), so reading it
   would make the composer write the stale value back — clearing a pick made
   during a running turn. `model` and `effort` in a bot's conversation come
   from the bot's row (`binding_model` / the binding's `reasoning`); the
   config's copy is read for nothing the picker decides.
6. **A bot's conversation keeps no composer pick.** It runs the binding, so
   `shared.picks` carries nothing for it (a leftovers from before is dropped),
   and no message sent there can smuggle a different model past the binding.
7. **Ordinary chats are unchanged.**

## Consequences

- The picker in a bot's conversation now names what the turn runs, and a pick
  there changes it for every following turn (and for the bot's other
  conversations and threads, which also run the binding). A pick made while a
  turn runs survives that turn: the conversation's own copy catching up later
  is not read back as a change.
- The engine's binding validation is the only validator: a model the harness
  does not declare is refused with a notice, never swapped for another.
- The account row is absent while the model is unknown. When the binding pins
  a model, the row is that model's provider's, as in an ordinary chat.
- A bot whose row has not arrived yet shows the agent-default words rather
  than a model: the picker never guesses, even for the moment before
  `WatchBots` lands.
