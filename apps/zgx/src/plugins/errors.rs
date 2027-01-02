//! The host's error indicator in the main window's header, outside the
//! scripts' view so no template can take it away:
//!
//! - a small pill in the header's right-hand cluster, left of the controls
//!   there (the development chip and what there is to update, Expand, the
//!   panel toggle, the page's action buttons), clear of the window controls:
//!   an error glyph and how many errors are waiting;
//! - clicking it opens a panel listing every error's message, each with its
//!   own dismiss button, and a "Clear all" button;
//! - zgx-desktop's full-width error banner (`Something went wrong: …`,
//!   mounted at the document root, where it sat under the close button on
//!   Windows and over header controls on macOS) is put out of layout as soon
//!   as it appears: its message moves into this list.
//!
//! The messages come from:
//! - zgx's window issues (`IssueKind::Error`) and script errors
//!   (`ScriptHost::error`, `type_errors`; the main window turns off
//!   zgx-script's own error banner with `ScriptHost::error_banner(false)`);
//! - zgx-desktop's banner itself, read before it is hidden, for failures
//!   that don't pass through `issues` (a frame or layout fault);
//! - the process's panic hook (`record_panic`, called from `log_panics`),
//!   for a panic zeron-ui.log hears first.
//!
//! Like `host_bar`, the colours, type and glyphs are fixed here (following
//! only light/dark), because a template can replace `ds/`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use zgx::compose::{Tasks, View, button, column, component, modal, row, scroll, switch, text};
use zgx::cursor::Cursor;
use zgx::issues::IssueKind;
use zgx::layout::Display;
use zgx::platform::PlatformService;
use zgx::reactive::{Effect, Runtime, Signal};
use zgx::scene::{BoxShadow, Color, NodeId, Rect, Scene, Style, Transform};
use zgx::semantics::{Live, Role};
use zgx::style::Styled;
use zgx::svg::SvgData;
use zgx::text_layout::FontFamily;
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

const DANGER: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><path d="M12 9v4"/><path d="M12 17h.01"/></g></svg>"#;
const CLOSE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="m4.75 4.75 6.5 6.5m0-6.5-6.5 6.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/></svg>"#;
const COPY: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><g stroke="currentColor" stroke-width="1.5"><path d="M6.6 11.4c0-2.263 0-3.394.703-4.097C8.006 6.6 9.137 6.6 11.4 6.6h4.8c2.263 0 3.394 0 4.097.703c.703.703.703 1.834.703 4.097v4.8c0 2.263 0 3.394-.703 4.097c-.703.703-1.834.703-4.097.703h-4.8c-2.263 0-3.394 0-4.097-.703C6.6 19.594 6.6 18.463 6.6 16.2z"/><path d="M17.396 6.6c-.005-1.774-.05-2.707-.657-3.314C16.036 2.583 14.905 2.583 12.642 2.583h-3.6c-2.263 0-3.394 0-4.097.703c-.703.703-.703 1.834-.703 4.097v3.6c0 2.263 0 3.394.703 4.097c.433.433.996.587 1.655.635"/></g></svg>"#;
const CHECK: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M3.5 8.5l3 3 6-7" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

const TITLEBAR_H: f32 = 38.;
const BADGE_H: f32 = 28.;
/// The pill's gap from the end of the free header area.
const PAD: f32 = 8.;
const PANEL_W: f32 = 380.;
const RADIUS: f32 = 12.;
const BORDER: f32 = 1.;
const INNER: f32 = 8.;
const GAP: f32 = 6.;
const PILL_H: f32 = 28.;
/// How long a copied error's check stays shown, as the design system's copy
/// buttons do.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1400);

/// `the` window's error store. Installed by `install`; also the panic hook's
/// way in (`record_panic`).
#[derive(Clone)]
struct Store {
    list: Signal<Vec<String>>,
    open: Signal<bool>,
    scene: Rc<RefCell<Option<Rc<RefCell<Scene>>>>>,
}

thread_local! {
    static STORE: RefCell<Option<Store>> = const { RefCell::new(None) };
    /// Keeps the host's `on_error`/`type_errors` effect subscribed for the
    /// process's life (`Effect` drops its subscription when dropped).
    static KEEP: RefCell<Vec<Effect>> = const { RefCell::new(Vec::new()) };
    /// Guards `record` from re-entering `prune_banner` while pruning is
    /// recording the banner's own message.
    static IN_PRUNE: Cell<bool> = const { Cell::new(false) };
}

