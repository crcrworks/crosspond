//! The one script that runs in a page to read it, and the one that acts
//! (issue #472).
//!
//! Two constants, never a caller's text: `SNAPSHOT` walks the page and answers
//! `{nodes, truncated, url, title, generation}`; `ACT` takes an action name and
//! its arguments, each interpolated as JSON, and answers `{ok, url, changed,
//! title, generation}`. `changed` is the page saying "this act may have moved
//! what is there": it is a hint to read again, not a retirement of the refs.
//! A ref is its element's, and the page keeps it across snapshots; only a
//! replaced document (the generation) or a node that left or changed makes a
//! ref stale.
//!
//! Both are read-only in what they hand back: `SNAPSHOT` never returns a
//! value, a `value` attribute or a text field's contents (an input's text is
//! what the person typed), and marks a node as sensitive where the page asks
//! for a password, a payment, a one-time code or a confirmation.
//!
//! The page's own elements keep their identity in `window.__zeronBrowser.refs`,
//! which only this script writes: a snapshot's ref is a number the page is
//! shown by, not a selector a caller can guess or forge.

/// What the host runs in a page before the first script, so the refs have a
/// home (`window.__zeronBrowser`).
///
/// A ref belongs to its element: `SNAPSHOT` keeps the element→ref pairing and
/// never renumbers a node still in the page. `state.sync` is the only thing
/// that retires every ref, and only when the document itself was replaced.
/// There is no `MutationObserver`: a child added or removed does not retire a
/// node that stayed.
pub const BASE: &str = r#"
(() => {
  if (window.__zeronBrowser) return;
  const state = {
    refs: new Map(), byElement: new WeakMap(), next: 1, generation: 1, doc: document,
  };
  window.__zeronBrowser = state;
  // (A new document is the one thing that retires every ref: a navigation
  // replaces the page's own `document`. A script context that survived it
  // sees it here, and the generation says which document a ref is of.)
  state.sync = () => {
    if (state.doc === document) return false;
    state.doc = document;
    state.refs.clear();
    state.byElement = new WeakMap();
    state.next = 1;
    state.generation += 1;
    return true;
  };
  // (For tests and a host that knows the document was replaced without a new
  // script context.)
  state.bump = () => { state.doc = null; state.sync(); };
  const TEXT = 200;
  state.clip = (s, n) => { s = (s || '').replace(/\s+/g, ' ').trim(); return s.length > n ? s.slice(0, n - 1) + '…' : s; };
  const IMPLICIT = { a: 'link', button: 'button', nav: 'navigation', main: 'main', header: 'banner',
    footer: 'contentinfo', form: 'form', table: 'table', ul: 'list', ol: 'list', li: 'listitem',
    select: 'combobox', textarea: 'textbox', h1: 'heading', h2: 'heading', h3: 'heading',
    h4: 'heading', h5: 'heading', h6: 'heading', img: 'img', dialog: 'dialog', input: null };
  state.roleOf = (el) => {
    const explicit = el.getAttribute('role');
    if (explicit) return explicit;
    const name = el.tagName.toLowerCase();
    if (name === 'input') {
      return ({ checkbox: 'checkbox', radio: 'radio', button: 'button', submit: 'button',
        reset: 'button', range: 'slider', file: 'button', image: 'button' })[el.type] || 'textbox';
    }
    return IMPLICIT[name] || '';
  };
  state.nameOf = (el) => {
    const label = el.getAttribute('aria-label');
    if (label) return state.clip(label, TEXT);
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const text = by.split(/\s+/).map((id) => (document.getElementById(id) || {}).innerText || '').join(' ');
      if (text.trim()) return state.clip(text, TEXT);
    }
    if (el.labels && el.labels.length) return state.clip(el.labels[0].innerText, TEXT);
    if (el.tagName === 'IMG') return state.clip(el.getAttribute('alt') || el.getAttribute('title') || '', TEXT);
    const short = el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('alt');
    if (short) return state.clip(short, TEXT);
    if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') return '';
    // The element's own words, not its whole subtree's: a link with a picture
    // and a span says what the span says.
    const own = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join(' ');
    if (own.trim()) return state.clip(own, TEXT);
    return '';
  };
})();
"#;

