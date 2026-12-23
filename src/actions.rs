//! The one place that performs active operations (sending requests, running attacks). REST and
//! MCP both call these functions, so the checks cannot be skipped by either.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use hermaion_sender::{AttackMode, ErrorKind, Exchange, SendError, SendOptions};
use serde::Deserialize;

use crate::app::App;
use crate::codec;
use crate::exchange::read_request_line;
use crate::gate::{self, CheckError, Checked, ScopeGate};
use crate::intruder;
use crate::model::*;
use crate::proxy::head;

/// Who asked. Sends asked for over MCP or by an extension are held to the scope (rule 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Ui,
    Mcp,
    Extension,
}

#[derive(Debug)]
pub enum ActionError {
    /// The request makes no sense as given.
    Invalid(String),
    /// Understood, and not allowed: out of scope, or Hermaion itself.
    Refused(String),
    NotFound(String),
    /// Not possible in the current state.
    Conflict(String),
    Internal(anyhow::Error),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActionError::Invalid(m)
            | ActionError::Refused(m)
            | ActionError::NotFound(m)
            | ActionError::Conflict(m) => f.write_str(m),
            ActionError::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ActionError {}

impl From<anyhow::Error> for ActionError {
    fn from(e: anyhow::Error) -> Self {
        ActionError::Internal(e)
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> ActionError {
    ActionError::Invalid(message.into())
}

fn yes() -> bool {
    true
}
fn default_timeout() -> u64 {
    30_000
}
fn default_concurrency() -> usize {
    5
}

/// The body of `POST /api/send`.
#[derive(Debug, Clone, Deserialize)]
pub struct SendRequest {
    pub target: Target,
    pub raw_b64: String,
    #[serde(default = "yes")]
    pub update_content_length: bool,
    #[serde(default)]
    pub http2: bool,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    /// Only `repeater` is accepted; sends over MCP are always recorded as `mcp`.
    #[serde(default)]
    pub source: Option<String>,
}

/// The body of `POST /api/intruder/attacks`.
#[derive(Debug, Clone, Deserialize)]
pub struct AttackSpec {
    #[serde(default)]
    pub name: String,
    pub target: Target,
    /// The request. Without `positions` they are marked in it by pairs of `§` (bytes C2 A7).
    pub template_b64: String,
    /// `[start, end]` byte offsets into the template, which is then taken literally.
    #[serde(default)]
    pub positions: Option<Vec<(usize, usize)>>,
    pub mode: AttackMode,
    pub payload_sets: Vec<Vec<String>>,
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    #[serde(default)]
    pub delay_ms: u64,
    #[serde(default = "yes")]
    pub update_content_length: bool,
    /// Off: a connection is used for several requests where that cannot mix up results.
    #[serde(default)]
    pub new_connection_per_request: bool,
}

const MAX_TIMEOUT_MS: u64 = 600_000;

/// Send one request and record it. A send that fails on the network is not an `Err`: it is
/// returned (and kept in the history) as a flow with `error` set.
pub async fn send(app: &App, req: SendRequest, origin: Origin) -> Result<FlowDetail, ActionError> {
    let raw = decode_b64("raw_b64", &req.raw_b64)?;
    if raw.is_empty() {
        return Err(invalid("the request is empty"));
    }
    if !(1..=MAX_TIMEOUT_MS).contains(&req.timeout_ms) {
        return Err(invalid(format!("timeout_ms must be 1 to {MAX_TIMEOUT_MS}")));
    }
    let source = match (origin, req.source.as_deref()) {
        (Origin::Mcp, _) => "mcp",
        (Origin::Extension, _) => "extension",
        (Origin::Ui, None | Some("repeater")) => "repeater",
        (Origin::Ui, Some(other)) => {
            return Err(invalid(format!("source cannot be {other:?} here")));
        }
    };
    let target = gate::check_target(&req.target)?;
    let settings = app.settings();
    // Before the name is looked up: the lookup itself is traffic.
    if origin != Origin::Ui {
        ScopeGate::new(app.scope(), &target)?.check(&raw, req.update_content_length)?;
    }
    let checked = match gate::refuse_self(app, &settings, &target).await {
        Ok(checked) => Ok(checked),
        Err(CheckError::Refused(e)) => return Err(e),
        // Recorded below like any other failure on the network.
        Err(CheckError::Unresolved(why)) => Err(why),
    };

    let timeout = Duration::from_millis(req.timeout_ms);
    let options = SendOptions {
        update_content_length: req.update_content_length,
        http2: req.http2,
        total_timeout: timeout,
        connect_timeout: timeout.min(Duration::from_secs(10)),
        ..base_options(app, &settings, checked.as_ref().ok(), settings.max_body())
    };
    let planned = if req.update_content_length {
        hermaion_sender::update_content_length(&raw)
    } else {
        raw.clone()
    };
    let cap = settings.max_body();
    let mut flow = new_flow(app, source, &target, &planned);
    if req.http2 {
        flow.http_version = "2".into();
    }
    app.store.insert_flow(flow.clone());
    app.store
        .put_message(flow.id, MsgKind::Request, stored(&planned, cap));
    let id = flow.id;
    let mut pending = Pending {
        app,
        flow: Some(flow),
        started: Instant::now(),
    };
    let outcome = match checked {
        Ok(_) => hermaion_sender::send(&sender_target(&target), &raw, &options).await,
        // Never handed to the sender, which would look the name up again, unchecked.
        Err(message) => Err(SendError {
            kind: ErrorKind::Dns,
            message,
            partial: Box::default(),
        }),
    };
    // From here on nothing awaits until the flow is complete.
    if let Some(mut flow) = pending.flow.take() {
        let done = finish_flow(&mut flow, &outcome, cap);
        done.store(app, id);
        app.store.update_flow(flow);
    }
    app.store
        .flow_detail(id, true)
        .await?
        .ok_or_else(|| ActionError::NotFound("the flow was deleted while it was sent".into()))
}

/// Records a send whose caller went away (the future was dropped) as cancelled.
struct Pending<'a> {
    app: &'a App,
    flow: Option<Flow>,
    started: Instant,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(mut flow) = self.flow.take() {
            flow.error = Some("cancelled".into());
            flow.duration_ms = Some(self.started.elapsed().as_millis() as u64);
            self.app.store.update_flow(flow);
        }
    }
}

/// Start an attack. The whole attack is checked before its first request goes out.
pub async fn intruder_start(
    app: &Arc<App>,
    spec: AttackSpec,
    origin: Origin,
) -> Result<Attack, ActionError> {
    intruder::start(app, spec, origin).await
}

/// An attack and what it was started with.
pub async fn intruder_get(app: &App, id: u64) -> Result<intruder::Opened, ActionError> {
    intruder::open(app, id).await
}

/// All attacks of the project, oldest first.
pub async fn intruder_list(app: &App) -> Result<Vec<Attack>, ActionError> {
    intruder::list(app).await
}

/// Results with `n > after_n` in order of `n`, at most `limit` (capped at 1000).
pub async fn intruder_results(
    app: &App,
    id: u64,
    after_n: u64,
    limit: u32,
) -> Result<AttackResults, ActionError> {
    intruder::results(app, id, after_n, limit).await
}

pub async fn intruder_pause(app: &App, id: u64) -> Result<Attack, ActionError> {
    intruder::change(app, id, intruder::Change::Pause).await
}

pub async fn intruder_resume(app: &App, id: u64) -> Result<Attack, ActionError> {
    intruder::change(app, id, intruder::Change::Resume).await
}

/// Final. Requests already in flight finish and are recorded. Stopping a finished attack
/// changes nothing.
pub async fn intruder_stop(app: &App, id: u64) -> Result<Attack, ActionError> {
    intruder::change(app, id, intruder::Change::Stop).await
}

/// Stops the attack if needed and forgets it with its results. Its flows stay in the history.
pub async fn intruder_delete(app: &App, id: u64) -> Result<(), ActionError> {
    intruder::delete(app, id).await
}

// Shared with the intruder.

pub(crate) fn decode_b64(field: &str, text: &str) -> Result<Vec<u8>, ActionError> {
    B64.decode(text)
        .map_err(|_| invalid(format!("{field} is not valid base64")))
}

/// The user's settings, and the addresses found by the check. Without those nothing may be sent.
/// The Hermaion CA is deliberately not trusted.
pub(crate) fn base_options(
    app: &App,
    settings: &Settings,
    checked: Option<&Checked>,
    max_body: usize,
) -> SendOptions {
    SendOptions {
        connect_to: checked.map(|c| c.connect_to.clone()).unwrap_or_default(),
        proxy_connect_to: checked
            .map(|c| c.proxy_connect_to.clone())
            .unwrap_or_default(),
        verify_tls: settings.verify_upstream_tls,
        upstream_proxy: settings.upstream_proxy.clone(),
        max_body,
        trust: app.intruder.trust.clone(),
        ..Default::default()
    }
}

/// `target` has been through [`gate::check_target`].
pub(crate) fn sender_target(target: &Target) -> hermaion_sender::Target {
    let scheme = if target.scheme == "https" {
        hermaion_sender::Scheme::Https
    } else {
        hermaion_sender::Scheme::Http
    };
    hermaion_sender::Target::new(scheme, target.host.clone(), target.port)
}

pub(crate) fn new_flow(app: &App, source: &str, target: &Target, request: &[u8]) -> Flow {
    let mut flow = Flow {
        id: app.store.new_flow_id(),
        ts: now_ms(),
        source: source.into(),
        scheme: target.scheme.clone(),
        host: target.host.clone(),
        port: target.port,
        req_len: hermaion_sender::split_message(request).1.len() as u64,
        ..Flow::default()
    };
    read_request_line(&mut flow, request);
    flow.in_scope = app
        .scope()
        .matches(&flow.scheme, &flow.host, flow.port, &flow.path);
    flow
}

pub(crate) fn stored(raw: &[u8], cap: usize) -> StoredMessage {
    let (head, body) = hermaion_sender::split_message(raw);
    StoredMessage {
        head: head.to_vec(),
        body: body[..body.len().min(cap)].to_vec(),
        truncated: body.len() > cap,
    }
}

/// What came back, ready for the store.
pub(crate) struct Finished {
    request: Option<StoredMessage>,
    response: Option<StoredMessage>,
    tls: Option<TlsInfo>,
    remote_addr: Option<String>,
}

impl Finished {
    pub fn store(self, app: &App, id: u64) {
        if let Some(m) = self.request {
            app.store.put_message(id, MsgKind::Request, m);
        }
        if let Some(m) = self.response {
            app.store.put_message(id, MsgKind::Response, m);
        }
        app.store.put_meta(id, self.tls, self.remote_addr);
    }
}

/// Fill in the outcome of a send. A failed one keeps whatever part of the response arrived.
pub(crate) fn finish_flow(
    flow: &mut Flow,
    outcome: &Result<Exchange, SendError>,
    cap: usize,
) -> Finished {
    let ex = match outcome {
        Ok(ex) => ex,
        Err(e) => {
            flow.error = Some(e.to_string());
            &e.partial
        }
    };
    // Empty when the connection was never made: the planned request stays then.
    let request = (!ex.request.is_empty()).then(|| {
        read_request_line(flow, &ex.request);
        flow.req_len = hermaion_sender::split_message(&ex.request).1.len() as u64;
        stored(&ex.request, cap)
    });
    let response = (!ex.head.is_empty()).then(|| {
        flow.status = ex.status;
        flow.resp_len = Some(ex.body_bytes_seen);
        flow.mime = head::value(&ex.head, "content-type")
            .and_then(|v| std::str::from_utf8(v).ok())
            .map(|t| codec::short_mime(t).to_string());
        StoredMessage {
            head: ex.head.to_vec(),
            body: ex.body.to_vec(),
            truncated: ex.truncated,
        }
    });
    flow.duration_ms = Some(ex.timings.total_ms);
    (flow.reused, flow.retried) = (ex.reused, ex.retried);
    Finished {
        request,
        response,
        tls: ex.tls.as_ref().map(|t| TlsInfo {
            version: t.version.clone(),
            cipher: t.cipher.clone(),
            verified: t.verified,
        }),
        remote_addr: ex.remote_addr.clone(),
    }
}