impl Store {
    fn new(runtime: &Runtime, scene: Option<Rc<RefCell<Scene>>>) -> Self {
        Self { list: runtime.signal(Vec::new()), open: runtime.signal(false), scene: Rc::new(RefCell::new(scene)) }
    }
}

/// Adds `message` to the window's error list (once: the same message already
/// listed doesn't add another). Safe to call before `install`, or without a
/// window: then it does nothing.
pub fn record(message: &str) {
    let message = message.trim();
    if message.is_empty() {
        return;
    }
    let Some(store) = STORE.with(|slot| slot.borrow().clone()) else { return };
    let present = store.list.with_untracked(|list| list.iter().any(|m| m == message));
    if !present {
        store.list.update(|list| list.push(message.to_string()));
    }
    let prune = !IN_PRUNE.with(Cell::get);
    if prune {
        let scene = store.scene.borrow().clone();
        if let Some(scene) = scene {
            prune_banner(&scene);
        }
    }
}

/// A panic seen by the process's panic hook (`log_panics`, src/main.rs). The
/// hook also runs while the thread is panicking, so nothing here may escape.
pub fn record_panic(payload: &(dyn std::any::Any + Send)) {
    let message = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "a panic".to_string()
    };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| record(&message)));
}

/// Turns off zgx-script's own full-width error banner (`#script-error-banner`)
/// in the main window: its `error` signal and `on_issue` feed this list
/// instead. Call on a fresh host before any install keeps a clone of it
/// (`ScriptHost::error_banner` consumes a uniquely held host).
pub fn replace_script_banner(host: ScriptHost) -> ScriptHost {
    host.error_banner(false)
}

/// Builds the window's error chrome, one layer over the scripts' view (on
/// the host's top layer, like the toasts), and starts collecting its errors.
pub fn install(cx: &mut WindowContext, host: &ScriptHost) -> View {
    let runtime = &cx.ui.runtime;
    let store = Store::new(runtime, Some(cx.ui.scene.clone()));
    STORE.with(|slot| *slot.borrow_mut() = Some(store.clone()));
    let view = view(
        runtime,
        &store,
        cx.window_info.titlebar_area.clone(),
        cx.window_info.controls.clone(),
        host.shared("zeron.locale", "en").signal(),
        host.shared("zeron.titlebar_errors_cluster_left", 0.0).signal(),
    );
    attach(host, runtime);
    view
}

/// Feeds every issue and script error already raised, and every one after
/// into `record`.
fn attach(host: &ScriptHost, runtime: &Runtime) {
    for (kind, message) in host.issues() {
        if kind == IssueKind::Error {
            record(&message);
        }
    }
    host.on_issue(|kind, message| {
        if kind == IssueKind::Error {
            record(message);
        }
    });
    let error = host.error();
    let type_errors = host.type_errors();
    let watch = runtime.effect(move || {
        if let Some(message) = error.get() {
            record(&message);
        }
        if let Some(message) = type_errors.get() {
            record(&message);
        }
    });
    KEEP.with(|keep| keep.borrow_mut().push(watch));
}

// ── zgx-desktop's banner ────────────────────────────────────────────────────

fn is_hidden(style: &zgx::scene::Style) -> bool {
    style.layout_options.as_ref().is_some_and(|o| {
        o.visible == Some(false) || o.display == Some(Display::None)
    })
}

fn px8(length: Option<zgx::layout::Length>) -> bool {
    matches!(length, Some(zgx::layout::Length::Px(v)) if (v - 8.).abs() < 0.01)
}

/// Whether `id` is zgx-desktop's error banner: its
/// `absolute().top(8).left(8).right(8).p(10)` mount at the document root.
fn padding_ten(style: &Style) -> bool {
    match style.padding_edges {
        Some(edges) => {
            [edges.top, edges.right, edges.bottom, edges.left].iter().all(|v| (*v - 10.).abs() <= 0.01)
        }
        None => (style.padding - 10.).abs() <= 0.01,
    }
}

fn banner_style(style: &Style) -> bool {
    if !style.absolute || !padding_ten(style) {
        return false;
    }
    let Some(options) = &style.layout_options else { return false };
    px8(options.inset.top) && px8(options.inset.left) && px8(options.inset.right)
}

fn is_banner(scene: &Scene, id: NodeId) -> bool {
    let style = scene.style(id);
    !is_hidden(&style) && banner_style(&style)
}

