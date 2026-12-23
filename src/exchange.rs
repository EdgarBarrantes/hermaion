//! One request and its response on the way through: recording, rules and interception.
//! Both HTTP front ends use this, so a message is treated the same on either.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::app::App;
use crate::budget::Body;
use crate::codec;
use crate::extensions::Hook;
use crate::intercept::{Decision, Kind};
use crate::model::*;
use crate::proxy::{head, upstream};
use crate::rules::RuleTarget;

/// Largest body held in memory for intercept or a body rule. Larger ones pass through.
pub const MAX_BUFFER: usize = 64 << 20;

/// The flow's text when a body was not recorded whole for want of memory.
const CUT: &str = "note: not recorded whole, too many large bodies were on their way at once \
(setting record_memory_mb); the traffic itself was not changed";

/// A message being recorded; the stored body stops at `cap`, or earlier when the memory all
/// exchanges share is used up.
pub struct Capture {
    head: Vec<u8>,
    body: Body,
    truncated: bool,
    total: u64,
    cap: usize,
    /// Changed since it was last sent to the store.
    dirty: bool,
    /// The store has it cut short for want of memory.
    cut: bool,
}

impl Capture {
    fn new(app: &App, flow_id: u64, kind: MsgKind) -> Capture {
        Capture {
            head: Vec::new(),
            body: Body::new(app.budget.clone(), (flow_id, kind as u8)),
            truncated: false,
            total: 0,
            cap: app.settings().max_body(),
            dirty: false,
            cut: false,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        self.total += data.len() as u64;
        self.dirty |= !data.is_empty();
        self.truncated |= !self.body.push(data, self.cap);
    }

    fn set(&mut self, head: &[u8], body: &[u8]) {
        self.head = head.to_vec();
        self.body.clear();
        self.truncated = false;
        self.cut = false;
        self.total = 0;
        self.dirty = true;
        self.push(body);
    }

    /// The message, if the store does not have this version yet.
    fn unsaved(&mut self) -> Option<StoredMessage> {
        std::mem::take(&mut self.dirty).then(|| {
            // Read first: another exchange can cut the body at any time.
            let body = self.body.copy();
            self.cut = self.body.is_cut();
            StoredMessage {
                head: self.head.clone(),
                body,
                truncated: self.truncated || self.cut,
            }
        })
    }

    /// The same for the last time: the body is handed over, not copied. The flag says whether
    /// it is incomplete for want of memory.
    fn last(&mut self) -> (Option<StoredMessage>, bool) {
        let body = self.body.take();
        if self.dirty {
            self.cut = self.body.is_cut();
        }
        let message = std::mem::take(&mut self.dirty).then(|| StoredMessage {
            head: std::mem::take(&mut self.head),
            body,
            truncated: self.truncated || self.cut,
        });
        (message, self.cut)
    }
}

pub type Sink = Arc<Mutex<Capture>>;

/// The message was dropped by the user.
#[derive(Debug)]
pub struct Dropped;

pub struct Exchange {
    app: Arc<App>,
    pub flow: Flow,
    started: Instant,
    published: bool,
    finished: bool,
    request: Sink,
    response: Option<Capture>,
    /// Head, and body if it was held; a streamed body was not changed.
    original_request: Option<(Vec<u8>, Option<Vec<u8>>)>,
    /// The request was edited in Intercept: head and body go out exactly as given, the body
    /// with no transfer coding applied, whatever the head says.
    pub request_as_given: bool,
    /// The same for the response.
    pub response_as_given: bool,
}

impl Exchange {
    pub fn new(
        app: Arc<App>,
        source: &str,
        scheme: &str,
        host: &str,
        port: u16,
        request_head: &[u8],
    ) -> Exchange {
        let mut flow = Flow {
            id: app.store.new_flow_id(),
            ts: now_ms(),
            source: source.into(),
            scheme: scheme.into(),
            host: host.into(),
            port,
            ..Flow::default()
        };
        read_request_line(&mut flow, request_head);
        flow.in_scope = app.scope().matches(scheme, host, port, &flow.path);
        let mut request = Capture::new(&app, flow.id, MsgKind::Request);
        request.set(request_head, b"");
        app.in_flight.fetch_add(1, Ordering::Relaxed);
        Exchange {
            app,
            flow,
            started: Instant::now(),
            published: false,
            finished: false,
            request: Arc::new(Mutex::new(request)),
            response: None,
            original_request: None,
            request_as_given: false,
            response_as_given: false,
        }
    }

