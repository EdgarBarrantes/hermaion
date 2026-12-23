//! History, one flow, the sitemap.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use rusqlite::InterruptHandle;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::{ApiError, ApiResult, AppState};
use crate::app::App;
use crate::model::{Flow, FlowDetail, WsMessage};
use crate::store::{FlowFilter, Store, list_flows};

/// Query flags accept `1`, `true` and their opposites.
pub(super) fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    match Option::<String>::deserialize(d)?.as_deref() {
        None => Ok(None),
        Some("1" | "true" | "") => Ok(Some(true)),
        Some("0" | "false") => Ok(Some(false)),
        Some(other) => Err(serde::de::Error::custom(format!(
            "expected 1 or 0, got {other:?}"
        ))),
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    limit: Option<u32>,
    before_id: Option<u64>,
    after_id: Option<u64>,
    q: Option<String>,
    #[serde(default, deserialize_with = "flag")]
    scope_only: Option<bool>,
    source: Option<String>,
    method: Option<String>,
    status: Option<String>,
    host: Option<String>,
    mime: Option<String>,
    #[serde(default, deserialize_with = "flag")]
    search_bodies: Option<bool>,
}

/// Longest body search, and longest wait for another one to end.
const SEARCH_LIMIT: Duration = Duration::from_secs(30);
const SEARCH_WAIT: Duration = Duration::from_secs(10);

/// Lets one body search run at a time, whoever asks (REST and MCP share the one in `App`): each
/// reads and inflates the whole history.
#[derive(Clone)]
pub struct BodySearch(Arc<Semaphore>);

impl Default for BodySearch {
    fn default() -> Self {
        BodySearch(Arc::new(Semaphore::new(1)))
    }
}

/// Stops a running query when dropped, so also when the client went away.
struct Stop(Arc<Mutex<SearchState>>);

enum SearchState {
    Waiting,
    Running(InterruptHandle),
    Over,
}

impl Drop for Stop {
    fn drop(&mut self) {
        let state = std::mem::replace(&mut *self.0.lock().unwrap(), SearchState::Over);
        if let SearchState::Running(handle) = state {
            handle.interrupt();
        }
    }
}

impl BodySearch {
    async fn run(
        &self,
        store: &Arc<Store>,
        filter: FlowFilter,
        limit: Duration,
    ) -> Result<(Vec<Flow>, u64), ApiError> {
        let busy = |text: String| ApiError(StatusCode::SERVICE_UNAVAILABLE, text);
        let permit = timeout(SEARCH_WAIT, self.0.clone().acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| busy("another search in bodies is still running".into()))?;
        let state = Arc::new(Mutex::new(SearchState::Waiting));
        let stop = Stop(state.clone());
        let query = store.read(move |c| {
            // Held until the query has really ended, not only until its caller gave up.
            let _permit = permit;
            {
                let mut state = state.lock().unwrap();
                if matches!(*state, SearchState::Over) {
                    anyhow::bail!("cancelled");
                }
                *state = SearchState::Running(c.get_interrupt_handle());
            }
            let found = list_flows(c, &filter);
            // From here on the connection may serve someone else.
            *state.lock().unwrap() = SearchState::Over;
            found
        });
        let found = timeout(limit, query).await;
        drop(stop);
        found
            .map_err(|_| {
                busy(format!(
                    "the search in bodies was stopped after {} s: narrow it with a host, \
                     method, status or type filter",
                    limit.as_secs()
                ))
            })?
            .map_err(ApiError::rejected)
    }
}

/// The flows a filter finds. The one way in for REST and MCP: searches in bodies queue.
pub(crate) async fn find_flows(
    app: &App,
    filter: FlowFilter,
) -> Result<(Vec<Flow>, u64), ApiError> {
    if filter.search_bodies && filter.q.is_some() {
        app.body_search.run(&app.store, filter, SEARCH_LIMIT).await
    } else {
        app.store.list(filter).await.map_err(ApiError::rejected)
    }
}

