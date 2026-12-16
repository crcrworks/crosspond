//! Inline audio playback for chat messages: a host-side service that decodes
//! MP3, WAV, FLAC, M4A (AAC/ALAC), AAC, Ogg Vorbis and AIFF files and plays
//! them through CPAL, with pause and seek.
//!
//! The decoder and output live in a helper process (`--audio-helper`), not in
//! the app: on macOS an in-app CoreAudio output stream (AVAudioPlayer, NSSound
//! or CPAL in this process) takes a CoreAudio assertion that lifts the app's
//! whole process coalition while audio plays, and on macOS 27.2 that can
//! deadlock in the kernel against an agent's `exec` (src/system_sound.rs).
//! On macOS the helper is submitted through `launchctl submit`, so it runs in
//! its own coalition and the app's stays untouched; on other platforms it is a
//! plain child process. The two speak newline-delimited JSON over a loopback
//! TCP connection authenticated by a per-launch token.
//!
//! Scripts see two calls:
//!   audio.command { action = "play"|"pause"|"seek"|"stop"|"volume",
//!                   track, path?, positionMs?, volume? } → state
//!   audio.state {}                                           → state (sync)
//! State is `{ track, status = "stopped"|"playing"|"paused"|"error",
//! positionMs, durationMs, error? }`. One track plays at a time; starting
//! another replaces it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Value};

/// Longest decoded audio kept in memory (frames at the output rate; about
/// eight minutes of 48 kHz stereo). Files past it are refused and the player
/// falls back to its chip/link.
const MAX_DECODED_FRAMES: usize = 48_000 * 60 * 8;

#[derive(Clone, Default)]
struct State {
    track: String,
    status: String,
    position_ms: u64,
    duration_ms: u64,
    error: Option<String>,
}

impl State {
    fn json(&self) -> Json {
        let mut out = json!({
            "track": self.track,
            "status": self.status,
            "positionMs": self.position_ms,
            "durationMs": self.duration_ms,
        });
        if let Some(why) = &self.error {
            out["error"] = Json::String(why.clone());
        }
        out
    }

    fn value(&self) -> Value {
        let mut fields = vec![
            ("track", Value::from(self.track.as_str())),
            ("status", Value::from(if self.status.is_empty() { "stopped" } else { self.status.as_str() })),
            ("positionMs", Value::from(self.position_ms as f64)),
            ("durationMs", Value::from(self.duration_ms as f64)),
        ];
        if let Some(why) = &self.error {
            fields.push(("error", Value::from(why.as_str())));
        }
        Value::record(fields)
    }
}

impl State {
    fn from_json(v: &Json) -> Self {
        Self {
            track: v["track"].as_str().unwrap_or_default().to_string(),
            status: v["status"].as_str().unwrap_or("stopped").to_string(),
            position_ms: v["positionMs"].as_u64().unwrap_or(0),
            duration_ms: v["durationMs"].as_u64().unwrap_or(0),
            error: v["error"].as_str().map(str::to_string),
        }
    }
}

struct Connection {
    writer: TcpStream,
    label: Option<String>,
}

struct Service {
    state: Arc<Mutex<State>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Json, String>>>>>,
    next_id: AtomicU64,
    conn: Mutex<Option<Connection>>,
    connecting: Mutex<()>,
}

static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();

fn service() -> Arc<Service> {
    SERVICE
        .get_or_init(|| {
            Arc::new(Service {
                state: Arc::new(Mutex::new(State {
                    status: "stopped".into(),
                    ..State::default()
                })),
                pending: Arc::new(Mutex::new(HashMap::new())),
                next_id: AtomicU64::new(1),
                conn: Mutex::new(None),
                connecting: Mutex::new(()),
            })
        })
        .clone()
}

/// The app's helper-process entry: `--audio-helper <port> <token>`.
pub fn helper_args(args: &[String]) -> Option<(u16, String)> {
    if args.first().map(String::as_str) != Some("--audio-helper") {
        return None;
    }
    let port = args.get(1)?.parse::<u16>().ok()?;
    let token = args.get(2)?.clone();
    Some((port, token))
}

