//! AiSettingsSection.tsx (with hooks/useAiModels.ts) and AiWebSearchSettings.tsx.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{div, prelude::*, px, AnyElement, Context, Entity, IntoElement, SharedString, Window};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use serde_json::{json, Value};

use crate::ai::{self, AiPrefs, RegionKind};
use crate::api;
use crate::app::AppState;
use crate::bridge;
use crate::theme::{self, with_alpha, ActiveAz};
use crate::ui::controls::{button, setting_toggle};
use crate::ui::field::{bare_input, input_slot, set_value, value};
use crate::ui::select::{opt, select};
use crate::ui::style::{r, Tw};

use super::RowCtx;

thread_local! {
    /// `useAiModels`' module-level cache: provider scope → models.
    static MODEL_CACHE: RefCell<HashMap<String, Vec<(String, String)>>> = RefCell::new(HashMap::new());
}

#[derive(Default)]
pub(crate) struct ModelsState {
    catalog: Option<(String, Vec<(String, String)>)>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) revision: u64,
    server_config: Option<Value>,
    /// The inputs the load effect last ran with.
    effect_key: Option<String>,
    seq: u64,
}

#[derive(Default)]
struct WebUi {
    key: Option<Entity<InputState>>,
    key_placeholder: String,
    key_present: bool,
    busy: bool,
    status: Option<String>,
    error: Option<String>,
    results: Vec<(String, String)>,
    request: Option<String>,
    seen: Option<String>,
    seq: u64,
    url: Option<Entity<InputState>>,
}

#[derive(Default)]
pub struct AiSettingsUi {
    api_key: Option<Entity<InputState>>,
    api_key_placeholder: String,
    key_present: bool,
    busy: bool,
    status: Option<String>,
    error: Option<String>,
    model_draft: Option<Entity<TextareaState>>,
    base_url: Option<Entity<InputState>>,
    base_url_placeholder: String,
    seen_provider: Option<String>,
    key_seq: u64,
    models: ModelsState,
    web: WebUi,
}