pub async fn list(State(app): State<AppState>, Query(q): Query<ListQuery>) -> ApiResult<Value> {
    // An empty parameter means the filter is not set.
    let set = |v: Option<String>| v.filter(|v| !v.is_empty());
    let filter = FlowFilter {
        limit: q.limit,
        before_id: q.before_id,
        after_id: q.after_id,
        q: set(q.q),
        scope_only: q.scope_only.unwrap_or(false),
        source: set(q.source),
        method: set(q.method),
        status: set(q.status),
        host: set(q.host),
        mime: set(q.mime),
        search_bodies: q.search_bodies.unwrap_or(false),
    };
    let (flows, total) = find_flows(&app, filter).await?;
    Ok(Json(json!({ "flows": flows, "total": total })))
}

#[derive(Deserialize)]
pub struct DetailQuery {
    #[serde(default, deserialize_with = "flag")]
    decode: Option<bool>,
}

pub async fn detail(
    State(app): State<AppState>,
    Path(id): Path<u64>,
    Query(q): Query<DetailQuery>,
) -> ApiResult<FlowDetail> {
    let detail = app.store.flow_detail(id, q.decode.unwrap_or(true)).await?;
    detail.map(Json).ok_or_else(|| ApiError::not_found("flow"))
}

fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
pub struct Annotate {
    comment: Option<String>,
    /// Absent leaves it; `null` clears it.
    #[serde(default, deserialize_with = "present")]
    highlight: Option<Option<String>>,
}

pub async fn annotate(
    State(app): State<AppState>,
    Path(id): Path<u64>,
    Json(a): Json<Annotate>,
) -> ApiResult<Flow> {
    const COLOURS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];
    let highlight = a.highlight.map(|h| h.filter(|h| !h.is_empty()));
    if let Some(Some(h)) = &highlight
        && !COLOURS.contains(&h.as_str())
    {
        return Err(ApiError::bad("unknown highlight colour"));
    }
    let flow = app.store.annotate(id, a.comment, highlight).await?;
    flow.map(Json).ok_or_else(|| ApiError::not_found("flow"))
}

#[derive(Deserialize)]
pub struct Ids {
    ids: Option<Vec<u64>>,
}

#[derive(Deserialize)]
pub struct IdsQuery {
    ids: Option<String>,
}

pub async fn delete(
    State(app): State<AppState>,
    Query(q): Query<IdsQuery>,
    body: axum::body::Bytes,
) -> ApiResult<Value> {
    let ids = match q.ids {
        Some(list) => Some(
            list.split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse().map_err(|_| ApiError::bad("ids must be numbers")))
                .collect::<Result<Vec<u64>, _>>()?,
        ),
        // A body that cannot be read must never mean "delete everything".
        None if !body.is_empty() => {
            serde_json::from_slice::<Ids>(&body)
                .map_err(|e| ApiError::bad(e.to_string()))?
                .ids
        }
        None => None,
    };
    Ok(Json(json!({ "deleted": app.store.delete(ids).await? })))
}

#[derive(Deserialize)]
pub struct WsQuery {
    after_id: Option<u64>,
    limit: Option<u32>,
}

#[derive(Serialize)]
pub struct WsList {
    messages: Vec<WsMessage>,
    /// More follow the last one, also when fewer than `limit` came: an answer holds 16 MiB.
    more: bool,
}

pub async fn ws_messages(
    State(app): State<AppState>,
    Path(id): Path<u64>,
    Query(q): Query<WsQuery>,
) -> ApiResult<WsList> {
    if app.store.flow(id).await?.is_none() {
        return Err(ApiError::not_found("flow"));
    }
    let limit = q.limit.unwrap_or(500).min(5000);
    let (messages, more) = app
        .store
        .ws_page(id, q.after_id.unwrap_or(0), limit)
        .await?;
    Ok(Json(WsList { messages, more }))
}

#[derive(Deserialize)]
pub struct SitemapQuery {
    #[serde(default, deserialize_with = "flag")]
    scope_only: Option<bool>,
}

#[derive(Default)]
struct PathInfo {
    methods: BTreeSet<String>,
    count: u64,
    last_status: Option<u16>,
    last_flow_id: u64,
}

