//! Agent visuals as sandboxed Luau programs.
//!
//! An agent's `show_visual` call carries a Luau script. The script builds its
//! data once and returns a view function; the view returns a tree of `ui.*`
//! nodes (layout, text, stats, tables, charts, controls, canvases, 3D scenes).
//! Crosspond renders that tree with native elements, so a visual scrolls, clips,
//! takes input, and sits on frosted glass exactly like the transcript around
//! it, on every platform. Interactivity is Lua: controls call handlers that
//! change the script's state, and Crosspond renders the view again.
//!
//! The style rules are the API: colors are theme tokens, text sizes are steps
//! on the transcript's type scale, the font is always the interface font, and
//! layout nodes have no fills, borders, or shadows to reach for.
//!
//! Scripts run in a Luau sandbox with no I/O, a memory cap, and a time budget
//! per call, so a runaway script fails with an error instead of freezing the
//! app. `math.random` is seeded from the visual's id before every call, so a
//! script's random data is the same on every render and every device.

pub mod assets;
mod draw;
pub mod image;
mod model;
mod node;
mod raster;
mod scene;
pub mod shader;
mod style;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value, VmState};

pub use assets::Assets;
pub use draw::{DrawCmd, DrawText, Pointer};
pub use node::{
    Axis, Canvas, Chart, ChartKind, Column, HandlerId, Node, NodeKind, NumberFormat, SceneNode,
    Series, ShaderNode, Span, Stack, Table_ as TableNode, Text,
};
pub use raster::{Quality, Raster, RasterLabel};
pub use scene::{
    Camera, CameraFrame, Environment, FaceView, Material, Prim, Projection, Scene, Sprite,
    TextureData, TextureSource, V3,
};
pub use style::{Align, CHART_SERIES, Color, Justify, TOKEN_NAMES, TextSize, Token, Weight};

/// Largest script `show_visual` accepts.
pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
/// Setup and view calls may take this long before they fail.
const CALL_BUDGET: Duration = Duration::from_millis(250);
/// A canvas or scene draw runs per frame while animating.
const DRAW_BUDGET: Duration = Duration::from_millis(60);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct VisualError {
    pub message: String,
}

impl VisualError {
    pub fn script(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<mlua::Error> for VisualError {
    fn from(error: mlua::Error) -> Self {
        Self::script(describe(&error))
    }
}

/// The innermost message of a Lua error, without mlua's wrapping.
fn describe(error: &mlua::Error) -> String {
    match error {
        // A Rust callback's error carries no position; take the script line
        // that called it from the traceback.
        mlua::Error::CallbackError { cause, traceback } => {
            let message = describe(cause);
            match traceback
                .lines()
                .find_map(|line| line.trim().strip_prefix("visual:"))
                .and_then(|rest| rest.split(':').next())
                .filter(|_| !message.starts_with("visual:"))
            {
                Some(line) => format!("visual:{line}: {message}"),
                None => message,
            }
        }
        mlua::Error::RuntimeError(message) => message.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::MemoryError(_) => {
            format!("the script used more than {} MB", MEMORY_LIMIT >> 20)
        }
        mlua::Error::WithContext { context, cause } => format!("{context}: {}", describe(cause)),
        other => node::short_error(other),
    }
}

/// Arguments a node passes to its handler.
#[derive(Debug, Clone, PartialEq)]
pub enum HandlerArg {
    None,
    Text(String),
    Bool(bool),
    Number(f64),
    Point(f32, f32),
}

/// One run of a canvas's draw function.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasDrawing {
    pub commands: Vec<DrawCmd>,
    /// The drawing read `g.pointer`, so it responds to where the pointer is.
    pub reads_pointer: bool,
}

/// Something a page's script asked the app to do (`ui.open`).
///
/// A script never reaches the app: it records a request, and the host decides
/// which requests it honours (a Bot Dashboard's script may open a chat, a task
/// or its settings — never start a turn, and never make chat after chat). The
/// request is `{ what, id? }`, all of it plain text.
///
/// **Only a handler may record one.** The view function is run to *draw*, on
/// every render — including the first, which nothing the reader did caused —
/// so an ask made there would act with no click (and again on every redraw).
/// `ui.open` called while the view renders (or while a canvas draws) records
/// nothing: it is a mistake in the script, and it must not be a chat the bot
/// made by being looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// What the script wants opened: `chat`, `task`, `settings`, `new-chat`,
    /// `home`, or whatever else it typed (the host refuses the rest by name).
    pub what: String,
    pub id: Option<String>,
}