/// Runs the playback helper: connects back to the app, then serves commands
/// until the app closes the connection (or sends `quit`).
pub fn run_helper(port: u16, token: String) -> i32 {
    let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return 1;
    };
    let _ = stream.set_nodelay(true);
    let mut writer = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return 1,
    };
    let hello = json!({ "hello": token });
    if writeln!(writer, "{hello}").is_err() {
        return 1;
    }
    let reader_stream = stream;
    let (tx, rx) = mpsc::channel::<Json>();
    std::thread::spawn(move || {
        let reader = BufReader::new(reader_stream);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Json>(&line) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
        let _ = tx.send(json!({ "disconnect": true }));
    });
    let mut player = Player::new();
    let mut last_tick = Instant::now();
    loop {
        while let Ok(msg) = rx.try_recv() {
            if handle_helper_message(&mut player, &mut writer, msg).is_err() {
                return 0;
            }
        }
        if player.playing() && last_tick.elapsed() >= Duration::from_millis(100) {
            player.tick();
            let state = player.state_json();
            let _ = writeln!(writer, "{}", json!({ "state": state }));
            last_tick = Instant::now();
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(msg) => {
                if handle_helper_message(&mut player, &mut writer, msg).is_err() {
                    return 0;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return 0,
        }
    }
}

/// Returns Err(()) when the connection should end.
fn handle_helper_message(player: &mut Player, writer: &mut TcpStream, msg: Json) -> Result<(), ()> {
    if msg["disconnect"].as_bool() == Some(true) || msg["action"].as_str() == Some("quit") {
        return Err(());
    }
    let Some(id) = msg["id"].as_u64() else {
        return Ok(());
    };
    let action = msg["action"].as_str().unwrap_or_default();
    let result = player.command(action, &msg);
    let state = player.state_json();
    let reply = match result {
        Ok(()) => json!({ "id": id, "ok": true, "state": state }),
        Err(why) => json!({ "id": id, "ok": false, "error": why, "state": state }),
    };
    if writeln!(writer, "{reply}").is_err() || writer.flush().is_err() {
        return Err(());
    }
    Ok(())
}

// ── app-side service ────────────────────────────────────────────────────────

pub fn install(host: &ScriptHost) {
    host.function("audio.state", |_| service().state_value());
    host.async_action("audio.command", |arg| {
        let action = arg.field("action").map(crate::auth::text).unwrap_or_default();
        let track = arg.field("track").map(crate::auth::text).unwrap_or_default();
        let path = arg.field("path").map(crate::auth::text).unwrap_or_default();
        let position = arg.field("position_ms").and_then(Value::as_f64);
        let volume = arg.field("volume").and_then(Value::as_f64);
        async move {
            let state = tokio::task::spawn_blocking(move || {
                let mut params = json!({ "action": action, "track": track });
                if !path.is_empty() {
                    params["path"] = Json::String(path);
                }
                if let Some(p) = position {
                    params["positionMs"] = json!(p.max(0.0).round() as u64);
                }
                if let Some(v) = volume {
                    params["volume"] = json!(v.clamp(0.0, 1.0));
                }
                service().request(params)
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(State::from_json(&state).value())
        }
    });
}

impl Service {
    fn state_value(&self) -> Value {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .value()
    }

    fn request(&self, params: Json) -> Result<Json, String> {
        let mut last_error = String::from("audio playback is unavailable");
        for _ in 0..2 {
            let mut conn_guard = match self.ensure_connection() {
                Ok(g) => g,
                Err(e) => {
                    last_error = e;
                    continue;
                }
            };
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = mpsc::channel();
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, tx);
            let mut msg = params.clone();
            msg["id"] = json!(id);
            let write = conn_guard
                .as_mut()
                .and_then(|c| writeln!(c.writer, "{msg}").ok().and_then(|_| c.writer.flush().ok()));
            if write.is_none() {
                self.pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                *conn_guard = None;
                last_error = "audio playback isn't running".into();
                continue;
            }
            drop(conn_guard);
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    self.pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&id);
                    last_error = "audio playback timed out".into();
                }
            }
        }
        Err(last_error)
    }

    fn ensure_connection(&self) -> Result<std::sync::MutexGuard<'_, Option<Connection>>, String> {
        let mut guard = self.conn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return Ok(guard);
        }
        let _one = self.connecting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return Ok(guard);
        }
        let (conn, reader) = connect_helper()?;
        *guard = Some(conn);
        let state = self.state.clone();
        let pending = self.pending.clone();
        std::thread::spawn(move || reader_loop(reader, state, pending));
        Ok(guard)
    }
}

