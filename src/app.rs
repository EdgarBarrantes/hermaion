//! State shared by the proxy and the API.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};

use anyhow::{Result, anyhow};

use crate::budget::Budget;
use crate::ca::Ca;
use crate::events::{Event, Events};
use crate::extensions::Extensions;
use crate::intercept::Intercept;
use crate::intruder::Intruder;
use crate::model::Settings;
use crate::proxy::upstream::UpstreamTls;
use crate::rules::{CompiledRules, ReplaceRule};
use crate::scope::{CompiledScope, Scope};
use crate::store::Store;

pub struct App {
    pub project: String,
    pub data_dir: PathBuf,
    pub proxy_addr: SocketAddr,
    pub app_addr: SocketAddr,
    pub ca: Ca,
    pub store: Arc<Store>,
    /// Memory for bodies being recorded, all exchanges together.
    pub budget: Arc<Budget>,
    pub events: Events,
    pub intercept: Intercept,
    pub intruder: Intruder,
    pub extensions: Extensions,
    pub body_search: crate::api::BodySearch,
    pub tls: UpstreamTls,
    /// The practice lab, once started.
    pub lab: tokio::sync::Mutex<Option<crate::lab::Lab>>,
    /// Exchanges not finished yet: shutdown waits a moment for them.
    pub in_flight: AtomicUsize,
    /// Held while the scope changes, so that two changes cannot mix.
    scope_change: tokio::sync::Mutex<()>,
    scope: RwLock<Arc<CompiledScope>>,
    rules: RwLock<Arc<CompiledRules>>,
    settings: RwLock<Arc<Settings>>,
}

impl App {
    pub async fn new(
        project: String,
        data_dir: PathBuf,
        proxy_addr: SocketAddr,
        app_addr: SocketAddr,
        ca: Ca,
        store: Arc<Store>,
        events: Events,
    ) -> Result<Arc<App>> {
        let load = |json: Option<String>| json.and_then(|j| serde_json::from_str(&j).ok());
        let scope: Scope = load(store.kv_get("scope").await?)
            .map(serde_json::from_value)
            .and_then(|v| v.ok())
            .unwrap_or_default();
        let rules: Vec<ReplaceRule> = load(store.kv_get("rules").await?)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let settings: Settings = load(store.kv_get("settings").await?)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        store.set_max_size(settings.max_project());
        let extensions = Extensions::new(&data_dir, store.kv_get(Extensions::KEY).await?)?;
        Ok(Arc::new(App {
            project,
            data_dir,
            proxy_addr,
            app_addr,
            ca,
            intercept: Intercept::new(events.clone()),
            intruder: Intruder::new(store.next_attack),
            extensions,
            body_search: Default::default(),
            tls: UpstreamTls::new()?,
            lab: Default::default(),
            budget: Budget::new(settings.record_memory()),
            in_flight: AtomicUsize::new(0),
            scope_change: Default::default(),
            scope: RwLock::new(Arc::new(CompiledScope::new(scope).map_err(|e| anyhow!(e))?)),
            rules: RwLock::new(Arc::new(CompiledRules::new(rules).map_err(|e| anyhow!(e))?)),
            settings: RwLock::new(Arc::new(settings)),
            store,
            events,
        }))
    }

    // The three getters hold their lock only long enough to clone an `Arc`.

    pub fn scope(&self) -> Arc<CompiledScope> {
        self.scope.read().unwrap().clone()
    }

    pub fn rules(&self) -> Arc<CompiledRules> {
        self.rules.read().unwrap().clone()
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.settings.read().unwrap().clone()
    }

    pub async fn set_scope(&self, scope: Scope) -> Result<()> {
        let compiled = Arc::new(CompiledScope::new(scope).map_err(|e| anyhow!(e))?);
        let _one = self.scope_change.lock().await;
        self.store
            .kv_set("scope", serde_json::to_string(&compiled.source)?)
            .await?;
        *self.scope.write().unwrap() = compiled.clone();
        self.store.rescope(compiled).await?;
        self.events.send(Event::ScopeChanged);
        Ok(())
    }

    pub async fn set_rules(&self, rules: Vec<ReplaceRule>) -> Result<()> {
        let compiled = Arc::new(CompiledRules::new(rules).map_err(|e| anyhow!(e))?);
        self.store
            .kv_set("rules", serde_json::to_string(&compiled.source)?)
            .await?;
        *self.rules.write().unwrap() = compiled;
        self.events.send(Event::RulesChanged);
        Ok(())
    }

    pub async fn set_settings(&self, settings: Settings) -> Result<()> {
        if let Some(p) = &settings.upstream_proxy {
            crate::proxy::upstream::parse_proxy(p).map_err(|e| anyhow!(e))?;
        }
        if !(1..=65536).contains(&settings.max_proxy_connections) {
            return Err(anyhow!("max_proxy_connections must be 1 to 65536"));
        }
        if settings.max_body_mb > 512 {
            return Err(anyhow!("max_body_mb can be 512 at most"));
        }
        if !(1..=65536).contains(&settings.record_memory_mb) {
            return Err(anyhow!("record_memory_mb must be 1 to 65536"));
        }
        if settings.max_project_mb > 16 << 20 {
            return Err(anyhow!(
                "max_project_mb can be 16777216 at most (0 = no limit)"
            ));
        }
        self.store
            .kv_set("settings", serde_json::to_string(&settings)?)
            .await?;
        self.budget.set_limit(settings.record_memory());
        self.store.set_max_size(settings.max_project());
        *self.settings.write().unwrap() = Arc::new(settings);
        self.events.send(Event::SettingsChanged);
        Ok(())
    }
}