/// Clears the handler gate when the handler's call ends, however it ends.
struct Acting(Rc<Cell<bool>>);

impl Drop for Acting {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// One visual's live program.
pub struct Visual {
    lua: Lua,
    view: Function,
    handlers: Vec<Function>,
    randomseed: Function,
    seed: i64,
    deadline: Rc<Cell<Option<Instant>>>,
    logs: Rc<RefCell<Vec<String>>>,
    /// What the script asked for with `ui.open`, newest last, until the host
    /// takes them.
    asks: Rc<RefCell<Vec<Ask>>>,
    /// Whether a **handler** is running: the only place `ui.open` is heard.
    /// The view's render, and a canvas's draw, leave it false.
    in_handler: Rc<Cell<bool>>,
    assets: Assets,
}

const MAX_LOG_LINES: usize = 200;

impl Visual {
    /// Compile and run a script's setup. `seed` keeps its random numbers
    /// stable (derive it from the visual's id).
    pub fn load(source: &str, seed: u64) -> Result<Self, VisualError> {
        Self::load_with(source, seed, None)
    }

    /// Compile and run a **page**'s script: a Dashboard's own (`dashboard.luau`,
    /// issue #425), which is shown for one bot and reads that bot's data.
    ///
    /// The data arrives as the global `data` — plain tables and strings, made
    /// from JSON the engine stamped, never a function and never a file. What the
    /// script may *do* with it is a request: `ui.open { what = "chat", id = … }`
    /// records an [`Ask`] the host reads and allows or refuses. The sandbox is
    /// the visual one (no I/O, memory cap, time budget), so a page cannot reach
    /// the engine, the network or the window on its own.
    pub fn load_page(
        source: &str,
        seed: u64,
        data: &serde_json::Value,
    ) -> Result<Self, VisualError> {
        Self::load_with(source, seed, Some(data))
    }

    fn load_with(
        source: &str,
        seed: u64,
        data: Option<&serde_json::Value>,
    ) -> Result<Self, VisualError> {
        if source.len() > MAX_SCRIPT_BYTES {
            return Err(VisualError::script(format!(
                "the script is over {} KB",
                MAX_SCRIPT_BYTES / 1024
            )));
        }
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::BIT,
            LuaOptions::default(),
        )?;
        lua.set_memory_limit(MEMORY_LIMIT)?;

        let deadline: Rc<Cell<Option<Instant>>> = Rc::default();
        let ticks = Cell::new(0u32);
        let watched = deadline.clone();
        lua.set_interrupt(move |_| {
            // Reading the clock on every safepoint is measurable; every 256th
            // is plenty to stop a runaway loop within a few milliseconds.
            let tick = ticks.get().wrapping_add(1);
            ticks.set(tick);
            if tick.is_multiple_of(256)
                && let Some(deadline) = watched.get()
                && Instant::now() > deadline
            {
                return Err(mlua::Error::RuntimeError(
                    "the script ran past its time budget (an endless loop, or too much work \
                     per render; precompute data at the top level)"
                        .into(),
                ));
            }
            Ok(VmState::Continue)
        });