fn connect_helper() -> Result<(Connection, TcpStream), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("audio playback couldn't start: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("audio playback couldn't start: {e}"))?
        .port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let token = format!("{}-{}", std::process::id(), now_nanos());
    let label = spawn_helper(port, &token)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("audio playback couldn't connect: {e}")),
        }
    };
    let _ = listener.set_nonblocking(true);
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| format!("audio playback couldn't connect: {e}"))?;
    let hello: Json = serde_json::from_str(line.trim()).map_err(|_| "audio playback gave a bad hello".to_string())?;
    if hello["hello"].as_str() != Some(token.as_str()) {
        return Err("audio playback gave a bad hello".into());
    }
    let _ = stream.set_read_timeout(None);
    // Hand the already-buffered reader's stream back for the reader thread.
    Ok((Connection { writer: stream, label }, reader.into_inner()))
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn spawn_helper(port: u16, token: &str) -> Result<Option<String>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("audio playback couldn't start: {e}"))?;
    let label = format!("dev.zeron.zgx.audio.{}.{}", std::process::id(), now_nanos());
    let status = std::process::Command::new("/bin/launchctl")
        .arg("submit")
        .arg("-l")
        .arg(&label)
        .arg("--")
        .arg(&exe)
        .arg("--audio-helper")
        .arg(port.to_string())
        .arg(token)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("audio playback couldn't start: {e}"))?;
    if !status.success() {
        return Err("audio playback couldn't start".into());
    }
    Ok(Some(label))
}

#[cfg(not(target_os = "macos"))]
fn spawn_helper(port: u16, token: &str) -> Result<Option<String>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("audio playback couldn't start: {e}"))?;
    std::process::Command::new(exe)
        .arg("--audio-helper")
        .arg(port.to_string())
        .arg(token)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("audio playback couldn't start: {e}"))?;
    Ok(None)
}

fn reader_loop(reader: TcpStream, state: Arc<Mutex<State>>, pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Json, String>>>>>) {
    let reader = BufReader::new(reader);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Json>(&line) else { continue };
        if let Some(s) = msg.get("state") {
            let next = State::from_json(s);
            *state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = next;
        }
        if let Some(id) = msg["id"].as_u64()
            && let Some(tx) = pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id)
        {
            if msg["ok"].as_bool() == Some(true) {
                let _ = tx.send(Ok(msg["state"].clone()));
            } else {
                let _ = tx.send(Err(msg["error"].as_str().unwrap_or("audio playback failed").to_string()));
            }
        }
    }
    let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.status = "stopped".into();
    state.position_ms = 0;
    state.error = Some("audio playback stopped".into());
}

// ── helper-side player ──────────────────────────────────────────────────────

struct Shared {
    samples: Vec<f32>,
    channels: usize,
    rate: u32,
    position: usize,
    playing: bool,
    volume: f32,
    track: String,
    path: String,
    error: Option<String>,
}

impl Shared {
    fn total_frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels
        }
    }

    fn state(&self) -> State {
        let total = self.total_frames();
        let ms = |frames: usize| if self.rate == 0 { 0 } else { frames as u64 * 1000 / self.rate as u64 };
        let status = if self.error.is_some() {
            "error"
        } else if self.playing {
            "playing"
        } else if !self.track.is_empty() && self.position > 0 && self.position < total {
            "paused"
        } else {
            "stopped"
        };
        State {
            track: self.track.clone(),
            status: status.into(),
            position_ms: ms(self.position),
            duration_ms: ms(total),
            error: self.error.clone(),
        }
    }
}

struct Player {
    shared: Arc<Mutex<Shared>>,
    stream: Option<cpal::Stream>,
    device_rate: u32,
    device_channels: usize,
}