    pub fn app(&self) -> &Arc<App> {
        &self.app
    }

    /// Where a streamed request body is recorded while the response is handled.
    pub fn request_sink(&self) -> Sink {
        self.request.clone()
    }

    /// Whether the whole request body is needed before sending.
    pub fn wants_request_body(&self) -> bool {
        let rules = self.app.rules();
        rules.has(RuleTarget::RequestBody, self.flow.in_scope)
            || self.holds(Kind::Request, mime_of_request(&self.flow))
            || self.app.extensions.wants(Hook::Request)
    }

    pub fn wants_response_body(&self, response_head: &[u8]) -> bool {
        // An event stream never ends, so it cannot be held or rewritten.
        let mime = content_type(response_head);
        if mime.is_some_and(|m| m.trim_start().starts_with("text/event-stream")) {
            return false;
        }
        self.app
            .rules()
            .has(RuleTarget::ResponseBody, self.flow.in_scope)
            || self.holds(Kind::Response, mime.map(codec::short_mime))
            || self.app.extensions.wants(Hook::Response)
    }

    fn holds(&self, kind: Kind, mime: Option<&str>) -> bool {
        let settings = self.app.settings();
        self.app.intercept.wants(
            kind,
            self.flow.in_scope,
            mime,
            &settings.intercept_skip_mime,
        )
    }

    /// Put the flow in the history (or refresh it there).
    pub fn publish(&mut self) {
        let store = &self.app.store;
        let message = {
            let mut req = self.request.lock().unwrap();
            self.flow.req_len = req.total;
            req.unsaved()
        };
        // The row goes first: messages are only kept for flows that exist.
        if self.published {
            store.update_flow(self.flow.clone());
        } else {
            store.insert_flow(self.flow.clone());
            self.published = true;
        }
        if let Some(message) = message {
            store.put_message(self.flow.id, MsgKind::Request, message);
        }
    }

    /// Apply request rules, extensions and intercept, in this order. `body` is `None` when it is being streamed.
    pub async fn request(
        &mut self,
        mut h: Vec<u8>,
        mut body: Option<Vec<u8>>,
    ) -> Result<(Vec<u8>, Option<Vec<u8>>), Dropped> {
        // While the disk is behind, this connection waits.
        self.app.store.room().await;
        let rules = self.app.rules();
        let in_scope = self.flow.in_scope;
        let before = (h.clone(), None::<Vec<u8>>);
        let mut original_body = None;
        let mut changed = false;
        if let Some(new) = rules.apply(RuleTarget::RequestHead, in_scope, &h) {
            h = new;
            changed = true;
        }
        if let Some(b) = &mut body
            && let Some(new) = rules.apply(RuleTarget::RequestBody, in_scope, b)
        {
            original_body = Some(std::mem::replace(b, new));
            if !head::has_token(&h, "transfer-encoding", "chunked") {
                h = head::set(&h, "Content-Length", &b.len().to_string());
            }
            changed = true;
        }
        let extensions = &self.app.extensions;
        let shown = extensions.change(Hook::Request, &self.flow, &h, body.as_deref());
        if let Some(new) = shown.await {
            h = new.head;
            if let (Some(b), Some(new)) = (&mut body, new.body) {
                let old = std::mem::replace(b, new);
                original_body.get_or_insert(old);
            }
            changed = true;
        }
        if changed {
            read_request_line(&mut self.flow, &h);
            self.flow.edited = true;
            self.original_request = Some((
                before.0.clone(),
                original_body.clone().or_else(|| body.clone()),
            ));
        }
        if let Some(b) = &body {
            self.request.lock().unwrap().set(&h, b);
        } else {
            let mut req = self.request.lock().unwrap();
            req.head = h.clone();
            req.dirty = true;
        }

        if let Some(b) = &body
            && self.holds(Kind::Request, mime_of_request(&self.flow))
        {
            self.publish();
            let msg = StoredMessage {
                head: h.clone(),
                body: b.clone(),
                truncated: false,
            };
            match self
                .app
                .intercept
                .hold(Kind::Request, &self.flow, msg)
                .await
            {
                Decision::Forward(None) => {}
                Decision::Forward(Some((new_head, new_body))) => {
                    if self.original_request.is_none() {
                        self.original_request = Some((before.0, body.clone()));
                    }
                    h = new_head;
                    self.flow.edited = true;
                    self.request_as_given = true;
                    read_request_line(&mut self.flow, &h);
                    self.request.lock().unwrap().set(&h, &new_body);
                    body = Some(new_body);
                }
                Decision::Drop => return Err(Dropped),
            }
        }
        self.publish();
        Ok((h, body))
    }