        let globals = lua.globals();
        let logs: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = logs.clone();
        globals.set(
            "print",
            lua.create_function(move |_, args: mlua::Variadic<Value>| {
                let mut logs = sink.borrow_mut();
                if logs.len() < MAX_LOG_LINES {
                    let line: Vec<String> = args.iter().map(node::value_text).collect();
                    logs.push(line.join("\t"));
                }
                Ok(())
            })?,
        )?;
        let ui: Table = lua
            .load(include_str!("prelude.luau"))
            .set_name("=ui")
            .set_mode(mlua::chunk::ChunkMode::Text)
            .eval()?;
        ui.set(
            "fmt",
            lua.create_function(|_, (value, options): (f64, Option<Table>)| {
                let mut format = NumberFormat::default();
                if let Some(o) = options {
                    format.prefix = o.get::<Option<String>>("prefix")?.unwrap_or_default();
                    format.unit = o.get::<Option<String>>("unit")?.unwrap_or_default();
                    format.decimals = o
                        .get::<Option<f64>>("decimals")?
                        .map(|d| d.clamp(0.0, 6.0) as u8);
                }
                Ok(format.format(value))
            })?,
        )?;
        ui.set(
            "ticks",
            lua.create_function(|_, (lo, hi, count): (f64, f64, Option<usize>)| {
                Ok(nice_ticks(lo, hi, count.unwrap_or(5)))
            })?,
        )?;
        // `ui.open { what, id? }`: an ask, recorded for the host — the one
        // thing a page's script may reach for (issue #425, Phase 2). It returns
        // nothing: what happens is the host's to decide, never the script's.
        let asks: Rc<RefCell<Vec<Ask>>> = Rc::default();
        let recorded = asks.clone();
        let acting = Rc::new(Cell::new(false));
        let heard = acting.clone();
        ui.set(
            "open",
            lua.create_function(move |_, request: Table| {
                let field = |name: &str| -> mlua::Result<Option<String>> {
                    let value = request.get::<Option<Value>>(name)?;
                    Ok(value
                        .map(|value| node::value_text(&value))
                        .filter(|text| !text.is_empty()))
                };
                let Some(what) = field("what")? else {
                    return Err(mlua::Error::RuntimeError(
                        "ui.open needs `what` (\"chat\", \"task\", \"settings\" or \"new-chat\")"
                            .into(),
                    ));
                };
                // (What the reader pressed, not what drawing happened to do:
                // a view that asks while it renders is drawing, and a drawing
                // may not open a chat.)
                if !heard.get() {
                    return Ok(());
                }
                recorded.borrow_mut().push(Ask {
                    what,
                    id: field("id")?,
                });
                Ok(())
            })?,
        )?;
        globals.set("ui", ui)?;
        // A page's bot data, as the global `data`: plain tables and strings,
        // a copy of the Dashboard's own (so a page may read all of it and
        // write nothing back).
        let table = lua.create_table()?;
        if let Some(data) = data {
            json_into(&lua, &table, data)?;
        }
        globals.set("data", table)?;
        let math: Table = globals.get("math")?;
        let randomseed: Function = math.get("randomseed")?;
        lua.sandbox(true)?;

        let seed = (seed & 0x7fff_ffff) as i64;
        let visual_deadline = deadline.clone();
        let call = |f: &dyn Fn() -> mlua::Result<Value>| {
            visual_deadline.set(Some(Instant::now() + CALL_BUDGET));
            let result = f();
            visual_deadline.set(None);
            result
        };
        randomseed.call::<()>(seed)?;
        let returned = call(&|| {
            lua.load(source)
                .set_name("=visual")
                .set_mode(mlua::chunk::ChunkMode::Text)
                .eval::<Value>()
        })?;
        let view = match returned {
            Value::Function(view) => view,
            Value::Table(tree) => lua.create_function(move |_, ()| Ok(tree.clone()))?,
            Value::Nil => {
                return Err(VisualError::script(
                    "the script must end with `return function() return ui.column { ... } end` \
                     (or return a node)",
                ));
            }
            other => {
                return Err(VisualError::script(format!(
                    "the script returned a {}; return a view function or a ui node",
                    other.type_name()
                )));
            }
        };
        Ok(Self {
            lua,
            view,
            handlers: Vec::new(),
            randomseed,
            seed,
            deadline,
            logs,
            asks,
            in_handler: acting,
            assets: Assets::default(),
        })
    }

    /// What the script has asked for since the last [`Self::take_asks`].
    pub fn asks(&self) -> Vec<Ask> {
        self.asks.borrow().clone()
    }

    /// Take the asks the script has recorded, oldest first.
    pub fn take_asks(&mut self) -> Vec<Ask> {
        std::mem::take(&mut self.asks.borrow_mut())
    }

    /// Give the script its asset files (textures, models).
    pub fn with_assets(mut self, assets: Assets) -> Self {
        self.assets = assets;
        self
    }

    pub fn assets(&self) -> &Assets {
        &self.assets
    }

    fn budgeted<R>(
        &self,
        budget: Duration,
        f: impl FnOnce() -> mlua::Result<R>,
    ) -> Result<R, VisualError> {
        self.randomseed.call::<()>(self.seed)?;
        self.deadline.set(Some(Instant::now() + budget));
        let result = f();
        self.deadline.set(None);
        Ok(result?)
    }

    /// Run the view and parse its tree. Handler ids in the tree stay valid
    /// until the next render.
    pub fn render(&mut self) -> Result<Node, VisualError> {
        let value = self.budgeted(CALL_BUDGET, || self.view.call::<Value>(()))?;
        let mut parser = node::Parser::new();
        let deadline = Instant::now() + CALL_BUDGET;
        self.deadline.set(Some(deadline));
        let tree = parser.root(value);
        self.deadline.set(None);
        let tree = tree?;
        self.handlers = parser.handlers;
        Ok(tree)
    }

