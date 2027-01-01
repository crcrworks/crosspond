//! Shared Bot v1 (PR 4): the read-only Shared Bot documents the Dashboard's
//! `shared_members` widget shows, as the local engine publishes them.
//!
//! What scripts see:
//!   `shared_bots`  { state = "loading" | "ready", sharedBots = { SharedBot } }
//!
//! Each row is the engine's local owner document or member replica with only
//! the shared rows the widget needs: id, title, ownerMemberId, status,
//! members, profiles, local links, and this device's local membership. The
//! engine owns all validation and redaction; this module only carries the
//! snapshot into the window's shared stores.

use std::{cell::RefCell, rc::Rc};

use serde_json::{Value as Json, json};
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, rpc::Watch};
use crate::plugins::json_value;

struct SharedBots {
    shared: RefCell<Vec<Shared>>,
    snapshot: RefCell<Value>,
    watch: RefCell<Option<Watch>>,
}

thread_local! {
    static SHARED_BOTS: Rc<SharedBots> = Rc::new(SharedBots::new());
}

fn initial_snapshot() -> Value {
    json_value(&json!({
        "state": "loading",
        "sharedBots": [],
    }))
}

fn published_snapshot(mut item: Json) -> Value {
    if let Some(map) = item.as_object_mut() {
        map.insert("state".to_string(), Json::String("ready".into()));
        if !map
            .get("sharedBots")
            .is_some_and(|value| value.is_array() || value.is_object())
        {
            map.insert("sharedBots".to_string(), json!([]));
        }
    }
    json_value(&item)
}

impl SharedBots {
    fn new() -> Self {
        Self {
            shared: RefCell::default(),
            snapshot: RefCell::new(initial_snapshot()),
            watch: RefCell::default(),
        }
    }

    fn take_snapshot(&self, item: Json) {
        let value = published_snapshot(item);
        *self.snapshot.borrow_mut() = value.clone();
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn watch(self: &Rc<Self>, rpc: &crate::engine::rpc::Rpc) {
        let heard = Rc::downgrade(self);
        let watch = rpc.watch("WatchSharedBots", json!({}), move |item| {
            if let Some(bots) = heard.upgrade() {
                bots.take_snapshot(item);
            }
        });
        *self.watch.borrow_mut() = Some(watch);
    }
}

pub fn install(host: &ScriptHost) {
    let bots = SHARED_BOTS.with(Rc::clone);
    bots.shared
        .borrow_mut()
        .push(host.shared("shared_bots", bots.snapshot.borrow().clone()));

    if bots.shared.borrow().len() == 1 {
        let weak = Rc::downgrade(&bots);
        engine::get().on_connect(move |rpc| {
            if let Some(bots) = weak.upgrade() {
                bots.watch(rpc);
            }
        });
    }
}
