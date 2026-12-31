//! The app's end of the browser's door (issue #472): where the engine's calls
//! land, and the thread that waits for them.
//!
//! The engine asks this app for a bot's browser tab over the door in
//! `zeron_browser::door` — one loopback port, bound to 0, written with a bearer
//! minted for this run into the engine's own data dir. The door's thread reads
//! each call and cannot run it itself: the pages belong to this window's
//! thread. So the call waits here (`Mutex` + `Condvar`) and the window's own
//! task takes it, runs it (`crate::browser::call`), and hands the answer back.
//!
//! **Why a pump and not a callback.** zgx's pages are reached only from the
//! thread that made them, and the door is a socket thread by construction. A
//! pump is what keeps that boundary one function wide (`drain`), instead of
//! every browser call knowing which thread it may run on. The pump sleeps only
//! while nothing is asked (it waits on the queue's condvar, not on a timer).

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use zeron_browser::door::{self, Door};
use zeron_proto::browser::{
    BrowserCall, BrowserHandoffOutcome, BrowserReply, BrowserSecretHandoff,
};

/// What waits to run: a call, where its answer goes, and whether the window
/// has taken it already.
enum Work {
    Call(BrowserCall),
    Handoff(BrowserSecretHandoff),
}

enum Answer {
    Call(Result<BrowserReply, String>),
    Handoff(Result<BrowserHandoffOutcome, String>),
}

struct Pending {
    id: u64,
    owner: String,
    work: Work,
    started: bool,
    answer: Option<Answer>,
}

#[derive(Default)]
struct Queue {
    waiting: Vec<Pending>,
    next: u64,
}

/// The script-declared window that mounts the pages no panel shows: a window
/// of its own, hidden, so a bot's pages live as long as the main window rather
/// than the main window's visibility, minimization or chat switches. It closes
/// with the main window, so no invisible helper keeps the app running.
pub const HOST_WINDOW: &str = "browser-host";

/// How the invisible host window opens: 1280×800 (a page's layout size),
/// never shown, without chrome, shadow, resizing or window tabs, and with no
/// saved frame (nobody moves it, and it must not come back visible).
pub fn host_window_options() -> zgx_desktop::WindowOptions {
    zgx_desktop::WindowOptions {
        title: "Crosspond Browser Host".into(),
        width: 1280.,
        height: 800.,
        visible: false,
        decorations: false,
        resizable: false,
        shadow: false,
        tabbing: zgx_desktop::Tabbing::Disallowed,
        ..Default::default()
    }
}

/// The door and its queue, kept while the window lives.
pub struct Host {
    door: Door,
    data_dir: Option<std::path::PathBuf>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(data_dir) = &self.data_dir {
            door::remove(data_dir, &self.door);
        }
    }
}