impl Player {
    fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                samples: Vec::new(),
                channels: 0,
                rate: 0,
                position: 0,
                playing: false,
                volume: 1.0,
                track: String::new(),
                path: String::new(),
                error: None,
            })),
            stream: None,
            device_rate: 0,
            device_channels: 0,
        }
    }

    fn state_json(&self) -> Json {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state()
            .json()
    }

    fn playing(&self) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .playing
    }

    fn tick(&self) {
        let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.playing && s.position >= s.total_frames() {
            s.playing = false;
            s.position = 0;
        }
    }

    fn set_error(&self, track: &str, why: String) -> String {
        let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.playing = false;
        s.samples.clear();
        s.channels = 0;
        s.rate = 0;
        s.position = 0;
        s.track = track.to_string();
        s.path.clear();
        s.error = Some(why.clone());
        why
    }

    fn ensure_stream(&mut self) -> Result<(u32, usize), String> {
        if self.stream.is_some() {
            return Ok((self.device_rate, self.device_channels));
        }
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| "no audio output device".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("no audio output configuration: {e}"))?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let rate = config.sample_rate;
        let channels = config.channels as usize;
        if channels == 0 || channels > 8 {
            return Err("unsupported audio output".into());
        }
        let shared = self.shared.clone();
        let stream = build_output(&device, &config, format, shared)?;
        stream.play().map_err(|e| format!("audio output couldn't start: {e}"))?;
        self.stream = Some(stream);
        self.device_rate = rate;
        self.device_channels = channels;
        Ok((rate, channels))
    }

    fn command(&mut self, action: &str, msg: &Json) -> Result<(), String> {
        let track = msg["track"].as_str().unwrap_or_default();
        match action {
            "play" => self.play(track, msg),
            "pause" => {
                let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if track.is_empty() || s.track == track {
                    s.playing = false;
                    if s.error.is_none() && !s.track.is_empty() && s.total_frames() > 0 {
                        // status reported as paused while position is mid-track
                    }
                }
                Ok(())
            }
            "stop" => {
                let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if track.is_empty() || s.track == track {
                    s.playing = false;
                    s.position = 0;
                }
                Ok(())
            }
            "seek" => {
                let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !track.is_empty() && s.track != track {
                    return Ok(());
                }
                let target = msg["positionMs"].as_u64().unwrap_or(0);
                let frame = if s.rate == 0 { 0 } else { (target as u128 * s.rate as u128 / 1000) as usize };
                s.position = frame.min(s.total_frames());
                s.error = None;
                Ok(())
            }
            "volume" => {
                let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                s.volume = msg["volume"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32;
                Ok(())
            }
            "state" => Ok(()),
            _ => Err("unknown audio command".into()),
        }
    }

    fn play(&mut self, track: &str, msg: &Json) -> Result<(), String> {
        let path = msg["path"].as_str().unwrap_or_default();
        let same = {
            let s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            !path.is_empty() && s.track == track && s.path == path && s.error.is_none() && s.total_frames() > 0
        };
        if same {
            let (rate, _channels) = self.ensure_stream()?;
            let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ms) = msg["positionMs"].as_u64() {
                s.position = ((ms as u128 * rate as u128 / 1000) as usize).min(s.total_frames());
            } else if s.position >= s.total_frames() {
                s.position = 0;
            }
            s.playing = true;
            s.error = None;
            if let Some(stream) = &self.stream {
                stream.play().map_err(|e| format!("audio output couldn't start: {e}"))?;
            }
            return Ok(());
        }
        if path.is_empty() {
            return Err(self.set_error(track, "no audio file was given".into()));
        }
        let decoded = match decode_file(Path::new(path)) {
            Ok(d) => d,
            Err(e) => return Err(self.set_error(track, e)),
        };
        let (rate, channels) = match self.ensure_stream() {
            Ok(spec) => spec,
            Err(e) => return Err(self.set_error(track, e)),
        };
        let samples = resample_interleaved(&decoded.samples, decoded.channels, decoded.rate, channels, rate);
        let total = samples.len() / channels;
        if samples.len() > MAX_DECODED_FRAMES.saturating_mul(channels) {
            return Err(self.set_error(track, "the audio file is too long to play".into()));
        }
        let position = msg["positionMs"]
            .as_u64()
            .map(|ms| ((ms as u128 * rate as u128 / 1000) as usize).min(total))
            .unwrap_or(0);
        {
            let mut s = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.samples = samples;
            s.channels = channels;
            s.rate = rate;
            s.position = position;
            s.playing = true;
            s.track = track.to_string();
            s.path = path.to_string();
            s.error = None;
        }
        if let Some(stream) = &self.stream {
            stream.play().map_err(|e| format!("audio output couldn't start: {e}"))?;
        }
        Ok(())
    }
}

