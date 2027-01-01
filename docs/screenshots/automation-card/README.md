# Automation card in a bot conversation (issue #1244)

Before/after captures for the desktop chat Automation card, 795×437 dark.

- `before.png` — the reported chat: the card touches the message above it, the
  subtitle shows only the warning triangle, and the trigger is absent.
- `after.png` — the same surface after the fix, captured headlessly with
  `audit_shots` at the same viewport and theme: 8px gap above the same-turn
  card, the trigger line `once on 2027-01-01 13:45 (Asia/Tokyo) · wakes Ada`,
  and no warning glyph.
