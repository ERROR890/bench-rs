use serde_json::Value;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Host {
    tx: Sender<(String, Value)>,
}

pub struct Events {
    rx: Mutex<Receiver<(String, Value)>>,
}

pub fn channel() -> (Host, Arc<Events>) {
    let (tx, rx) = mpsc::channel();
    (Host { tx }, Arc::new(Events { rx: Mutex::new(rx) }))
}

impl Host {
    pub fn emit(&self, event: &str, payload: Value) -> Result<(), ()> {
        self.tx.send((event.to_string(), payload)).map_err(|_| ())
    }
}

impl Events {
    pub fn drain(&self) -> Vec<(String, Value)> {
        let mut items = Vec::new();
        let Ok(rx) = self.rx.lock() else {
            return items;
        };
        while let Ok(item) = rx.try_recv() {
            items.push(item);
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn emit_reaches_the_desktop_drain() {
        let (host, events) = channel();
        host.emit("run:log", json!({"line": "ready"})).unwrap();
        let drained = events.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].0, "run:log");
        assert_eq!(drained[0].1["line"], "ready");
        assert!(events.drain().is_empty());
    }
}