    pub fn upstream(&mut self, tls: Option<TlsInfo>, remote_addr: Option<String>) {
        self.app.store.put_meta(self.flow.id, tls, remote_addr);
    }

    /// Apply response rules, extensions and intercept, in this order. `body` is `None` when it will be streamed.
    pub async fn response_message(
        &mut self,
        mut h: Vec<u8>,
        mut body: Option<Vec<u8>>,
    ) -> Result<(Vec<u8>, Option<Vec<u8>>), Dropped> {
        self.app.store.room().await;
        let rules = self.app.rules();
        let in_scope = self.flow.in_scope;
        let before = StoredMessage {
            head: h.clone(),
            body: Vec::new(),
            truncated: false,
        };
        let mut original = None;
        if let Some(new) = rules.apply(RuleTarget::ResponseHead, in_scope, &h) {
            h = new;
            original = Some(StoredMessage {
                body: body.clone().unwrap_or_default(),
                ..before.clone()
            });
        }
        if let Some(b) = &body
            && !b.is_empty()
            && rules.has(RuleTarget::ResponseBody, in_scope)
        {
            // Rules see the content, not its compression.
            let encoding = codec::content_encoding(&h);
            let plain = match &encoding {
                Some(e) => codec::decode_all(e, b, MAX_BUFFER)
                    .inspect_err(|why| {
                        let why = match why {
                            codec::Undecodable::TooLarge => "it decodes to more than 64 MiB",
                            codec::Undecodable::Bad => "it could not be decoded",
                        };
                        // Not a failure: the client gets the bytes as the server sent them.
                        self.flow.error = Some(format!(
                            "note: body rules skipped, the body passed through untouched: {why}"
                        ));
                    })
                    .ok(),
                None => Some(b.clone()),
            };
            if let Some(new) =
                plain.and_then(|p| rules.apply(RuleTarget::ResponseBody, in_scope, &p))
            {
                original.get_or_insert_with(|| StoredMessage {
                    body: b.clone(),
                    ..before.clone()
                });
                h = head::remove(&h, &["content-encoding", "transfer-encoding"]);
                h = head::set(&h, "Content-Length", &new.len().to_string());
                body = Some(new);
            }
        }
        let extensions = &self.app.extensions;
        let shown = extensions.change(Hook::Response, &self.flow, &h, body.as_deref());
        if let Some(new) = shown.await {
            original.get_or_insert_with(|| StoredMessage {
                body: body.clone().unwrap_or_default(),
                ..before.clone()
            });
            h = new.head;
            if new.body.is_some() {
                body = new.body;
            }
        }
        if let Some(b) = &body {
            let mime = content_type(&h).map(codec::short_mime);
            if self.holds(Kind::Response, mime) {
                let msg = StoredMessage {
                    head: h.clone(),
                    body: b.clone(),
                    truncated: false,
                };
                self.record_response(&h, b);
                self.publish();
                self.save_response();
                match self
                    .app
                    .intercept
                    .hold(Kind::Response, &self.flow, msg)
                    .await
                {
                    Decision::Forward(None) => {}
                    Decision::Forward(Some((new_head, new_body))) => {
                        original.get_or_insert_with(|| StoredMessage {
                            head: h.clone(),
                            body: b.clone(),
                            truncated: false,
                        });
                        h = new_head;
                        body = Some(new_body);
                        self.response_as_given = true;
                    }
                    Decision::Drop => return Err(Dropped),
                }
            }
        }
        if let Some(original) = original {
            self.flow.edited = true;
            self.app
                .store
                .put_message(self.flow.id, MsgKind::OriginalResponse, original);
        }
        self.record_response(&h, body.as_deref().unwrap_or_default());
        self.app.store.update_flow(self.flow.clone());
        // A complete body is stored by `finish`; a streamed one shows its head meanwhile.
        if body.is_none() {
            self.save_response();
        }
        Ok((h, body))
    }