    fn handler(&self, id: HandlerId) -> Result<&Function, VisualError> {
        self.handlers
            .get(id.0 as usize)
            .ok_or_else(|| VisualError::script("stale handler"))
    }

    /// Call an event handler. The caller renders again afterwards.
    pub fn call(&mut self, id: HandlerId, arg: HandlerArg) -> Result<(), VisualError> {
        let handler = self.handler(id)?.clone();
        // (A handler is the one place `ui.open` is heard: set for the call,
        // cleared before the caller renders the view again.)
        self.in_handler.set(true);
        // (`finally`: a handler that errors still leaves the gate shut, so a
        // render after a failed click hears nothing.)
        let guard = Acting(self.in_handler.clone());
        let outcome = self.budgeted(CALL_BUDGET, || match arg {
            HandlerArg::None => handler.call::<()>(()),
            HandlerArg::Text(text) => handler.call::<()>(text),
            HandlerArg::Bool(b) => handler.call::<()>(b),
            HandlerArg::Number(n) => handler.call::<()>(n),
            HandlerArg::Point(x, y) => handler.call::<()>((x, y)),
        });
        drop(guard);
        outcome
    }

    /// Run a canvas's draw function at a size, in design pixels.
    pub fn draw_canvas(
        &mut self,
        id: HandlerId,
        width: f32,
        height: f32,
        time: f64,
        pointer: Option<Pointer>,
    ) -> Result<Vec<DrawCmd>, VisualError> {
        Ok(self
            .draw_canvas_traced(id, width, height, time, pointer)?
            .commands)
    }

    /// [`Visual::draw_canvas`], also reporting whether the drawing read the
    /// pointer.
    pub fn draw_canvas_traced(
        &mut self,
        id: HandlerId,
        width: f32,
        height: f32,
        time: f64,
        pointer: Option<Pointer>,
    ) -> Result<CanvasDrawing, VisualError> {
        let draw = self.handler(id)?.clone();
        let graphics = self
            .lua
            .create_userdata(draw::Graphics::new(width, height, time, pointer))?;
        self.budgeted(DRAW_BUDGET, || {
            draw.call::<()>((&graphics, width, height, time))
        })?;
        let graphics = graphics.take::<draw::Graphics>()?;
        Ok(CanvasDrawing {
            reads_pointer: graphics.read_pointer.get(),
            commands: graphics.commands,
        })
    }

    /// Run a scene's draw function.
    pub fn draw_scene(&mut self, id: HandlerId, time: f64) -> Result<Scene, VisualError> {
        let draw = self.handler(id)?.clone();
        let scene = self
            .lua
            .create_userdata(Scene::with_assets(time, self.assets.clone()))?;
        self.budgeted(DRAW_BUDGET, || draw.call::<()>((&scene, time)))?;
        Ok(scene.take::<Scene>()?)
    }

    /// Lines the script printed, oldest first.
    pub fn logs(&self) -> Vec<String> {
        self.logs.borrow().clone()
    }
}

/// Round tick values covering `lo..=hi`, about `count` of them.
pub fn nice_ticks(lo: f64, hi: f64, count: usize) -> Vec<f64> {
    let (lo, hi) = if hi < lo { (hi, lo) } else { (lo, hi) };
    if !lo.is_finite() || !hi.is_finite() {
        return Vec::new();
    }
    if (hi - lo).abs() < f64::EPSILON {
        return vec![lo];
    }
    let raw = (hi - lo) / count.max(1) as f64;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = magnitude
        * if normalized < 1.5 {
            1.0
        } else if normalized < 3.0 {
            2.0
        } else if normalized < 7.0 {
            5.0
        } else {
            10.0
        };
    let mut out = Vec::new();
    let mut v = (lo / step).ceil() * step;
    // Snap away float noise (0.6000000000000001) at the step's precision.
    let digits = 10f64.powi((-step.log10().floor()).max(0.0) as i32);
    while v <= hi + step * 1e-9 && out.len() < 100 {
        out.push(((v / step).round() * step * digits).round() / digits);
        v += step;
    }
    out
}

/// What `show_visual` learned by running a script before showing it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub nodes: usize,
    pub interactions: usize,
    pub logs: Vec<String>,
}