pub(crate) fn models_for(prefs: &AiPrefs, m: &ModelsState) -> Vec<(String, String)> {
    let p = prefs.provider();
    let url = prefs.base_url();
    let scope = format!("{}:{}", prefs.provider_id, url);
    let selfhost = p.id == "selfhost_server";
    let live: Option<Vec<(String, String)>> = match &m.catalog {
        Some((s, list)) if *s == scope => Some(list.clone()),
        _ if selfhost => None,
        _ => MODEL_CACHE.with(|c| c.borrow().get(&scope).cloned()),
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let put = |id: String, label: String, out: &mut Vec<(String, String)>| {
        if let Some(slot) = out.iter_mut().find(|(i, _)| *i == id) {
            slot.1 = label;
        } else {
            out.push((id, label));
        }
    };
    match &live {
        Some(list) => list
            .iter()
            .for_each(|(i, l)| put(i.clone(), l.clone(), &mut out)),
        None => p
            .models
            .iter()
            .for_each(|mo| put(mo.id.into(), mo.label.into(), &mut out)),
    }
    if !selfhost {
        for id in prefs.custom_models_for(p.id) {
            put(id.clone(), id.clone(), &mut out);
        }
    }
    if !selfhost && !prefs.model.trim().is_empty() && !out.iter().any(|(i, _)| *i == prefs.model) {
        let label = if live.is_some() {
            format!("{} (not listed by provider)", prefs.model)
        } else {
            prefs.model.clone()
        };
        out.push((prefs.model.clone(), label));
    }
    out
}

impl AppState {
    fn ai_settings_reset_for_provider(
        &mut self,
        provider_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.settings.ai;
        ui.key_present = false;
        ui.key_seq += 1;
        let seq = ui.key_seq;
        ui.status = None;
        ui.error = None;
        if let Some(k) = ui.api_key.clone() {
            set_value(&k, "", window, cx);
        }
        if let Some(d) = ui.model_draft.clone() {
            d.update(cx, |s, cx| s.set_value("", window, cx));
        }
        let id = provider_id.to_string();
        cx.spawn(async move |this, cx| {
            let present = bridge::run(async move { api::ai_api_key_present(id) })
                .await
                .unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.ai;
                if ui.key_seq == seq {
                    ui.key_present = present;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The `useAiModels` load effect.
    fn ai_models_effect(&mut self, prefs: &AiPrefs, cx: &mut Context<Self>) {
        self.ai_models_effect_for(prefs, |s| &mut s.pages.settings.ai.models, cx);
    }

    /// `useAiModels` for whichever view keeps `ModelsState` (settings, AI panel).
    pub(crate) fn ai_models_effect_for(
        &mut self,
        prefs: &AiPrefs,
        pick: fn(&mut AppState) -> &mut ModelsState,
        cx: &mut Context<Self>,
    ) {
        let p = prefs.provider();
        let url = prefs.base_url();
        let scope = format!("{}:{}", p.id, url);
        let selfhost = p.id == "selfhost_server";
        let account = if selfhost {
            self.active_account
                .as_ref()
                .map(|a| a.id.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let m = pick(self);
        let key = format!(
            "{}|{}|{}|{}|{}",
            p.id, p.supports_model_list, scope, m.revision, account
        );
        if m.effect_key.as_deref() == Some(key.as_str()) {
            return;
        }
        m.effect_key = Some(key);
        m.seq += 1;
        let seq = m.seq;
        m.error = None;
        m.loading = false;
        m.server_config = None;
        if selfhost {
            m.catalog = None;
        }
        if !p.supports_model_list || (url.is_empty() && !selfhost) {
            return;
        }
        m.loading = true;
        let core = bridge::core(cx);
        let provider_id = p.id.to_string();
        cx.spawn(async move |this, cx| {
            let result: Result<(Vec<(String, String)>, Option<Value>), String> = if provider_id != "selfhost_server" {
                let core = core.clone();
                let pid = provider_id.clone();
                bridge::run(async move { api::ai_list_models(&core, pid, url).await })
                    .await
                    .map(|list| (list.into_iter().map(|m| (m.id, m.label)).collect(), None))
            } else {
                let core2 = core.clone();
                match bridge::run(async move { api::ai_server_config(&core2).await }).await {
                    Ok(config) => Ok((Vec::new(), Some(config))),
                    Err(e) => Err(e),
                }
            };
            let _ = this.update(cx, |this, cx| {
                if pick(this).seq != seq {
                    return;
                }
                let mut result = result;
                if let Ok((_, Some(config))) = &result {
                    let config = config.clone();
                    pick(this).server_config = Some(config.clone());
                    if config["enabled"].as_bool() != Some(true) {
                        result = Err(
                            "Error: AI is disabled on this server. Its administrator can enable it in the dashboard."
                                .into(),
                        );
                    } else {
                        let models: Vec<(String, String)> = config["models"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .map(|m| {
                                        (
                                            m["id"].as_str().unwrap_or("").to_string(),
                                            m["label"].as_str().unwrap_or("").to_string(),
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let current = ai::prefs();
                        let default_model = config["defaultModel"].as_str().unwrap_or("").to_string();
                        if current.provider_id == "selfhost_server"
                            && (current.model.is_empty() || !models.iter().any(|(id, _)| *id == current.model))
                        {
                            ai::set_prefs(json!({ "model": default_model }), cx);
                        }
                        result = Ok((models, None));
                    }
                }
                let m = pick(this);
                match result {
                    Ok((models, _)) => {
                        if provider_id != "selfhost_server" {
                            MODEL_CACHE.with(|c| c.borrow_mut().insert(scope.clone(), models.clone()));
                        }
                        let empty = models.is_empty();
                        m.catalog = Some((scope, models));
                        if empty {
                            m.error = Some(if provider_id == "selfhost_server" {
                                "This server has no enabled AI models. Ask its administrator to configure them.".into()
                            } else {
                                "The provider returned no models. Add a custom model ID below.".into()
                            });
                        }
                    }
                    Err(err) => m.error = Some(err),
                }
                m.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_refresh_models(&mut self, cx: &mut Context<Self>) {
        self.pages.settings.ai.models.revision += 1;
        cx.notify();
    }

    fn ai_save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.ai;
        let Some(input) = ui.api_key.clone() else {
            return;
        };
        let draft = value(&input, cx).trim().to_string();
        if draft.is_empty() {
            return;
        }
        ui.busy = true;
        ui.error = None;
        cx.notify();
        let provider_id = ai::prefs().provider_id;
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::ai_set_api_key(provider_id, draft) }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        let _ =
                            handle.update(cx, |_, window, cx| set_value(&input, "", window, cx));
                        let ui = &mut this.pages.settings.ai;
                        ui.key_present = true;
                        ui.models.revision += 1;
                        ui.status = Some("API key saved to the OS keychain.".into());
                    }
                    Err(e) => this.pages.settings.ai.error = Some(e),
                }
                this.pages.settings.ai.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_clear_key(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.ai;
        ui.busy = true;
        ui.error = None;
        cx.notify();
        let provider_id = ai::prefs().provider_id;
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::ai_clear_api_key(provider_id) }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.ai;
                match result {
                    Ok(()) => {
                        ui.key_present = false;
                        ui.status = Some("API key removed.".into());
                    }
                    Err(e) => ui.error = Some(e),
                }
                ui.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_test_connection(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.ai;
        ui.busy = true;
        ui.error = None;
        ui.status = Some("Testing…".into());
        cx.notify();
        let prefs = ai::prefs();
        let p = prefs.provider();
        let core = bridge::core(cx);
        let (pid, dialect, url, model) = (
            prefs.provider_id.clone(),
            p.dialect.as_str().to_string(),
            prefs.base_url(),
            prefs.model.clone(),
        );
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::ai_chat(
                    &core,
                    pid,
                    dialect,
                    url,
                    model,
                    vec![
                        ("system".into(), "Reply with exactly: ok".into()),
                        ("user".into(), "ping".into()),
                    ],
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.ai;
                match result {
                    Ok(content) => {
                        let head: String = content
                            .encode_utf16()
                            .take(120)
                            .collect::<Vec<_>>()
                            .pipe(|u| String::from_utf16_lossy(&u));
                        ui.status = Some(format!("Connected. Reply: {head}"));
                    }
                    Err(e) => {
                        ui.status = None;
                        ui.error = Some(e);
                    }
                }
                ui.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----- web search -----

    fn ai_web_reset(&mut self, provider: &str, window: &mut Window, cx: &mut Context<Self>) {
        let web = &mut self.pages.settings.ai.web;
        web.key_present = false;
        web.status = None;
        web.error = None;
        web.results.clear();
        web.seq += 1;
        let seq = web.seq;
        if let Some(k) = web.key.clone() {
            set_value(&k, "", window, cx);
        }
        if !["mwmbl", "searxng", "duckduckgo"].contains(&provider) {
            let key_id = format!("web-search-{provider}");
            cx.spawn(async move |this, cx| {
                if let Ok(present) =
                    bridge::run(async move { api::ai_api_key_present(key_id) }).await
                {
                    let _ = this.update(cx, |this, cx| {
                        let web = &mut this.pages.settings.ai.web;
                        if web.seq == seq {
                            web.key_present = present;
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }

    fn ai_web_update_key(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let web = &mut self.pages.settings.ai.web;
        let Some(input) = web.key.clone() else { return };
        let draft = value(&input, cx).trim().to_string();
        web.busy = true;
        web.error = None;
        web.status = None;
        cx.notify();
        let key_id = format!("web-search-{}", ai::prefs().web_search_provider);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                if remove {
                    api::ai_clear_api_key(key_id)
                } else {
                    api::ai_set_api_key(key_id, draft)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.pages.settings.ai.web.key_present = !remove;
                        if !remove {
                            ai::set_prefs(json!({ "webSearchEnabled": true }), cx);
                        }
                        let _ =
                            handle.update(cx, |_, window, cx| set_value(&input, "", window, cx));
                        this.pages.settings.ai.web.status = Some(
                            if remove {
                                "Search key removed."
                            } else {
                                "Search key saved. Web search is enabled."
                            }
                            .into(),
                        );
                    }
                    Err(e) => this.pages.settings.ai.web.error = Some(e),
                }
                this.pages.settings.ai.web.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_web_test(&mut self, cx: &mut Context<Self>) {
        let request_id = format!("search-test-{}", uuid::Uuid::new_v4());
        let web = &mut self.pages.settings.ai.web;
        web.request = Some(request_id.clone());
        web.busy = true;
        web.error = None;
        web.results.clear();
        web.status = Some("Searching the web…".into());
        cx.notify();
        let prefs = ai::prefs();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::ai_web_search(
                    &core,
                    request_id,
                    prefs.web_search_provider,
                    "Tauri".into(),
                    prefs.web_search_url,
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let web = &mut this.pages.settings.ai.web;
                match result {
                    Ok(sources) => {
                        let list: Vec<(String, String)> = sources
                            .iter()
                            .filter_map(|s| serde_json::to_value(s).ok())
                            .map(|v| {
                                (
                                    v["title"].as_str().unwrap_or("").to_string(),
                                    v["url"].as_str().unwrap_or("").to_string(),
                                )
                            })
                            .collect();
                        web.status = Some(format!("Connected · {} sources returned.", list.len()));
                        web.results = list;
                    }
                    Err(e) => {
                        web.status = None;
                        web.error = Some(e);
                    }
                }
                web.request = None;
                web.busy = false;
                cx.notify();
            });
        })
        .detach();
    }
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

/// A single-line input whose edits patch one AI pref.
fn pref_input(
    slot: &mut Option<Entity<InputState>>,
    key: &'static str,
    stored: &str,
    placeholder: &str,
    last_ph: &mut String,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Entity<InputState> {
    let input = slot
        .get_or_insert_with(|| {
            let s = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder.to_string())
                    .default_value(stored.to_string())
            });
            cx.subscribe(&s, move |_, state, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    let v = state.read(cx).value().to_string();
                    let current = serde_json::to_value(ai::prefs()).ok();
                    if current.as_ref().and_then(|c| c[key].as_str()) != Some(v.as_str()) {
                        ai::set_prefs(json!({ key: v }), cx);
                    }
                }
            })
            .detach();
            s
        })
        .clone();
    if value(&input, cx) != stored {
        set_value(&input, stored.to_string(), window, cx);
    }
    set_placeholder(&input, placeholder.to_string(), last_ph, window, cx);
    input
}

fn field(input: &Entity<InputState>, mono: bool, cx: &App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .items_center()
        .w_full()
        .rounded_lg_tw()
        .border_1()
        .bg(t.bg_input)
        .border_color(t.border_subtle)
        .text_color(t.text)
        .text_sm_tw()
        .px_3()
        .py_2()
        .child(input_slot(bare_input(input, mono)))
}

use gpui::App;

fn card(cx: &App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .flex_col()
        .gap_4()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .p_4()
}

fn set_placeholder(
    input: &Entity<InputState>,
    ph: String,
    last: &mut String,
    window: &mut Window,
    cx: &mut App,
) {
    if *last != ph {
        *last = ph.clone();
        input.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
    }
}

/// Which agents the AI button can open.
fn agents_card(cx: &mut Context<AppState>) -> gpui::Div {
    use azalea_core::agents::{self, AgentKind};
    let t = cx.az().clone();
    let mut body = card(cx).gap_0().mb_6().child(
        div()
            .text_sm_tw()
            .medium()
            .text_color(t.text)
            .child("Claude Code and Codex"),
    );
    body = body.child(div().mt_1().text_xs_tw().text_color(t.text_muted).child(
        "The AI button on a terminal opens the one installed on your computer, signed in with your own account. It sees that terminal and asks before it runs something. Azalea never sees your account.",
    ));
    for kind in AgentKind::ALL {
        let found = agents::find(kind);
        body = body.child(
            div()
                .mt_3()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .text_sm_tw()
                .child(div().flex_none().text_color(t.text).child(kind.label()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(match &found {
                            Some(path) => path.to_string_lossy().into_owned(),
                            None => "Not installed. The panel shows how.".into(),
                        }),
                ),
        );
    }
    body
}

pub(super) fn render(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let enabled = ai::is_enabled();
    let prefs = ai::prefs();
    let provider = prefs.provider();

    if state.pages.settings.ai.seen_provider.as_deref() != Some(prefs.provider_id.as_str()) {
        state.pages.settings.ai.seen_provider = Some(prefs.provider_id.clone());
        state.ai_settings_reset_for_provider(&prefs.provider_id, window, cx);
    }
    state.ai_models_effect(&prefs, cx);
    let web_key = prefs.web_search_provider.clone();
    if state.pages.settings.ai.web.seen.as_deref() != Some(web_key.as_str()) {
        state.pages.settings.ai.web.seen = Some(web_key.clone());
        state.ai_web_reset(&web_key, window, cx);
    }

    let mut out = div().child(
        div().mb_6().flex().flex_col().gap_2().child(
            setting_toggle("settings-ai-enabled", "Enable AI features", enabled)
                .description("When off, AI stays hidden except on this Settings tab. Keys stay in the OS keychain.")
                .on_change(|on, _, cx| ai::set_enabled(on, cx)),
        ),
    );
    if !enabled {
        return out
            .child(div().text_sm_tw().text_color(t.text_muted).child(
                "AI is off. Turn it on to use Claude Code or Codex beside a terminal, or a provider of your own.",
            ))
            .into_any_element();
    }
    out = out.child(agents_card(cx)).child(
        div()
            .mb_3()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child("The rest is for Azalea's own chat, with an API key or a local model."),
    );

    let ui = &state.pages.settings.ai;
    let busy = ui.busy;
    let derived_url = prefs.base_url();
    let models = models_for(&prefs, &ui.models);
    let loading_models = ui.models.loading;
    let models_error = ui.models.error.clone();
    let server_config = ui.models.server_config.clone();
    let key_present = ui.key_present;

    // ----- Connection -----
    let regions: &[&str] = match provider.region_kind {
        RegionKind::BedrockMantle => ai::BEDROCK_MANTLE_REGIONS,
        RegionKind::BedrockRuntime => ai::BEDROCK_RUNTIME_REGIONS,
        RegionKind::None => &[],
    };
    let mut conn = card(cx)
        .child(
            div()
                .mb_2()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child("Connection"),
        )
        .child(
            select(
                "settings-ai-provider",
                prefs.provider_id.clone(),
                ai::AI_PROVIDERS.iter().map(|p| opt(p.id, p.name)).collect(),
            )
            .label("Provider")
            .on_change({
                let view = cx.entity();
                move |id, _, cx| {
                    if !view.read(cx).pages.settings.ai.busy {
                        ai::set_prefs(json!({ "providerId": id.to_string() }), cx);
                    }
                }
            }),
        )
        .child(
            div()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(provider.description),
        );
    if provider.needs_region {
        conn = conn.child(
            select(
                "settings-ai-region",
                prefs.region.clone(),
                regions.iter().map(|r| opt(*r, *r)).collect(),
            )
            .label("AWS region")
            .on_change(|region, _, cx| ai::set_prefs(json!({ "region": region.to_string() }), cx)),
        );
    }
    if (provider.allow_custom_url || provider.base_url.is_none())
        && provider.id != "selfhost_server"
        && !provider.needs_region
    {
        let placeholder = if provider.id == "ollama" {
            "http://127.0.0.1:11434/v1"
        } else {
            "https://example.com/v1"
        };
        let mut slot = state.pages.settings.ai.base_url.take();
        let mut last = std::mem::take(&mut state.pages.settings.ai.base_url_placeholder);
        let input = pref_input(
            &mut slot,
            "customBaseUrl",
            &prefs.custom_base_url,
            placeholder,
            &mut last,
            window,
            cx,
        );
        state.pages.settings.ai.base_url = slot;
        state.pages.settings.ai.base_url_placeholder = last;
        conn = conn.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text)
                        .child("Base URL"),
                )
                .child(field(&input, false, cx)),
        );
    }
    if provider.needs_region {
        conn = conn.child(
            div()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_card)
                .px_3()
                .py_2()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(
                    div().flex().flex_wrap().child("Endpoint:\u{a0}").child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_color(t.text_secondary)
                            .child(derived_url.clone()),
                    ),
                ),
        );
    }
    if provider.id == "selfhost_server" {
        let server_enabled = server_config
            .as_ref()
            .is_some_and(|c| c["enabled"].as_bool() == Some(true));
        conn = conn.child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_xs_tw().line_height(r(0.75 * 1.625)).text_color(t.text_muted).child(
                    "Uses the active self-hosted account. Requests and terminal context go to your server; provider keys stay there. Sign in from the account switcher first.",
                ))
                .child(
                    div().flex().child(
                        button("settings-ai-test-server")
                            .secondary()
                            .disabled(busy || prefs.model.trim().is_empty() || !server_enabled)
                            .label("Test server AI")
                            .on_click(cx.listener(|this, _, _, cx| this.ai_test_connection(cx))),
                    ),
                ),
        );
    } else {
        let input = state
            .pages
            .settings
            .ai
            .api_key
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).masked(true)))
            .clone();
        let ph = if key_present {
            "Replace saved key".to_string()
        } else {
            format!("{} API key", provider.name)
        };
        let mut last = std::mem::take(&mut state.pages.settings.ai.api_key_placeholder);
        set_placeholder(&input, ph, &mut last, window, cx);
        state.pages.settings.ai.api_key_placeholder = last;
        let draft_empty = value(&input, cx).trim().is_empty();
        let note = if key_present {
            "A key is saved in the OS keychain for this provider. Paste a new one to replace it."
        } else if provider.id == "ollama" {
            "Local Ollama works without an API key."
        } else {
            "Paste your key. It is stored in the OS keychain, not in backups."
        };
        conn = conn.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text)
                        .child("API key"),
                )
                .child(div().text_xs_tw().text_color(t.text_muted).child(note))
                .child(field(&input, true, cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            button("settings-ai-save-key")
                                .disabled(busy || draft_empty)
                                .label("Save key")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.ai_save_key(window, cx)),
                                ),
                        )
                        .child(
                            button("settings-ai-clear-key")
                                .ghost()
                                .disabled(busy || !key_present)
                                .label("Clear key")
                                .on_click(cx.listener(|this, _, _, cx| this.ai_clear_key(cx))),
                        )
                        .child(
                            button("settings-ai-test")
                                .secondary()
                                .disabled(
                                    busy || (!key_present && provider.id != "ollama")
                                        || prefs.model.trim().is_empty()
                                        || derived_url.is_empty(),
                                )
                                .label("Test connection")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.ai_test_connection(cx)),
                                ),
                        ),
                ),
        );
    }

    // ----- Models -----
    let mut header = div().flex().items_center().justify_between().gap_2().child(
        div()
            .text_sm_tw()
            .medium()
            .text_color(t.text)
            .child("Models"),
    );
    if provider.supports_model_list {
        header = header.child(
            button("settings-ai-refresh-models")
                .sm()
                .ghost()
                .disabled(
                    loading_models
                        || busy
                        || (derived_url.is_empty() && provider.id != "selfhost_server"),
                )
                .label(if loading_models {
                    "Loading…"
                } else {
                    "Refresh models"
                })
                .on_click(cx.listener(|this, _, _, cx| this.ai_refresh_models(cx))),
        );
    }
    let mut models_card =
        card(cx)
            .child(header)
            .child(div().text_xs_tw().text_color(t.text_muted).child(
                if provider.supports_model_list {
                    "Listed from your provider. Custom IDs you add are saved for this provider."
                } else {
                    "This endpoint has no model list. Pick a supported model or add the exact ID."
                },
            ))
            .child(
                select(
                    "settings-ai-model",
                    prefs.model.clone(),
                    models
                        .iter()
                        .map(|(id, label)| opt(id.clone(), label.clone()))
                        .collect(),
                )
                .label("Active model")
                .placeholder(if loading_models {
                    "Loading models…"
                } else {
                    "Select model"
                })
                .on_change(|model, _, cx| ai::set_prefs(json!({ "model": model.to_string() }), cx)),
            );
    if let Some(err) = models_error {
        let lower = err.to_lowercase();
        let text = if lower.contains("invalid_api_key") || err.contains("401") {
            "Invalid API key. Check the key above.".to_string()
        } else if err.encode_utf16().count() > 140 {
            let head: Vec<u16> = err.encode_utf16().take(137).collect();
            format!("{}…", String::from_utf16_lossy(&head))
        } else {
            err.clone()
        };
        models_card = models_card.child(
            div()
                .text_xs_tw()
                .line_height(r(0.75 * 1.375))
                .text_color(t.danger)
                .child(text),
        );
    }
    if provider.id == "selfhost_server" {
        let default_model = server_config
            .as_ref()
            .and_then(|c| c["defaultModel"].as_str())
            .map(String::from);
        models_card = models_card.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child("Models are managed by this server's administrator."),
                )
                .child(
                    div().flex().child(
                        button("settings-ai-server-default")
                            .sm()
                            .ghost()
                            .disabled(default_model.as_deref().unwrap_or("").is_empty())
                            .label("Use server default")
                            .on_click(move |_, _, cx| {
                                ai::set_prefs(
                                    json!({ "model": default_model.clone().unwrap_or_default() }),
                                    cx,
                                )
                            }),
                    ),
                ),
        );
    } else {
        let draft = state
            .pages
            .settings
            .ai
            .model_draft
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .rows(2)
                        .placeholder("Exact model ID")
                })
            })
            .clone();
        let draft_text = draft.read(cx).value().to_string();
        models_card = models_card
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(r(0.375))
                    .child(
                        div()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child("Add custom model IDs (one per line, or separated by commas)"),
                    )
                    .child(
                        div()
                            .rounded_lg_tw()
                            .border_1()
                            .bg(t.bg_input)
                            .border_color(t.border_subtle)
                            .text_color(t.text)
                            .px_3()
                            .py_2()
                            .text_sm_tw()
                            .child(
                                Textarea::new(&draft)
                                    .appearance(false)
                                    .bordered(false)
                                    .p_0()
                                    .text_sm_tw()
                                    .font_family("JetBrains Mono"),
                            ),
                    ),
            )
            .child(
                div().flex().child(
                    button("settings-ai-add-models")
                        .sm()
                        .disabled(draft_text.trim().is_empty())
                        .label("Add models")
                        .on_click({
                            let draft = draft.clone();
                            let pid = prefs.provider_id.clone();
                            move |_, window, cx| {
                                let text = draft.read(cx).value().to_string();
                                ai::add_custom_models(&pid, &text, cx);
                                draft.update(cx, |s, cx| s.set_value("", window, cx));
                            }
                        }),
                ),
            );
        let customs = prefs.custom_models_for(&prefs.provider_id).to_vec();
        for (i, id) in customs.iter().enumerate() {
            let remove = {
                let id = id.clone();
                let prefs = prefs.clone();
                let models = models.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let remaining: Vec<String> = prefs
                        .custom_models_for(&prefs.provider_id)
                        .iter()
                        .filter(|m| **m != id)
                        .cloned()
                        .collect();
                    let mut custom = prefs.custom_models.clone();
                    custom.insert(prefs.provider_id.clone(), remaining);
                    let mut patch = json!({ "customModels": custom });
                    if prefs.model == id {
                        patch["model"] = json!(models
                            .iter()
                            .find(|(m, _)| *m != id)
                            .map(|(m, _)| m.clone())
                            .unwrap_or_default());
                    }
                    ai::set_prefs(patch, cx);
                }
            };
            models_card = models_card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs_tw()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_color(t.text_secondary)
                            .child(id.clone()),
                    )
                    .child(
                        button(("settings-ai-remove-model", i))
                            .sm()
                            .ghost()
                            .label("Remove")
                            .on_click(remove),
                    ),
            );
        }
    }

    // ----- Agent behavior -----
    let mode = select(
        "settings-ai-mode",
        prefs.mode.clone(),
        vec![opt("ask", "Ask"), opt("agent", "Agent")],
    )
    .label("Default mode")
    .on_change(|v, _, cx| ai::set_prefs(json!({ "mode": v.to_string() }), cx));
    let access = select(
        "settings-ai-access",
        prefs.access.clone(),
        vec![
            opt("confirm", "Confirm each command"),
            opt("full", "Full access (no approval)"),
        ],
    )
    .label("Default access")
    .on_change(|v, _, cx| ai::set_prefs(json!({ "access": v.to_string() }), cx));
    let pair = if ctx.bp.sm {
        div()
            .flex()
            .gap_3()
            .child(div().flex_1().min_w_0().child(mode))
            .child(div().flex_1().min_w_0().child(access))
    } else {
        div().flex().flex_col().gap_3().child(mode).child(access)
    };
    let mut agent = card(cx)
        .child(
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child("Agent behavior"),
        )
        .child(pair)
        .child(
            setting_toggle(
                "settings-ai-context",
                "Include terminal context",
                prefs.include_terminal_context,
            )
            .description("Send recent terminal output with your request.")
            .on_change(|on, _, cx| ai::set_prefs(json!({ "includeTerminalContext": on }), cx)),
        );
    if prefs.access == "full" {
        let red = theme::css("#f87171");
        agent = agent.child(
            div()
                .rounded_xl_tw()
                .border_1()
                .border_color(with_alpha(red, 0.35))
                .bg(with_alpha(red, 0.08))
                .px(r(0.875))
                .py_3()
                .text_xs_tw()
                .line_height(r(0.75 * 1.625))
                .text_color(theme::css("#fca5a5"))
                .child(
                    "Full access runs Agent shell commands on the active session without asking. Destructive commands can wipe data. Prefer Confirm unless you trust the model and the host.",
                ),
        );
    }

    let web = web_search(state, &prefs, window, cx);

    let ui = &state.pages.settings.ai;
    let mut body = div()
        .flex()
        .flex_col()
        .gap_5()
        .child(conn)
        .child(models_card)
        .child(agent)
        .child(web);
    if let Some(s) = ui.status.clone() {
        body = body.child(div().text_xs_tw().text_color(t.text_secondary).child(s));
    }
    if let Some(e) = ui.error.clone() {
        body = body.child(div().text_xs_tw().text_color(t.danger).child(e));
    }
    out = out.child(body);
    let _ = px(0.);
    out.into_any_element()
}

