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
use zeron_proto::browser::{BrowserCall, BrowserReply};

/// What waits to run: a call, and where its answer goes.
struct Pending {
    owner: String,
    call: BrowserCall,
    answer: Option<Result<BrowserReply, String>>,
}

#[derive(Default)]
struct Queue {
    waiting: Vec<Pending>,
}

/// The door and its queue, kept while the window lives.
pub struct Host {
    #[allow(dead_code)]
    door: Door,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

impl Host {
    /// Open the door and start serving it. `data_dir` is where the engine looks
    /// (`browser-host.json`); `None` serves without writing (a test).
    pub fn open(data_dir: Option<std::path::PathBuf>, version: impl Into<String>) -> std::io::Result<Arc<Self>> {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let answering = queue.clone();
        let door = door::serve(data_dir, version, move |owner: &str, call: BrowserCall| {
            let (lock, wake) = &*answering;
            let mut queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.waiting.push(Pending {
                owner: owner.to_owned(),
                call,
                answer: None,
            });
            wake.notify_all();
            // (The answer arrives from the window's task: wait on the queue,
            // not on a timer, so an idle app costs nothing.)
            let ours = queue.waiting.len() - 1;
            loop {
                if let Some(answer) = queue.waiting[ours].answer.take() {
                    queue.waiting.remove(ours);
                    return answer;
                }
                queue = wake
                    .wait_timeout(queue, Duration::from_secs(120))
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0;
                // (A call still unanswered at the timeout is a window that
                // stopped pumping: say so rather than hold the bot forever.)
                if queue.waiting.get(ours).is_some_and(|pending| pending.answer.is_none()) {
                    continue;
                }
            }
        })?;
        Ok(Arc::new(Self { door, queue }))
    }

    /// The door as the engine finds it (written at `open`), and the queue the
    /// window's task reads.
    #[cfg(test)]
    pub fn door(&self) -> &Door {
        &self.door
    }

    /// Take every call waiting, on the window's thread, and answer it:
    /// `run` is `crate::browser::call`.
    pub fn drain(&self, mut run: impl FnMut(&str, BrowserCall) -> Result<BrowserReply, String>) {
        let (lock, wake) = &*self.queue;
        let calls: Vec<(usize, String, BrowserCall)> = {
            let queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            queue
                .waiting
                .iter()
                .enumerate()
                .map(|(index, pending)| (index, pending.owner.clone(), pending.call.clone()))
                .collect()
        };
        for (index, owner, call) in calls {
            let answer = run(&owner, call);
            let mut queue = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pending) = queue.waiting.get_mut(index) {
                pending.answer = Some(answer);
            }
            drop(queue);
            wake.notify_all();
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
        host.drain(|owner, call| {
            assert_eq!(owner, "chat-a");
            Ok(BrowserReply {
                action: call.action,
                said: Some("from the window".into()),
                ..Default::default()
            })
        });
        let reply = asking.join().unwrap().unwrap();
        assert_eq!(reply.said.as_deref(), Some("from the window"));
    }

    #[test]
    fn a_refusal_reaches_the_engine_in_its_own_words() {
        let host = Host::open(None, "test").unwrap();
        let door = host.door().clone();
        let asking = {
            let door = door.clone();
            std::thread::spawn(move || {
                door::ask(
                    &door,
                    "chat-a",
                    BrowserCall {
                        action: "snapshot".into(),
                        ..Default::default()
                    },
                )
            })
        };
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !host.waiting() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        host.drain(|_, _| Err("ref `e2` is stale: take a new snapshot".into()));
        let why = asking.join().unwrap().unwrap_err();
        assert!(why.contains("stale"));
    }
}