/// Read the page: a bounded, semantic tree whose nodes carry refs.
pub const SNAPSHOT: &str = r#"
(() => {
  const LIMIT = 400, DEPTH = 24;
  const state = window.__zeronBrowser;
  if (!state) return JSON.stringify({ nodes: [], truncated: false, url: location.href, title: document.title || null });
  state.sync();
  // (A node that left the page takes its ref with it. Every other node keeps
  // the ref it had: reading the page is not what retires a ref.)
  for (const [ref, held] of state.refs) {
    if (!held.el || !held.el.isConnected) state.refs.delete(ref);
  }
  const generation = state.generation;
  const out = [];
  let truncated = false;
  const clip = state.clip;
  const roleOf = state.roleOf;
  const nameOf = state.nameOf;
  const SECRET = /pass|secret|one[-_ ]?time|otp|2fa|mfa|card[-_ ]?number|cvc|cvv|payment/i;
  const sensitive = (el) => {
    const type = (el.getAttribute('type') || '').toLowerCase();
    if (type === 'password') return true;
    const hint = [el.getAttribute('name'), el.getAttribute('id'), el.getAttribute('autocomplete'),
      el.getAttribute('aria-label'), el.getAttribute('placeholder')].filter(Boolean).join(' ');
    if (SECRET.test(hint) || (SECRET.test((el.getAttribute('autocomplete') || '')) && /current-password|new-password|cc-/.test(el.getAttribute('autocomplete') || ''))) return true;
    return false;
  };
  const states = (el) => {
    const out = [];
    if (el.getAttribute('aria-checked') === 'true' || (el.tagName === 'INPUT' && el.checked)) out.push('checked');
    if (el.getAttribute('aria-expanded') === 'true') out.push('expanded');
    if (el.getAttribute('aria-selected') === 'true') out.push('selected');
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') out.push('disabled');
    if (el.required || el.getAttribute('aria-required') === 'true') out.push('required');
    if ((el.getAttribute('type') || '').toLowerCase() === 'password') out.push('password');
    return out;
  };
  const walk = (el, depth) => {
    if (out.length >= LIMIT) { truncated = true; return; }
    if (depth > DEPTH) { truncated = true; return; }
    if (el.tagName === 'SCRIPT' || el.tagName === 'STYLE' || el.tagName === 'NOSCRIPT' || el.tagName === 'TEMPLATE') return;
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden') return;
    const role = roleOf(el) || el.tagName.toLowerCase();
    const name = nameOf(el);
    const hidden = el.getAttribute('aria-hidden') === 'true' || el.hidden;
    const isSensitive = sensitive(el);
    if (!hidden && (role || name) && !(el.tagName === 'INPUT' && el.type === 'hidden')) {
      let ref = state.byElement.get(el);
      if (!ref || !state.refs.has(ref)) {
        ref = 'e' + state.next++;
        state.byElement.set(el, ref);
      }
      // (The fingerprint a later act checks: the same element, still saying
      // what this snapshot read.)
      state.refs.set(ref, { el, role, name });
      out.push({
        ref, role, name,
        states: states(el),
        kind: el.tagName === 'INPUT' ? ((el.getAttribute('type') || 'text').toLowerCase()) : null,
        sensitive: isSensitive, depth,
      });
    }
    for (const child of el.children) walk(child, depth + 1);
  };
  walk(document.body || document.documentElement, 1);
  return JSON.stringify({
    nodes: out,
    truncated,
    url: location.href,
    title: document.title || null,
    generation,
  });
})()
"#;