/// The banner's `Something went wrong: {message}` text, the message alone.
fn banner_message(scene: &Scene, id: NodeId) -> Option<String> {
    let mut stack = vec![id];
    while let Some(node) = stack.pop() {
        if let zgx::scene::NodeKind::Text { text, .. } = scene.kind(node)
            && let Some(rest) = text.strip_prefix("Something went wrong: ")
        {
            let rest = rest.trim();
            return Some(if rest.is_empty() { "Something went wrong".to_string() } else { rest.to_string() });
        }
        stack.extend(scene.children(node).iter().rev().copied());
    }
    None
}

fn banner_roots(scene: &Scene) -> Vec<(NodeId, Option<String>)> {
    let root = scene.root();
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if id != root && is_banner(scene, id) {
            found.push((id, banner_message(scene, id)));
            continue;
        }
        stack.extend(scene.children(id).iter().rev().copied());
    }
    found
}

/// Takes zgx-desktop's error banner out of layout/paint/input (`display:
/// none`) and moves its message into the list. Called after every layout,
/// and from `record`; a banner appears from zgx's frame loop (outside the
/// scripts' tree), so a missed frame only hides it on the next layout.
fn prune_banner(scene: &Rc<RefCell<Scene>>) {
    let found = {
        let Ok(scene) = scene.try_borrow() else { return };
        banner_roots(&scene)
    };
    if found.is_empty() {
        return;
    }
    let hidden = {
        let Ok(mut scene) = scene.try_borrow_mut() else { return };
        for (id, _) in &found {
            let mut style = scene.style(*id);
            let mut options = style.layout_options.as_deref().cloned().unwrap_or_default();
            options.display = Some(Display::None);
            style.layout_options = Some(Arc::new(options));
            scene.set_style(*id, style);
        }
        true
    };
    if hidden {
        IN_PRUNE.with(|p| p.set(true));
        for (_, message) in found {
            if let Some(message) = message {
                record(&message);
            }
        }
        IN_PRUNE.with(|p| p.set(false));
    }
}

// ── Look ────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
struct Ink {
    card: Color,
    card_hover: Color,
    edge: Color,
    shadow: BoxShadow,
    text: Color,
    muted: Color,
    faint: Color,
    danger: Color,
    fill: Color,
    fill_hover: Color,
    fill_pressed: Color,
    hover: Color,
    pressed: Color,
}

const DARK: Ink = Ink {
    card: Color(0x1c, 0x1c, 0x1f, 0xff),
    card_hover: Color(0x27, 0x27, 0x2b, 0xff),
    edge: Color(0xff, 0xff, 0xff, 0x12),
    shadow: BoxShadow { color: Color(0, 0, 0, 0x52), offset: Transform { x: 0., y: 20. }, blur_radius: 28., spread: 0. },
    text: Color(0xed, 0xed, 0xef, 0xff),
    muted: Color(0xed, 0xed, 0xef, 153),
    faint: Color(0xed, 0xed, 0xef, 107),
    danger: Color(0xf2, 0x8b, 0x82, 0xff),
    fill: Color(0xff, 0xff, 0xff, 0x14),
    fill_hover: Color(0xff, 0xff, 0xff, 0x1f),
    fill_pressed: Color(0xff, 0xff, 0xff, 0x29),
    hover: Color(0xff, 0xff, 0xff, 0x0d),
    pressed: Color(0xff, 0xff, 0xff, 0x17),
};

const LIGHT: Ink = Ink {
    card: Color(0xfb, 0xfb, 0xfc, 0xff),
    card_hover: Color(0xef, 0xef, 0xf2, 0xff),
    edge: Color(0, 0, 0, 0x24),
    shadow: BoxShadow { color: Color(0, 0, 0, 0x1c), offset: Transform { x: 0., y: 18. }, blur_radius: 24., spread: 0. },
    text: Color(0x1b, 0x1b, 0x1d, 0xff),
    muted: Color(0x1b, 0x1b, 0x1d, 163),
    faint: Color(0x1b, 0x1b, 0x1d, 115),
    danger: Color(0xc5, 0x22, 0x1f, 0xff),
    fill: Color(0, 0, 0, 0x0d),
    fill_hover: Color(0, 0, 0, 0x14),
    fill_pressed: Color(0, 0, 0, 0x1c),
    hover: Color(0, 0, 0, 0x0a),
    pressed: Color(0, 0, 0, 0x12),
};

fn glyph(label: &str, source: &'static str, size: f32, color: Color) -> View {
    let data = SvgData::new(source.as_bytes()).expect("a glyph").tinted(color);
    zgx::compose::svg(label, Arc::new(data)).size(size, size).shrink_0()
}

fn words(value: impl Into<String>, size: f32, line: f32, color: Color) -> View {
    text(value).font_family(FontFamily::from("Geist")).text_size(size).line_height(line).text_color(color).text_wrap(true)
}