fn build_output(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    shared: Arc<Mutex<Shared>>,
) -> Result<cpal::Stream, String> {
    use cpal::SampleFormat;
    macro_rules! make {
        ($t:ty) => {
            output_stream::<$t>(device, config.clone(), shared).map_err(|e| e.to_string())
        };
    }
    match format {
        SampleFormat::F32 => make!(f32),
        SampleFormat::F64 => make!(f64),
        SampleFormat::I16 => make!(i16),
        SampleFormat::U16 => make!(u16),
        SampleFormat::I32 => make!(i32),
        SampleFormat::U32 => make!(u32),
        SampleFormat::I8 => make!(i8),
        SampleFormat::U8 => make!(u8),
        _ => Err("unsupported audio sample format".into()),
    }
}

fn output_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Mutex<Shared>>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let errors = shared.clone();
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            let mut s = match shared.try_lock() {
                Ok(s) => s,
                Err(_) => {
                    for sample in out.iter_mut() {
                        *sample = T::from_sample(0.0);
                    }
                    return;
                }
            };
            let usable = s.playing && s.channels == channels;
            for frame in out.chunks_exact_mut(channels) {
                if usable && s.position < s.total_frames() {
                    let base = s.position * s.channels;
                    for (c, sample) in frame.iter_mut().enumerate() {
                        let v = s.samples.get(base + c).copied().unwrap_or(0.0) * s.volume;
                        *sample = T::from_sample(v);
                    }
                    s.position += 1;
                } else {
                    for sample in frame.iter_mut() {
                        *sample = T::from_sample(0.0);
                    }
                }
            }
            // (If stalled, keep a stopped track paused rather than looping.)
            if usable && s.position >= s.total_frames() {
                s.playing = false;
                s.position = 0;
            }
        },
        move |_err| {
            let _ = &errors;
        },
        None,
    )
    .map_err(|e| e.to_string())
}

struct Decoded {
    samples: Vec<f32>,
    channels: usize,
    rate: u32,
}

fn decode_file(path: &Path) -> Result<Decoded, String> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::formats::TrackType;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    let meta = std::fs::metadata(path).map_err(|e| format!("the audio file can't be read: {e}"))?;
    if !meta.is_file() {
        return Err("that audio path isn't a file".into());
    }
    if meta.len() > zeron_proto::AUDIO_MAX_BYTES as u64 {
        return Err("the audio file is too large to play".into());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "oga" | "aiff" | "aif") {
        return Err("that audio format isn't supported".into());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("the audio file can't be opened: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(&ext);
    let format_opts: FormatOptions = Default::default();
    let meta_opts: MetadataOptions = Default::default();
    let dec_opts: AudioDecoderOptions = Default::default();
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, format_opts, meta_opts)
        .map_err(|e| format!("the audio file isn't playable: {e}"))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| "the file has no audio track".to_string())?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| "the audio track has no codec".to_string())?
        .clone();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &dec_opts)
        .map_err(|e| format!("the audio codec isn't supported: {e}"))?;
    let mut samples: Vec<f32> = Vec::new();
    let mut channels = 0usize;
    let mut rate = 0u32;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => {
                return Err("the audio file changed format while reading".into());
            }
            Err(e) => return Err(format!("the audio file couldn't be read: {e}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio_buf) => {
                if audio_buf.frames() == 0 {
                    continue;
                }
                if channels == 0 {
                    channels = audio_buf.spec().channels().count();
                    rate = audio_buf.spec().rate();
                    if channels == 0 || rate == 0 {
                        return Err("the audio track is empty".into());
                    }
                }
                let count = audio_buf.samples_interleaved();
                if samples.len().saturating_add(count) > MAX_DECODED_FRAMES.saturating_mul(channels) {
                    return Err("the audio file is too long to play".into());
                }
                let at = samples.len();
                samples.resize(at + count, 0.0);
                audio_buf.copy_to_slice_interleaved(&mut samples[at..]);
            }
            Err(Error::DecodeError(_)) => continue,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("the audio file couldn't be decoded: {e}")),
        }
    }
    if samples.is_empty() || channels == 0 || rate == 0 {
        return Err("the audio file has no sound".into());
    }
    Ok(Decoded { samples, channels, rate })
}