    fn save_response(&mut self) {
        if let Some(message) = self.response.as_mut().and_then(Capture::unsaved) {
            self.app
                .store
                .put_message(self.flow.id, MsgKind::Response, message);
        }
    }

    fn record_response(&mut self, h: &[u8], body: &[u8]) {
        let response = self
            .response
            .get_or_insert_with(|| Capture::new(&self.app, self.flow.id, MsgKind::Response));
        response.set(h, body);
        self.flow.status = head::status_code(h);
        self.flow.mime = content_type(h).map(|t| codec::short_mime(t).to_string());
        self.flow.resp_len = Some(response.total);
    }

    /// More of a streamed response body.
    pub fn response_data(&mut self, data: &[u8]) {
        if let Some(r) = &mut self.response {
            r.push(data);
            self.flow.resp_len = Some(r.total);
        }
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.flow.error = Some(error.into());
        self.finish();
    }

    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.flow.duration_ms = Some(self.started.elapsed().as_millis() as u64);
        let original = self.original_request.take().map(|(head, body)| {
            let streamed = || {
                let req = self.request.lock().unwrap();
                (req.body.copy(), req.truncated || req.body.is_cut())
            };
            let (body, truncated) = body.map_or_else(streamed, |b| (b, false));
            StoredMessage {
                head,
                body,
                truncated,
            }
        });
        let (request, request_cut) = {
            let mut req = self.request.lock().unwrap();
            self.flow.req_len = req.total;
            req.last()
        };
        let (response, response_cut) = match &mut self.response {
            Some(r) => r.last(),
            None => (None, false),
        };
        if request_cut || response_cut {
            self.flow.error.get_or_insert_with(|| CUT.into());
        }
        // The row goes first: messages are only kept for flows that exist.
        let store = &self.app.store;
        if self.published {
            store.update_flow(self.flow.clone());
        } else {
            store.insert_flow(self.flow.clone());
        }
        for (kind, message) in [
            (MsgKind::Request, request),
            (MsgKind::Response, response),
            (MsgKind::OriginalRequest, original),
        ] {
            if let Some(message) = message {
                store.put_message(self.flow.id, kind, message);
            }
        }
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        if !self.finished {
            self.flow
                .error
                .get_or_insert_with(|| "connection closed before the exchange completed".into());
            self.finish();
        }
        self.app.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn read_request_line(flow: &mut Flow, h: &[u8]) {
    match head::request_line(h) {
        Some((method, target, version)) => {
            flow.method = method.into();
            flow.path = target.into();
            flow.http_version = head::version_short(version).into();
        }
        None => {
            flow.method = String::from_utf8_lossy(head::start_line(h)).into_owned();
            flow.path = String::new();
            flow.http_version = "1.1".into();
        }
    }
}

fn mime_of_request(flow: &Flow) -> Option<&'static str> {
    codec::mime_from_path(&flow.path)
}

fn content_type(h: &[u8]) -> Option<&str> {
    head::value(h, "content-type").and_then(|v| std::str::from_utf8(v).ok())
}

/// The URL-ish name of a target, for absolute-form requests to an upstream proxy.
pub fn absolute_url(scheme: &str, host: &str, port: u16, path: &str) -> String {
    let default = if scheme == "https" { 443 } else { 80 };
    format!(
        "{scheme}://{}{path}",
        upstream::authority(host, port, default)
    )
}