/// Act on the page. `%ACTION%`, `%REF%`, `%TEXT%`, `%KEY%`, `%DIRECTION%`,
/// `%TIMES%` and `%AMOUNT%` are replaced with JSON (the first with a quoted
/// string, the rest as literals), never with raw text.
pub const ACT: &str = r#"
(() => {
  const action = %ACTION%, ref = %REF%, text = %TEXT%, key = %KEY%;
  const direction = %DIRECTION%, times = %TIMES%, amount = %AMOUNT%;
  const state = window.__zeronBrowser;
  if (!state) return JSON.stringify({ ok: false, error: 'no page' });
  state.sync();
  const stale = (why, cause) => JSON.stringify({ ok: false, error: why, stale: cause, generation: state.generation });
  // (A ref names a document as well as a node: an act armed at another
  // document's generation would be a guess.)
  const armed = %GENERATION%;
  if (armed !== null && state.generation !== armed) {
    return stale('refs went stale (the page loaded a new document)', 'document-changed');
  }
  const done = (changed, extra) => JSON.stringify(Object.assign({ ok: true, changed: !!changed,
    url: location.href, title: document.title || null, generation: state.generation }, extra || {}));
  const fail = (why) => JSON.stringify({ ok: false, error: why, url: location.href });
  const held = ref ? state.refs.get(ref) : null;
  if (ref && !held) return stale('ref ' + ref + ' is no longer in the page', 'node-gone');
  const el = held ? held.el : null;
  if (el && !el.isConnected) {
    state.refs.delete(ref);
    return stale('ref ' + ref + ' left the page', 'node-gone');
  }
  // (The node is still there. If what it says changed, acting would be a
  // guess about which node the caller meant: stale, never a silent match.)
  if (el) {
    const role = state.roleOf(el) || el.tagName.toLowerCase();
    const name = state.nameOf(el);
    if (role !== held.role || name !== held.name) {
      return stale('ref ' + ref + ' now names a different element', 'node-changed');
    }
  }
  el && el.scrollIntoView && el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const fire = (target, type, init) => {
    target.dispatchEvent(new (type.startsWith('pointer') ? PointerEvent : type.startsWith('key') ? KeyboardEvent : type === 'input' || type === 'change' ? Event : MouseEvent)(type, Object.assign({ bubbles: true, cancelable: true }, init || {})));
  };
  const typeInto = (target, value, clear) => {
    if (target.focus) target.focus();
    if (target.isContentEditable) {
      if (clear) target.textContent = '';
      target.textContent += value;
      fire(target, 'input');
      return;
    }
    const proto = target instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype
      : target instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value');
    const next = clear ? value : (target.value || '') + value;
    if (setter && setter.set) setter.set.call(target, next); else target.value = next;
    fire(target, 'input');
    fire(target, 'change');
  };
  const keyEvent = (target, name, type) => {
    const parts = name.split('+');
    const base = parts.pop();
    const mods = new Set(parts.map((p) => p.toLowerCase()));
    const codes = { enter: 'Enter', tab: 'Tab', escape: 'Escape', backspace: 'Backspace', delete: 'Delete',
      arrowup: 'ArrowUp', arrowdown: 'ArrowDown', arrowleft: 'ArrowLeft', arrowright: 'ArrowRight',
      home: 'Home', end: 'End', pageup: 'PageUp', pagedown: 'PageDown', space: ' ' };
    const code = codes[base.toLowerCase()] || (base.length === 1 ? base : base);
    const init = { key: code, code: code === ' ' ? 'Space' : (/^[a-z]$/i.test(code) ? 'Key' + code.toUpperCase() : code),
      shiftKey: mods.has('shift'), ctrlKey: mods.has('ctrl') || mods.has('control'),
      altKey: mods.has('alt') || mods.has('option'), metaKey: mods.has('mod') || mods.has('meta') || mods.has('cmd'),
      bubbles: true, cancelable: true };
    if (type === 'down' && el && el.tagName === 'INPUT' && code === 'Enter') {
      const form = el.form;
      // (The browser's own submit, as a press in the field would be.)
      if (form && form.requestSubmit) { fire(target, 'keydown', init); fire(target, 'keyup', init); form.requestSubmit(); return true; }
    }
    const accepted = target.dispatchEvent(new KeyboardEvent(type, init));
    return accepted;
  };
  try {
    switch (action) {
      case 'click': {
        if (!el) return fail('no ref');
        const rect = el.getBoundingClientRect();
        const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
        const opts = { bubbles: true, cancelable: true, view: window, clientX: x, clientY: y, button: 0 };
        fire(el, 'pointerdown', opts); fire(el, 'mousedown', opts);
        fire(el, 'pointerup', opts); fire(el, 'mouseup', opts);
        fire(el, 'click', opts);
        return done(true, { said: 'clicked ' + ref });
      }
      case 'fill': {
        if (!el) return fail('no ref');
        typeInto(el, text || '', %CLEAR%);
        return done(true, { said: 'filled ' + ref });
      }
      case 'press': {
        const target = el || document.activeElement || document.body;
        keyEvent(target, key || 'Enter', 'down');
        keyEvent(target, key || 'Enter', 'up');
        return done(true, { said: 'pressed ' + (key || 'Enter') });
      }
      case 'scroll': {
        const box = el || window;
        const by = Math.max(1, Math.min(20, times || 3)) * Math.max(20, Math.min(4000, amount || 400));
        const dx = direction === 'left' ? -by : direction === 'right' ? by : 0;
        const dy = direction === 'up' ? -by : direction === 'down' || !direction ? by : 0;
        if (box === window) window.scrollBy({ left: dx, top: dy, behavior: 'instant' });
        else box.scrollBy({ left: dx, top: dy, behavior: 'instant' });
        return done(false, { said: 'scrolled ' + (direction || 'down') });
      }
      case 'text': {
        const found = text ? (document.body.innerText || '').includes(text) : true;
        return done(false, { found });
      }
      case 'settled': {
        return done(false, { found: document.readyState === 'complete', ready: document.readyState });
      }
      default: return fail('unknown action ' + action);
    }
  } catch (error) {
    return fail(String(error && error.message || error));
  }
})()
"#;