impl Host {
    /// Open the door and start serving it. `data_dir` is where the engine looks
    /// (`browser-host.json` and this host's own `browser-host-{pid}-{port}.json`);
    /// `None` serves without writing (a test).
    pub fn open(data_dir: Option<std::path::PathBuf>, version: impl Into<String>) -> std::io::Result<Arc<Self>> {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let answering = queue.clone();
        fn enqueue<A>(
            answering: &Arc<(Mutex<Queue>, Condvar)>,
            owner: &str,
            work: Work,
            extract: impl Fn(Answer) -> A + Copy,
            dropped: &'static str,
        ) -> Result<A, String> {
            let until = Duration::from_secs(120);
            let (lock, wake) = &**answering;
            let mut queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.next += 1;
            let id = queue.next;
            queue.waiting.push(Pending {
                id,
                owner: owner.to_owned(),
                work,
                started: false,
                answer: None,
            });
            wake.notify_all();
            // (The window's task runs the call and answers it; this thread
            // waits on the queue's own wake, never on a timer.)
            loop {
                if let Some(index) = queue.waiting.iter().position(|pending| pending.id == id) {
                    if let Some(answer) = queue.waiting[index].answer.take() {
                        queue.waiting.remove(index);
                        return Ok(extract(answer));
                    }
                } else {
                    return Err(dropped.into());
                }
                let (next, timeout) = wake
                    .wait_timeout(queue, until)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                queue = next;
                if timeout.timed_out() {
                    // (A window that stopped running it: say so rather than
                    // hold the bot forever.)
                    if let Some(index) = queue.waiting.iter().position(|pending| pending.id == id) {
                        queue.waiting.remove(index);
                    }
                    return Err("Crosspond's window did not answer in time".into());
                }
            }
        }
        let calls = answering.clone();
        let handoffs = answering;
        let door = door::serve_with_handoff(
            data_dir.clone(),
            version,
            move |owner: &str, call: BrowserCall| {
                enqueue(
                    &calls,
                    owner,
                    Work::Call(call),
                    |answer| match answer {
                        Answer::Call(result) => result,
                        Answer::Handoff(_) => Err("the window answered the wrong kind of request".into()),
                    },
                    "the window dropped this call",
                )
                .and_then(|answer| answer)
            },
            move |owner: &str, handoff: BrowserSecretHandoff| {
                enqueue(
                    &handoffs,
                    owner,
                    Work::Handoff(handoff),
                    |answer| match answer {
                        Answer::Handoff(result) => result,
                        Answer::Call(_) => Err("the window answered the wrong kind of request".into()),
                    },
                    "the window dropped this handoff",
                )
                .and_then(|answer| answer)
            },
        )?;
        Ok(Arc::new(Self {
            door,
            data_dir,
            queue,
        }))
    }

    /// The door as the engine finds it (written at `open`), and the queue the
    /// window's task reads.
    #[cfg(test)]
    pub fn door(&self) -> &Door {
        &self.door
    }

    /// Start every call waiting, as its own task on the window's own
    /// executor (`spawn` is `TaskSpawner::spawn`), so the window's loop keeps
    /// ticking while a page's script answers. `run` is the future's body:
    /// `crate::browser::call_future`.
    pub fn drain(
        &self,
        spawn: &impl Fn(std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>),
        registry: std::rc::Rc<zeron_browser::Registry>,
    ) {
        let (lock, _) = &*self.queue;
        let started: Vec<(u64, String, Work)> = {
            let mut queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut started = Vec::new();
            for pending in queue.waiting.iter_mut() {
                if pending.started {
                    continue;
                }
                pending.started = true;
                started.push((pending.id, pending.owner.clone(), match &pending.work {
                    Work::Call(call) => Work::Call(call.clone()),
                    Work::Handoff(handoff) => Work::Handoff(handoff.clone()),
                }));
            }
            started
        };
        for (id, owner, work) in started {
            let queue = self.queue.clone();
            let registry = registry.clone();
            spawn(Box::pin(async move {
                let answer = match work {
                    Work::Call(call) => Answer::Call(if owner == door::ALL_OWNERS {
                        // (The person's viewer reads every chat's tabs; a bot's
                        // call never names this owner, and the door's bearer is
                        // what lets one in at all.)
                        Ok(BrowserReply {
                            action: "list".into(),
                            tabs: registry.all(),
                            ..Default::default()
                        })
                    } else {
                        registry
                            .call(&owner, call)
                            .await
                            .map_err(|err| err.to_string())
                    }),
                    Work::Handoff(handoff) => Answer::Handoff(
                        registry
                            .apply_handoff(&owner, handoff)
                            .await
                            .map_err(|err| err.to_string()),
                    ),
                };
                let (lock, wake) = &*queue;
                let mut queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(pending) = queue.waiting.iter_mut().find(|pending| pending.id == id) {
                    pending.answer = Some(answer);
                }
                drop(queue);
                wake.notify_all();
            }));
        }
    }