/// Run a script the way the desktop will: setup, the first render, every
/// canvas and scene draw, and then each tab, toggle, slider end, and button
/// once with a render after each. The first failure comes back with where
/// it happened, so the agent can fix the script before the reader sees it.
pub fn check(source: &str, seed: u64) -> Result<Report, VisualError> {
    check_with_assets(source, seed, Assets::default())
}

/// [`check`] for a script shipped with asset files.
pub fn check_with_assets(source: &str, seed: u64, assets: Assets) -> Result<Report, VisualError> {
    let mut visual = Visual::load(source, seed)?.with_assets(assets);
    let tree = visual.render()?;
    let mut report = Report::default();
    exercise_draws(&mut visual, &tree, &mut report)?;

    let mut interactions = Vec::new();
    collect_interactions(&tree, &mut interactions);
    for (describe, path, arg) in interactions.into_iter().take(24) {
        // Ids are per render; find the control again in the current tree.
        let current = visual.render()?;
        let Some(id) = handler_at(&current, &path) else {
            continue;
        };
        visual
            .call(id, arg)
            .and_then(|()| {
                let tree = visual.render()?;
                exercise_draws(&mut visual, &tree, &mut Report::default())
            })
            .map_err(|e| VisualError::script(format!("after {describe}: {}", e.message)))?;
        report.interactions += 1;
    }
    report.logs = visual.logs();
    Ok(report)
}

fn exercise_draws(
    visual: &mut Visual,
    node: &Node,
    report: &mut Report,
) -> Result<(), VisualError> {
    report.nodes += 1;
    match &node.kind {
        NodeKind::Canvas(canvas) => {
            let frames: &[f64] = if canvas.animate { &[0.0, 1.5] } else { &[0.0] };
            for time in frames {
                visual
                    .draw_canvas(
                        canvas.draw,
                        640.0,
                        canvas.height,
                        *time,
                        Some(Pointer {
                            x: 320.0,
                            y: canvas.height / 2.0,
                            down: false,
                        }),
                    )
                    .map_err(|e| VisualError::script(format!("in a canvas draw: {}", e.message)))?;
            }
        }
        NodeKind::Scene(scene) => {
            let drawn = visual
                .draw_scene(scene.draw, 0.0)
                .map_err(|e| VisualError::script(format!("in a scene draw: {}", e.message)))?;
            if drawn
                .project(
                    Camera {
                        yaw: scene.yaw,
                        pitch: scene.pitch,
                        zoom: scene.zoom,
                    },
                    640.0,
                    scene.height,
                )
                .prims
                .is_empty()
                && drawn.sprites().is_empty()
            {
                return Err(VisualError::script(
                    "a scene draw added no geometry (use s:box, s:sphere, s:surface, s:mesh, \
                     s:line, s:point, s:model, s:sprite)",
                ));
            }
            for texture in drawn.textures() {
                if let TextureData::Encoded(bytes) = &texture.data {
                    crate::image::dimensions(bytes).map_err(|e| {
                        VisualError::script(format!(
                            "in a scene draw: {}: {e}",
                            texture.key.trim_start_matches("asset:")
                        ))
                    })?;
                }
            }
        }
        NodeKind::Shader(shader) => {
            let names: Vec<String> = shader.inputs.iter().map(|(n, _)| n.clone()).collect();
            for (i, buffer) in shader.buffers.iter().enumerate() {
                crate::shader::validate(buffer, &names)
                    .map_err(|e| VisualError::script(format!("in shader buffer {}: {e}", i + 1)))?;
            }
            crate::shader::validate(&shader.code, &names).map_err(VisualError::script)?;
            for name in &shader.textures {
                visual
                    .assets
                    .require(name)
                    .and_then(|bytes| {
                        crate::image::dimensions(&bytes).map_err(|e| format!("'{name}': {e}"))
                    })
                    .map_err(|e| VisualError::script(format!("shader textures: {e}")))?;
            }
        }
        _ => {}
    }
    for child in children(node) {
        exercise_draws(visual, child, report)?;
    }
    Ok(())
}

/// Child nodes in render order, including table cells.
pub fn children(node: &Node) -> Box<dyn Iterator<Item = &Node> + '_> {
    match &node.kind {
        NodeKind::Stack(stack) => Box::new(stack.children.iter()),
        NodeKind::Grid { children, .. } => Box::new(children.iter()),
        NodeKind::Table(table) => Box::new(table.rows.iter().flatten()),
        _ => Box::new(std::iter::empty()),
    }
}

