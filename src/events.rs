//! Events pushed to the UI over `/api/events`.

use std::sync::Arc;

use serde::Serialize;

use crate::model::{Flow, InterceptSummary, WsMessage};

#[derive(Debug, Serialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "flow.new")]
    FlowNew { flow: Flow },
    #[serde(rename = "flow.update")]
    FlowUpdate { flow: Flow },
    #[serde(rename = "flows.cleared")]
    FlowsCleared,
    #[serde(rename = "ws.message")]
    WsMessage { message: WsMessage },
    #[serde(rename = "intercept.changed")]
    InterceptChanged {
        enabled: bool,
        responses: bool,
        queue: Vec<InterceptSummary>,
    },
    /// For the intruder (phase 2); `attack` and `result` as in the contract.
    #[serde(rename = "intruder.progress")]
    IntruderProgress {
        attack: serde_json::Value,
        result: serde_json::Value,
    },
    #[serde(rename = "scope.changed")]
    ScopeChanged,
    #[serde(rename = "rules.changed")]
    RulesChanged,
    #[serde(rename = "settings.changed")]
    SettingsChanged,
}

#[derive(Clone)]
pub struct Events(tokio::sync::broadcast::Sender<Arc<Event>>);

impl Default for Events {
    fn default() -> Self {
        Events(tokio::sync::broadcast::channel(8192).0)
    }
}

impl Events {
    pub fn send(&self, event: Event) {
        // An error only means nobody is listening.
        let _ = self.0.send(Arc::new(event));
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Arc<Event>> {
        self.0.subscribe()
    }
}