/// Maps source channels to `dst_channels` and linearly resamples from
/// `src_rate` to `dst_rate`, returning interleaved f32 frames.
fn resample_interleaved(src: &[f32], src_channels: usize, src_rate: u32, dst_channels: usize, dst_rate: u32) -> Vec<f32> {
    if src_channels == 0 || src_rate == 0 || dst_channels == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let src_frames = src.len() / src_channels;
    if src_rate == dst_rate && src_channels == dst_channels {
        return src.to_vec();
    }
    let dst_frames = if src_rate == dst_rate {
        src_frames
    } else {
        ((src_frames as u64 * dst_rate as u64) / src_rate as u64) as usize
    };
    let mut out = Vec::with_capacity(dst_frames * dst_channels);
    let channel = |frame: usize, c: usize| -> f32 {
        let base = frame * src_channels;
        if src_channels == 1 {
            src[base]
        } else if dst_channels == 1 {
            let mut sum = 0.0;
            for k in 0..src_channels {
                sum += src[base + k];
            }
            sum / src_channels as f32
        } else {
            src[base + c.min(src_channels - 1)]
        }
    };
    for i in 0..dst_frames {
        let pos = i as f64 * src_rate as f64 / dst_rate as f64;
        let a = (pos.floor() as usize).min(src_frames.saturating_sub(1));
        let b = (a + 1).min(src_frames.saturating_sub(1));
        let frac = (pos - a as f64) as f32;
        for c in 0..dst_channels {
            let va = channel(a, c);
            let vb = channel(b, c);
            let v = if src_channels == 1 && dst_channels > 1 {
                // mono -> every output channel carries the same sample
                va + (vb - va) * frac
            } else if src_channels > 1 && dst_channels == 1 {
                va + (vb - va) * frac
            } else {
                va + (vb - va) * frac
            };
            out.push(v.clamp(-1.0, 1.0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_the_duration_and_channel_count() {
        let src: Vec<f32> = (0..4800).map(|i| (i as f32 / 4800.0 * 6.28).sin()).collect();
        let mono = resample_interleaved(&src, 1, 48_000, 2, 48_000);
        assert_eq!(mono.len(), 4800 * 2);
        assert!((mono[0] - mono[1]).abs() < 1e-6);
        let down = resample_interleaved(&src, 1, 48_000, 1, 24_000);
        assert_eq!(down.len(), 2400);
        let stereo: Vec<f32> = src.iter().flat_map(|s| [*s, -*s]).collect();
        let mono_out = resample_interleaved(&stereo, 2, 44_100, 1, 44_100);
        assert_eq!(mono_out.len(), 4800);
        assert!(mono_out.iter().all(|s| s.abs() < 1e-5));
    }

    #[test]
    fn a_wav_file_decodes_to_its_samples() {
        let dir = std::env::temp_dir().join(format!("zgx-audio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        // 16-bit mono 8 kHz, 80 samples (10 ms) of a 440 Hz-ish ramp.
        let samples: Vec<i16> = (0..80).map(|i| (i as i16 - 40) * 200).collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + samples.len() as u32 * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
        for s in &samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let decoded = decode_file(&path).unwrap();
        assert_eq!((decoded.channels, decoded.rate), (1, 8000));
        assert_eq!(decoded.samples.len(), 80);
        assert!((decoded.samples[79] - samples[79] as f32 / 32768.0).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