type Interaction = (String, Vec<usize>, HandlerArg);

fn collect_interactions(node: &Node, out: &mut Vec<Interaction>) {
    fn walk(node: &Node, path: &mut Vec<usize>, out: &mut Vec<Interaction>) {
        match &node.kind {
            NodeKind::Tabs { options, value, .. } => {
                for option in options.iter().filter(|o| *o != value) {
                    out.push((
                        format!("selecting tab '{option}'"),
                        path.clone(),
                        HandlerArg::Text(option.clone()),
                    ));
                }
                out.push((
                    format!("selecting tab '{value}'"),
                    path.clone(),
                    HandlerArg::Text(value.clone()),
                ));
            }
            NodeKind::Toggle { label, value, .. } => {
                out.push((
                    format!("switching '{label}'"),
                    path.clone(),
                    HandlerArg::Bool(!value),
                ));
            }
            NodeKind::Slider {
                label, min, max, ..
            } => {
                let name = label.as_deref().unwrap_or("a slider");
                out.push((
                    format!("moving {name} to its maximum"),
                    path.clone(),
                    HandlerArg::Number(*max),
                ));
                out.push((
                    format!("moving {name} to its minimum"),
                    path.clone(),
                    HandlerArg::Number(*min),
                ));
            }
            NodeKind::Button { label, .. } => {
                out.push((
                    format!("pressing '{label}'"),
                    path.clone(),
                    HandlerArg::None,
                ));
            }
            NodeKind::Stack(Stack {
                on_click: Some(_), ..
            }) => {
                out.push(("clicking a row".into(), path.clone(), HandlerArg::None));
            }
            _ => {}
        }
        for (ix, child) in children(node).enumerate() {
            path.push(ix);
            walk(child, path, out);
            path.pop();
        }
    }
    walk(node, &mut Vec::new(), out);
}

fn handler_at(node: &Node, path: &[usize]) -> Option<HandlerId> {
    let mut node = node;
    for ix in path {
        node = children(node).nth(*ix)?;
    }
    match &node.kind {
        NodeKind::Tabs { on_change, .. }
        | NodeKind::Toggle { on_change, .. }
        | NodeKind::Slider { on_change, .. } => Some(*on_change),
        NodeKind::Button { on_click, .. } => Some(*on_click),
        NodeKind::Stack(Stack { on_click, .. }) => *on_click,
        _ => None,
    }
}

/// Compile a script without running it: whether it would load at all.
///
/// The engine checks a bot's `dashboard.luau` with this before the app is
/// given it (issue #425, Phase 2), so a file with a syntax error is reported
/// with its line instead of failing later inside a window. Running is
/// [`Visual::load`]'s job, and its sandbox's.
pub fn compile(source: &str) -> Result<(), VisualError> {
    if source.len() > MAX_SCRIPT_BYTES {
        return Err(VisualError::script(format!(
            "the script is over {} KB",
            MAX_SCRIPT_BYTES / 1024
        )));
    }
    let lua = Lua::new();
    lua.load(source)
        .set_name("=dashboard")
        .set_mode(mlua::chunk::ChunkMode::Text)
        .into_function()?;
    Ok(())
}

/// A stable seed from a visual's id.
pub fn seed_for(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Fill `table` from `json`: objects as string keys, arrays as 1..n, and only
/// strings, numbers, booleans and nil-valued holes — a page's data is plain
/// tables all the way down (a script cannot meet a function through it).
fn json_into(lua: &Lua, table: &Table, json: &serde_json::Value) -> mlua::Result<()> {
    match json {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(text) => table.set(key.as_str(), text.as_str())?,
                    serde_json::Value::Bool(flag) => table.set(key.as_str(), *flag)?,
                    serde_json::Value::Number(number) => {
                        table.set(key.as_str(), number.as_f64().unwrap_or(0.))?
                    }
                    other => {
                        let child = lua.create_table()?;
                        json_into(lua, &child, other)?;
                        table.set(key.as_str(), child)?;
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                match value {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(text) => table.set(index + 1, text.as_str())?,
                    serde_json::Value::Bool(flag) => table.set(index + 1, *flag)?,
                    serde_json::Value::Number(number) => {
                        table.set(index + 1, number.as_f64().unwrap_or(0.))?
                    }
                    other => {
                        let child = lua.create_table()?;
                        json_into(lua, &child, other)?;
                        table.set(index + 1, child)?;
                    }
                }
            }
        }
        other => {
            let _ = other;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