    /// Whether anything waits for the window's turn.
    pub fn waiting(&self) -> bool {
        let (lock, _) = &*self.queue;
        !lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .waiting
            .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_host_takes_down_only_its_own_door() {
        let dir = std::env::temp_dir().join(format!("zeron-browser-host-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = Host::open(Some(dir.clone()), "test").unwrap();
        let second = Host::open(Some(dir.clone()), "test").unwrap();
        let first_door = first.door().clone();
        drop(second);
        assert_eq!(
            door::read(&dir).map(|door| door.port),
            Some(first_door.port),
            "closing the second host must leave the first host's door in place"
        );
        drop(first);
        assert!(door::read(&dir).is_none(), "closing the last host leaves no door");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_crosses_from_the_door_to_the_windows_thread_and_back() {
        let host = Host::open(None, "test").unwrap();
        let door = host.door().clone();
        let asking = {
            let door = door.clone();
            std::thread::spawn(move || {
                door::ask(
                    &door,
                    "chat-a",
                    BrowserCall {
                        action: "list".into(),
                        ..Default::default()
                    },
                )
            })
        };
        // (The door's thread answers only when the window's turn takes it.)
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !host.waiting() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(host.waiting(), "the call never reached the window");
        // (A registry with no pages answers "list" as itself: the tab list is
        // the registry's, not a page's.)
        let pages: zeron_browser::Pages = std::rc::Rc::new(|_owner, _call| {
            Err("no pages in this test".into())
        });
        let registry = std::rc::Rc::new(zeron_browser::Registry::new(pages, zeron_browser::Limits::default()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        host.drain(
            &|future| {
                // (On this thread, to its end: a test's whole window.)
                runtime.block_on(future);
            },
            registry,
        );
        let reply = asking.join().unwrap().unwrap();
        assert_eq!(reply.action, "list");
        assert!(reply.tabs.is_empty());
    }

    #[test]
    fn the_persons_viewer_gets_every_tab_from_the_windows_registry() {
        // (The app's own read, issue #535: a `list` under `ALL_OWNERS` is the
        // registry's whole table, not one chat's — and it still crosses the
        // window's thread like every other call.)
        let host = Host::open(None, "test").unwrap();
        let door = host.door().clone();
        let asking = std::thread::spawn(move || zeron_browser::door::ask_all(&door));
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !host.waiting() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(host.waiting(), "the viewer's read never reached the window");
        let pages: zeron_browser::Pages =
            std::rc::Rc::new(|_owner, _call| Err("no pages in this test".into()));
        let registry = std::rc::Rc::new(zeron_browser::Registry::new(
            pages,
            zeron_browser::Limits::default(),
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        host.drain(&|future| runtime.block_on(future), registry);
        let tabs = asking.join().unwrap().unwrap();
        assert!(tabs.is_empty());
    }

    #[test]
    fn the_browser_host_window_is_dedicated_hidden_and_not_the_persons_chrome() {
        let options = host_window_options();
        assert!(!options.visible, "the host window is never shown");
        assert!(!options.decorations && !options.resizable && !options.shadow);
        assert!(matches!(options.tabbing, zgx_desktop::Tabbing::Disallowed));
        assert!(options.frame_autosave.is_none());
        assert_eq!((options.width, options.height), (1280., 800.));
        assert_eq!(HOST_WINDOW, "browser-host");
    }

    #[test]
    fn a_name_that_is_no_tab_in_the_window_is_refused() {
        let host = Host::open(None, "test").unwrap();
        let door = host.door().clone();
        let pages: zeron_browser::Pages = std::rc::Rc::new(|_owner, _call| {
            Err("no pages in this test".into())
        });
        let registry = std::rc::Rc::new(zeron_browser::Registry::new(pages, zeron_browser::Limits::default()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let asking = {
            let door = door.clone();
            std::thread::spawn(move || {
                door::ask(
                    &door,
                    "chat-a",
                    BrowserCall {
                        action: "snapshot".into(),
                        tab: Some("tab-from-another-chat".into()),
                        ..Default::default()
                    },
                )
            })
        };
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !host.waiting() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        host.drain(&|future| runtime.block_on(future), registry);
        let why = asking.join().unwrap().unwrap_err();
        assert!(why.contains("no tab"), "{why}");
    }
}