/// AiWebSearchSettings.tsx.
fn web_search(
    state: &mut AppState,
    prefs: &AiPrefs,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let provider = prefs.web_search_provider.as_str();
    let name = match provider {
        "mwmbl" => "Mwmbl",
        "duckduckgo" => "DuckDuckGo",
        "tavily" => "Tavily",
        "brave" => "Brave",
        _ => "SearXNG",
    };
    let busy = state.pages.settings.ai.web.busy;
    let key_present = state.pages.settings.ai.web.key_present;
    let mut out = card(cx)
        .child(div().text_sm_tw().medium().text_color(t.text).child("Web search"))
        .child(
            setting_toggle("settings-ai-web", "Allow web search", prefs.web_search_enabled)
                .description(
                    "Ask and Agent can search the web and cite sources. Queries go to the search provider you select.",
                )
                .on_change(|on, _, cx| ai::set_prefs(json!({ "webSearchEnabled": on }), cx)),
        )
        .child(
            select(
                "settings-ai-web-provider",
                prefs.web_search_provider.clone(),
                vec![
                    opt("duckduckgo", "DuckDuckGo (no key required)"),
                    opt("mwmbl", "Mwmbl (no key, sparse index)"),
                    opt("tavily", "Tavily"),
                    opt("brave", "Brave Search"),
                    opt("searxng", "SearXNG (your own instance)"),
                ],
            )
            .label("Search provider")
            .disabled(busy)
            .on_change(|v, _, cx| ai::set_prefs(json!({ "webSearchProvider": v.to_string() }), cx)),
        );
    match provider {
        "mwmbl" => {
            out = out.child(div().text_xs_tw().text_color(t.text_muted).child(
                "Works without a key or account. Mwmbl uses its own public index, with less coverage than larger engines.",
            ));
        }
        "duckduckgo" => {
            out = out.child(div().text_xs_tw().text_color(t.text_muted).child(
                "Works without an API key. Uses DuckDuckGo public results; temporary limits or browser verification show up as errors.",
            ));
        }
        "searxng" => {
            let mut slot = state.pages.settings.ai.web.url.take();
            let mut last = String::from("https://search.example.com");
            let input = pref_input(
                &mut slot,
                "webSearchUrl",
                &prefs.web_search_url,
                "https://search.example.com",
                &mut last,
                window,
                cx,
            );
            state.pages.settings.ai.web.url = slot;
            input.update(cx, |s, cx| s.set_disabled(busy, cx));
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(r(0.375))
                    .child(
                        div()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child("Instance URL · JSON search output must be enabled"),
                    )
                    .child(field(&input, false, cx)),
            );
        }
        _ => {
            let input = state
                .pages
                .settings
                .ai
                .web
                .key
                .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).masked(true)))
                .clone();
            let ph = if key_present {
                "Replace saved search key".to_string()
            } else {
                format!("{name} search API key")
            };
            let mut last = std::mem::take(&mut state.pages.settings.ai.web.key_placeholder);
            set_placeholder(&input, ph, &mut last, window, cx);
            state.pages.settings.ai.web.key_placeholder = last;
            let draft_empty = value(&input, cx).trim().is_empty();
            let note: SharedString = if key_present {
                format!("{name} search key is saved. Leave this blank to use it.").into()
            } else {
                format!("Use a {name} search API key. This is separate from your AI model key and stays in the OS keychain.")
                    .into()
            };
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_xs_tw().text_color(t.text_muted).child(note))
                    .child(field(&input, true, cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                button("settings-ai-web-save")
                                    .sm()
                                    .disabled(busy || draft_empty)
                                    .label("Save search key")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_web_update_key(false, window, cx)
                                    })),
                            )
                            .child(
                                button("settings-ai-web-clear")
                                    .sm()
                                    .ghost()
                                    .disabled(busy || !key_present)
                                    .label("Clear key")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_web_update_key(true, window, cx)
                                    })),
                            ),
                    ),
            );
        }
    }
    let test_disabled = busy
        || match provider {
            "mwmbl" | "duckduckgo" => false,
            "searxng" => prefs.web_search_url.trim().is_empty(),
            _ => !key_present,
        };
    out = out.child(
        div().flex().child(
            button("settings-ai-web-test")
                .sm()
                .secondary()
                .disabled(test_disabled)
                .label(if busy {
                    "Working…"
                } else {
                    "Test web search"
                })
                .on_click(cx.listener(|this, _, _, cx| this.ai_web_test(cx))),
        ),
    );
    let web = &state.pages.settings.ai.web;
    if let Some(s) = web.status.clone() {
        out = out.child(div().text_xs_tw().text_color(t.text_secondary).child(s));
    }
    if let Some(e) = web.error.clone() {
        out = out.child(div().text_xs_tw().text_color(t.danger).child(e));
    }
    if !web.results.is_empty() {
        let mut list = div().flex().flex_col().gap_1();
        for (i, (title, url)) in web.results.iter().enumerate() {
            let url = url.clone();
            let accent = t.accent;
            list = list.child(
                div()
                    .id(("settings-ai-web-result", i))
                    .truncate()
                    .text_xs_tw()
                    .underline()
                    .text_color(accent)
                    .cursor_pointer()
                    .child(title.clone())
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        out = out.child(list);
    }
    out.into_any_element()
}