pub async fn sitemap(
    State(app): State<AppState>,
    Query(q): Query<SitemapQuery>,
) -> ApiResult<Value> {
    let scope_only = q.scope_only.unwrap_or(false);
    let hosts = app
        .store
        .read(move |c| {
            type Hosts = BTreeMap<(String, String, u16), (bool, BTreeMap<String, PathInfo>)>;
            let mut hosts = Hosts::new();
            let mut st = c.prepare(
                "SELECT scheme, host, port, path, method, status, id, in_scope FROM flows \
                 WHERE method != 'CONNECT' AND (?1 = 0 OR in_scope = 1) ORDER BY id",
            )?;
            let mut rows = st.query([scope_only])?;
            while let Some(r) = rows.next()? {
                let path: String = r.get(3)?;
                let path = path.split(['?', '#']).next().unwrap_or("").to_string();
                let host = hosts.entry((r.get(0)?, r.get(1)?, r.get(2)?)).or_default();
                host.0 |= r.get::<_, bool>(7)?;
                let info = host.1.entry(path).or_default();
                info.methods.insert(r.get(4)?);
                info.count += 1;
                info.last_status = r.get::<_, Option<u16>>(5)?.or(info.last_status);
                info.last_flow_id = r.get(6)?;
            }
            Ok(hosts)
        })
        .await?;
    let hosts: Vec<Value> = hosts
        .into_iter()
        .map(|((scheme, host, port), (in_scope, paths))| {
            let count: u64 = paths.values().map(|p| p.count).sum();
            let paths: Vec<Value> = paths
                .into_iter()
                .map(|(path, i)| {
                    json!({ "path": path, "methods": i.methods, "count": i.count,
                            "last_status": i.last_status, "last_flow_id": i.last_flow_id })
                })
                .collect();
            json!({ "scheme": scheme, "host": host, "port": port, "in_scope": in_scope,
                    "count": count, "paths": paths })
        })
        .collect();
    Ok(Json(json!({ "hosts": hosts })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Events;
    use crate::model::{MsgKind, StoredMessage};
    use std::io::Read;
    use std::time::Instant;

    #[tokio::test(flavor = "multi_thread")]
    async fn body_searches_run_alone_and_stop() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db"), Events::default()).unwrap();
        // 4 MiB each once inflated: seconds of work for one search.
        let mut body = Vec::new();
        flate2::read::GzEncoder::new(std::io::repeat(b'a').take(4 << 20), Default::default())
            .read_to_end(&mut body)
            .unwrap();
        for _ in 0..1000 {
            let id = store.new_flow_id();
            store.insert_flow(Flow {
                id,
                ..Default::default()
            });
            let head = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n".to_vec();
            let msg = StoredMessage {
                head,
                body: body.clone(),
                truncated: false,
            };
            store.put_message(id, MsgKind::Response, msg);
        }
        store.count().await.unwrap();
        let filter = || FlowFilter {
            q: Some("nowhere".into()),
            search_bodies: true,
            ..Default::default()
        };
        let search = BodySearch::default();
        let limit = Duration::from_millis(300);
        let start = Instant::now();
        let (a, b) = tokio::join!(
            search.run(&store, filter(), limit),
            search.run(&store, filter(), limit)
        );
        for r in [a, b] {
            let ApiError(status, text) = r.unwrap_err();
            assert_eq!(status, 503);
            assert!(text.contains("stopped after"), "{text}");
        }
        // One after the other, and the queries themselves have ended.
        assert!(start.elapsed() >= limit * 2, "{:?}", start.elapsed());
        drop(
            timeout(Duration::from_secs(2), search.0.acquire())
                .await
                .expect("still running"),
        );
        // A caller that goes away stops its query too.
        assert!(
            timeout(limit, search.run(&store, filter(), SEARCH_LIMIT))
                .await
                .is_err()
        );
        drop(
            timeout(Duration::from_secs(2), search.0.acquire())
                .await
                .expect("still running"),
        );
        // The interrupted connection is as good as new.
        let few = FlowFilter {
            method: Some("NONE".into()),
            ..filter()
        };
        assert_eq!(
            search.run(&store, few, SEARCH_LIMIT).await.ok().unwrap().1,
            0
        );
        store.close();
    }
}