fn row_button(
    id: String,
    label: String,
    icon: &'static str,
    ink: Ink,
    color: Color,
    run: impl FnMut() + 'static,
) -> View {
    button()
        .id(id)
        .child(glyph(label.as_str(), icon, 14., color))
        .accessible_label(label)
        .size(22., 22.)
        .p(0.)
        .items_center()
        .justify_center()
        .shrink_0()
        .rounded(INNER)
        .bg(Color(0, 0, 0, 0))
        .border(0.)
        .cursor(Cursor::Pointer)
        .hover(|s| s.bg(ink.hover))
        .active(|s| s.bg(ink.pressed))
        .on_click(run)
}

fn dismiss_button(index: usize, label: &str, ink: Ink, run: impl FnMut() + 'static) -> View {
    row_button(
        format!("host-errors-dismiss-{index}"),
        label.to_string(),
        CLOSE,
        ink,
        ink.faint,
        run,
    )
}

// ── The view ────────────────────────────────────────────────────────────────

fn view(
    runtime: &Runtime,
    store: &Store,
    area: Signal<Option<Rect>>,
    controls: Signal<Option<Rect>>,
    locale: Signal<Value>,
    cluster_left: Signal<Value>,
) -> View {
    let themes = zgx::theme::Themes::of(runtime);
    let shown = runtime.signal(true);
    let offset = runtime.signal(0.0_f32);
    let list = store.list.clone();
    let open = store.open.clone();
    let scene = store.scene.clone();
    let copied = runtime.signal(None::<String>);
    let generation = Rc::new(Cell::new(0_u64));
    let platform: Rc<RefCell<Option<PlatformService>>> = Rc::default();
    let tasks: Rc<RefCell<Option<Tasks>>> = Rc::default();
    let render_platform = platform.clone();
    let render_tasks = tasks.clone();
    let (heard, panel_open, theme_area, theme_controls, lang, copied_now, cluster_now) =
        (list.clone(), open.clone(), area, controls, locale, copied.clone(), cluster_left.clone());
    let stack = switch(
        move || {
            theme_area.get();
            theme_controls.get();
            themes.current();
            (
                heard.get(),
                panel_open.get(),
                themes.kind().is_dark(),
                matches!(lang.get(), Value::Str(l) if l.starts_with("zh")),
                theme_area.get(),
                theme_controls.get(),
                copied_now.get(),
                cluster_now.get(),
            )
        },
        move |(items, is_open, dark, chinese, area, controls, copied_message, cluster_at), _| {
            let ink = if dark { DARK } else { LIGHT };
            let title = if chinese { "错误" } else { "Errors" };
            let clear_label = if chinese { "全部清除" } else { "Clear all" };
            let dismiss_label = if chinese { "关闭错误" } else { "Dismiss error" };
            let copy_label = if chinese { "复制错误" } else { "Copy error" };
            let copied_label = if chinese { "已复制" } else { "Copied" };
            let top = area
                .map(|a| a.y + ((a.height - BADGE_H) / 2.).max(0.))
                .unwrap_or((TITLEBAR_H - BADGE_H) / 2.);
            // Stand immediately left of the page's right-hand controls (the
            // page publishes where that cluster begins, from the window's
            // right); keep clear of the window's caption buttons where they
            // sit at the right too (macOS's traffic lights are at the left,
            // leaving the right end free). Without a page, only the caption
            // buttons matter.
            let cluster = match cluster_at {
                Value::Num(n) if n > 0.5 => n as f32,
                _ => 0.,
            };
            let caption = match (area, controls) {
                (Some(a), Some(c)) if c.x > a.x => c.width + PAD,
                _ => PAD,
            };
            let right = if cluster > 0. { (cluster + PAD).max(caption) } else { caption };
            let count = items.len();
            let mut out = column().w_full().h_full().pointer_events(false);

            if is_open && count > 0 {
                let close = open.clone();
                out = out.child(
                    column()
                        .id("host-errors-backdrop")
                        .absolute()
                        .top(0.)
                        .left(0.)
                        .right(0.)
                        .bottom(0.)
                        .pointer_events(true)
                        .on_click(move || {
                            close.set(false);
                        }),
                );
            }

            if count > 0 {
                let toggle = open.clone();
                let reset = offset.clone();
                let label = format!("{title} ({count})");
                let badge = button()
                    .id("host-errors-button")
                    .pointer_events(true)
                    .accessible_label(label.clone())
                    .h(BADGE_H)
                    .px(10.)
                    .gap(5.)
                    .items_center()
                    .justify_center()
                    .rounded(BADGE_H / 2.)
                    .border(BORDER)
                    .border_color(ink.edge)
                    .bg(ink.card)
                    .cursor(Cursor::Pointer)
                    .hover(|s| s.bg(ink.card_hover))
                    .child(glyph("", DANGER, 14., ink.danger))
                    .child(words(count.to_string(), 12., 16., ink.danger).font_weight(600).text_wrap(false))
                    .on_click(move || {
                        let opening = !toggle.with_untracked(|v| *v);
                        if opening {
                            reset.set(0.);
                        }
                        toggle.set(opening);
                    });
                out = out.child(
                    column()
                        .child(badge)
                        .absolute()
                        .top(top)
                        .right(right),
                );
            }

            if is_open && count > 0 {
                let clear = list.clone();
                let close = open.clone();
                let clear_copied = copied.clone();
                let mut rows = Vec::new();
                let mut list_h = 8.;
                for (index, message) in items.iter().enumerate() {
                    let text_lines = ((message.chars().count() as f32 * 6.8 / 350.).ceil() as f32).max(1.);
                    list_h += text_lines * 16. + 20.;
                    if index + 1 < count {
                        list_h += GAP;
                    }
                    let gone = list.clone();
                    let closing = open.clone();
                    let target = message.to_string();
                    let was_copied = copied_message.as_deref() == Some(message.as_str());
                    let copy_name = if was_copied { &copied_label } else { &copy_label };
                    let copy_glyph = if was_copied { CHECK } else { COPY };
                    let copy_color = if was_copied { ink.text } else { ink.muted };
                    let copied_target = target.clone();
                    let copied_signal = copied.clone();
                    let copy_generation = generation.clone();
                    let copy_platform = render_platform.clone();
                    let copy_tasks = render_tasks.clone();
                    let row_view = row()
                        .pointer_events(true)
                        .w_full()
                        .items_start()
                        .gap(8.)
                        .p(10.)
                        .rounded(8.)
                        .bg(ink.fill)
                        .child(words(target.clone(), 12., 16., ink.text).grow().min_w(0.))
                        .child(row_button(
                            format!("host-errors-copy-{index}"),
                            copy_name.to_string(),
                            copy_glyph,
                            ink,
                            copy_color,
                            move || {
                                let copied_ok = copy_platform
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(|platform| platform.0.set_clipboard_text(copied_target.clone()));
                                if !copied_ok {
                                    return;
                                }
                                copied_signal.set(Some(copied_target.clone()));
                                let next = copy_generation.get() + 1;
                                copy_generation.set(next);
                                let Some(spawner) = copy_tasks.borrow().clone() else { return };
                                let copied_signal = copied_signal.clone();
                                let generation = copy_generation.clone();
                                let target = copied_target.clone();
                                spawner.spawn(async move {
                                    zgx::timer::sleep(COPIED_FOR).await;
                                    if generation.get() == next {
                                        copied_signal.update(|current| {
                                            if current.as_deref() == Some(target.as_str()) {
                                                *current = None;
                                            }
                                        });
                                    }
                                });
                            },
                        ))
                        .child(dismiss_button(index, &dismiss_label, ink, move || {
                            gone.update(|list| {
                                if let Some(at) = list.iter().position(|m| m == &target) {
                                    list.remove(at);
                                }
                            });
                            if gone.with_untracked(Vec::is_empty) {
                                closing.set(false);
                            }
                        }));
                    rows.push(row_view);
                }
                let list_h = list_h.clamp(48., 300.);
                let header = row()
                    .items_center()
                    .justify_between()
                    .gap(8.)
                    .pl(14.)
                    .pr(8.)
                    .pt(10.)
                    .pb(6.)
                    .child(words(format!("{title} ({count})"), 13., 18., ink.text).font_weight(500))
                    .child(
                        button()
                            .id("host-errors-clear")
                            .pointer_events(true)
                            .child(words(clear_label, 12., 16., ink.text).font_weight(500).text_wrap(false))
                            .accessible_label(clear_label.to_string())
                            .h(PILL_H)
                            .px(10.)
                            .items_center()
                            .justify_center()
                            .rounded(INNER)
                            .bg(ink.fill)
                            .border(0.)
                            .cursor(Cursor::Pointer)
                            .hover(|s| s.bg(ink.fill_hover))
                            .active(|s| s.bg(ink.fill_pressed))
                            .on_click(move || {
                                clear.set(Vec::new());
                                clear_copied.set(None);
                                close.set(false);
                            }),
                    );
                let panel = column()
                    .id("host-errors-panel")
                    .pointer_events(true)
                    .absolute()
                    .right(right)
                    .top(top + BADGE_H + GAP)
                    .w(PANEL_W)
                    .rounded(RADIUS)
                    .border(BORDER)
                    .border_color(ink.edge)
                    .bg(ink.card)
                    .shadow(ink.shadow)
                    .role(Role::Alert)
                    .live(Live::Assertive)
                    .accessible_label(title.to_string())
                    .child(header)
                    .child(
                        scroll(offset.clone())
                            .w(PANEL_W - BORDER * 2.)
                            .h(list_h)
                            .min_h(0.)
                            .child(column().w_full().gap(GAP).px(8.).pb(8.).children(rows)),
                    );
                out = out.child(panel);
            }
            out
        },
    );
    let slot = scene;
    let platform_slot = platform;
    let tasks_slot = tasks;
    component(move |cx| {
        *platform_slot.borrow_mut() = cx.try_service::<PlatformService>().map(|p| (*p).clone());
        *tasks_slot.borrow_mut() = Some(cx.tasks());
        modal("Errors", shown)
            .top_layer()
            .autofocus(false)
            .p(0.)
            .bg(Color(0, 0, 0, 0))
            .border(0.)
            .shadow_none()
            .overflow_visible()
            .pointer_events(false)
            .child(
                column()
                    .id("host-errors")
                    .absolute()
                    .top(0.)
                    .left(0.)
                    .right(0.)
                    .bottom(0.)
                    .pointer_events(false)
                    .on_mount(move |handle| {
                        let scene = handle.scene();
                        if let Some(scene) = &scene {
                            *slot.borrow_mut() = Some(scene.clone());
                        }
                        if let Some(scene) = scene {
                            let laying_out = scene.clone();
                            handle.on_layout(move || prune_banner(&laying_out));
                            prune_banner(&scene);
                        }
                    })
                    .child(stack),
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zgx_script::testing::{FakeDesktop, TestApp};

    fn overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    fn mount_at_with(area: Option<Rect>, controls: Option<Rect>, cluster_at: f32, published: bool) -> TestApp {
        let chrome: Rc<RefCell<Option<View>>> = Default::default();
        let made = chrome.clone();
        let app = TestApp::wrapped(
            move |runtime| {
                let area = runtime.signal(area);
                let controls = runtime.signal(controls);
                let locale = runtime.signal(Value::from("en"));
                let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/host_toasts_fixture.luau");
                let host = ScriptHost::new(runtime, path);
                let cluster = if published {
                    host.shared("zeron.titlebar_errors_cluster_left", f64::from(cluster_at)).signal()
                } else {
                    runtime.signal(Value::from(f64::from(cluster_at)))
                };
                let store = Store::new(runtime, None);
                STORE.with(|slot| *slot.borrow_mut() = Some(store.clone()));
                *made.borrow_mut() = Some(view(runtime, &store, area, controls, locale, cluster));
                host
            },
            move |scripts| crate::plugins::host_bar::compose(chrome.borrow_mut().take().unwrap(), scripts),
        );
        app.frames(30);
        assert_eq!(app.error(), None, "the scripts failed");
        app
    }

    fn mount_at(area: Option<Rect>, controls: Option<Rect>) -> TestApp {
        mount_at_with(area, controls, 0., false)
    }

    fn mount() -> TestApp {
        let app = mount_at(Some(Rect::new(0., 0., 900., 38.)), Some(Rect::new(762., 0., 138., 38.)));
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(4);
        app
    }

    fn bounds(app: &mut TestApp, selector: &str) -> Rect {
        let node = app.find(selector).unwrap_or_else(|| panic!("no {selector}"));
        app.ui.scene.borrow().transformed_bounds(node)
    }

    fn mount_with_desktop() -> (TestApp, Rc<FakeDesktop>) {
        let desktop = Rc::new(FakeDesktop::default());
        let service = PlatformService(desktop.clone());
        let chrome: Rc<RefCell<Option<View>>> = Default::default();
        let made = chrome.clone();
        let app = TestApp::wrapped(
            move |runtime| {
                let area = runtime.signal(Some(Rect::new(0., 0., 900., 38.)));
                let controls = runtime.signal(Some(Rect::new(762., 0., 138., 38.)));
                let locale = runtime.signal(Value::from("en"));
                let cluster = runtime.signal(Value::from(0.0));
                let store = Store::new(runtime, None);
                STORE.with(|slot| *slot.borrow_mut() = Some(store.clone()));
                *made.borrow_mut() = Some(view(runtime, &store, area, controls, locale, cluster));
                let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/host_toasts_fixture.luau");
                ScriptHost::new(runtime, path)
            },
            move |scripts| {
                zgx::compose::provide(
                    service,
                    crate::plugins::host_bar::compose(chrome.borrow_mut().take().unwrap(), scripts),
                )
            },
        );
        app.frames(30);
        assert_eq!(app.error(), None, "the scripts failed");
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(4);
        (app, desktop)
    }

    fn reset() {
        STORE.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn the_main_host_disables_the_script_banner_before_it_is_cloned() {
        // startup's script_host_at turns the banner off on the fresh host,
        // before its installs (chat::install, desktop_viewer::install) keep
        // clones; doing it after a clone panics in ScriptHost::configure.
        let runtime = Runtime::new();
        let host = ScriptHost::inline(&runtime, "app", "return ui.text { \"x\" }");
        let host = replace_script_banner(host);
        let _kept = host.clone();
        host.error().set(Some("still reported".into()));
        assert_eq!(host.error().get().as_deref(), Some("still reported"));
    }

    #[test]
    fn the_title_bars_page_controls_move_left_by_the_reserved_room() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/titlebar_fixture.luau");
        let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, path));
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(60);
        let room = app.host.shared("zeron.titlebar_errors_room", 0.0);
        let before = bounds(&mut app, "#titlebar-actions");
        room.set(Value::from(60.0));
        app.frames(10);
        let after = bounds(&mut app, "#titlebar-actions");
        assert!((before.x - after.x - 60.0).abs() < 1.0, "the row moves in by the host's room: {before:?} {after:?}");
        room.set(Value::from(0.0));
        app.frames(10);
        let back = bounds(&mut app, "#titlebar-actions");
        assert!((back.x - before.x).abs() < 1.0, "and back when no room is held: {before:?} {back:?}");
    }

    #[test]
    fn the_badge_stands_left_of_the_page_controls() {
        reset();
        let mut app = mount_at_with(
            Some(Rect::new(0., 0., 900., 38.)),
            Some(Rect::new(762., 0., 138., 38.)),
            0.,
            true,
        );
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(4);
        let cluster = app.host.shared("zeron.titlebar_errors_cluster_left", 0.0);
        cluster.set(Value::from(260.0));
        record("RefCell already borrowed");
        app.frames(4);
        let badge = bounds(&mut app, "#host-errors-button");
        let controls = Rect::new(762., 0., 138., 38.);
        assert!(!overlap(badge, controls), "clear of the window controls: {badge:?} {controls:?}");
        assert!(
            (badge.x + badge.width - (900.0 - 260.0 - PAD)).abs() < 0.5,
            "8 before the right-hand controls: {badge:?}"
        );
        cluster.set(Value::from(200.0));
        app.frames(4);
        let moved = bounds(&mut app, "#host-errors-button");
        assert!(
            (moved.x + moved.width - (900.0 - 200.0 - PAD)).abs() < 0.5,
            "follows the cluster as it widens: {moved:?}"
        );
    }

    #[test]
    fn the_badge_shows_the_count_opens_the_list_and_dismisses_errors() {
        reset();
        let mut app = mount();
        assert!(app.find("#host-errors-button").is_none(), "no error, no badge");
        record("RefCell already borrowed");
        app.frames(4);
        let badge = bounds(&mut app, "#host-errors-button");
        let controls = Rect::new(762., 0., 138., 38.);
        assert!(!overlap(badge, controls), "clear of the window controls: {badge:?} {controls:?}");
        assert!(badge.y >= 0. && badge.y + badge.height <= 38., "inside the title bar: {badge:?}");
        assert!((badge.x + badge.width - (controls.x - PAD)).abs() < 0.5, "8 before the controls: {badge:?}");
        assert!(app.texts().iter().any(|t| t == "1"), "the count: {:?}", app.texts());

        app.click("#host-errors-button");
        app.frames(4);
        assert!(app.find("#host-errors-panel").is_some(), "the list opens");
        let texts = app.texts().join("|");
        assert!(texts.contains("RefCell already borrowed"), "{texts}");
        assert!(app.find("#host-errors-clear").is_some(), "clear all");
        assert!(app.find("#host-errors-dismiss-0").is_some(), "per-error dismiss");

        app.click("#host-errors-dismiss-0");
        app.frames(4);
        assert!(app.find("#host-errors-button").is_none(), "no errors left: no badge");
        assert!(app.find("#host-errors-panel").is_none(), "no errors left: no panel");
        reset();
    }

    #[test]
    fn an_error_can_be_copied_in_full_and_shows_copied() {
        reset();
        let (mut app, desktop) = mount_with_desktop();
        let mut message = String::from("error opening the project: ");
        for i in 0..80 {
            message.push_str(&format!("detail {i}; "));
        }
        message.push_str("end");
        record(&message);
        app.frames(4);
        app.click("#host-errors-button");
        app.frames(4);
        assert_eq!(desktop.clipboard(), "", "nothing copied before the button is pressed");
        assert!(app.find("#host-errors-copy-0").is_some(), "per-error copy");
        assert!(app.find("role:button \"Copy error\"").is_some(), "copy is labelled");
        app.click("#host-errors-copy-0");
        app.frames(4);
        assert_eq!(desktop.clipboard(), message, "the whole message is on the clipboard");
        assert!(app.find("role:button \"Copied\"").is_some(), "the button shows the copied state");
        assert!(app.find("#host-errors-dismiss-0").is_some(), "dismiss stays available");
        app.click("#host-errors-dismiss-0");
        app.frames(4);
        assert!(app.find("#host-errors-button").is_none(), "dismissed");
        reset();
    }

    #[test]
    fn errors_are_listed_once_and_can_all_be_cleared() {
        reset();
        let mut app = mount();
        record("first failure");
        record("second failure");
        record("first failure");
        app.frames(4);
        assert!(app.texts().iter().any(|t| t == "2"), "two distinct errors: {:?}", app.texts());
        app.click("#host-errors-button");
        app.frames(4);
        let texts = app.texts().join("|");
        assert!(texts.contains("first failure") && texts.contains("second failure"), "{texts}");
        assert_eq!(texts.matches("first failure").count(), 1, "{texts}");
        app.click("#host-errors-clear");
        app.frames(4);
        assert!(app.find("#host-errors-button").is_none(), "cleared");
        assert!(app.find("#host-errors-panel").is_none(), "cleared");
        reset();
    }

    #[test]
    fn a_banner_over_the_window_controls_is_hidden_and_listed() {
        reset();
        let mut app = mount();
        let banner = zgx::compose::div()
            .absolute()
            .top(8.)
            .left(8.)
            .right(8.)
            .p(10.)
            .rounded(8.)
            .bg(Color(0x6b, 0x22, 0x22, 0xff))
            .text_color(Color(0xff, 0xff, 0xff, 0xff))
            .text_size(13.)
            .live(Live::Assertive)
            .child(zgx::compose::text("Something went wrong: RefCell already borrowed"));
        let handle = app.ui.mount(banner);
        app.frames(3);
        let scene = app.ui.scene.borrow();
        let mut stack = vec![handle.node()];
        let mut banner_root = None;
        while let Some(node) = stack.pop() {
            if is_banner_style(&scene.style(node)) {
                banner_root = Some(node);
                break;
            }
            stack.extend(scene.children(node).iter().rev().copied());
        }
        let root = banner_root.expect("the banner node");
        let style = scene.style(root);
        assert_eq!(
            style.layout_options.as_ref().and_then(|o| o.display),
            Some(Display::None),
            "the full-width banner is out of layout"
        );
        drop(scene);
        assert!(app.find("#host-errors-button").is_some(), "its message moved to the badge");
        app.click("#host-errors-button");
        app.frames(4);
        let texts = app.texts().join("|");
        assert!(texts.contains("RefCell already borrowed"), "{texts}");
        reset();
    }

    fn is_banner_style(style: &Style) -> bool {
        banner_style(style)
    }

    #[test]
    fn macos_traffic_lights_on_the_left_leave_the_badge_at_the_right_end() {
        reset();
        let controls = Rect::new(8., 0., 70., 38.);
        let mut app = mount_at(Some(Rect::new(88., 0., 812., 38.)), Some(controls));
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(4);
        record("a failure");
        app.frames(4);
        let badge = bounds(&mut app, "#host-errors-button");
        assert!(!overlap(badge, controls), "clear of the traffic lights: {badge:?} {controls:?}");
        assert!((badge.x + badge.width - (900. - PAD)).abs() < 0.5, "at the right end: {badge:?}");
        reset();
    }

    #[test]
    fn without_window_controls_the_badge_sits_clear_of_the_end() {
        reset();
        let mut app = mount_at(Some(Rect::new(0., 0., 900., 32.)), None);
        app.ui.scene.borrow_mut().resize(900., 640.);
        app.frames(4);
        record("a failure");
        app.frames(4);
        let badge = bounds(&mut app, "#host-errors-button");
        assert!((badge.x + badge.width - (900. - PAD)).abs() < 0.5, "{badge:?}");
        reset();
    }
}
