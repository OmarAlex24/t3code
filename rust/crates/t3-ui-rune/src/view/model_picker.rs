//! The composer's model picker, 1:1 with the web client's docked `ProviderModelPicker`: the
//! provider rail (`ModelPickerSidebar`), the searchable list (`ModelPickerContent`,
//! `ModelListRow`), the effort column and footer (`ComposerModelEffort`), the permissions section
//! (`ComposerPermissionsSection`) and the model trigger. Providers' marks come from
//! [`crate::provider_icons::provider_mark`].

use std::collections::HashSet;

use rune::{
    Align, Color, Cursor, Curve, Easing, El, Icon, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx,
    col, el, row, text,
};
use rune_kit::TextInput;
use serde_json::{Map, Value, json};
use t3_client_runtime::commands::{ModelSelection, RuntimeMode};
use t3_client_runtime::wire::{
    ModelFavorite, ProviderModel, ProviderOptionDescriptor, ProviderSummary, SelectOption,
    option_selections,
};

use crate::app::{App, Overlay, UiCommand};
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;
use crate::view::parts::{fade, small_switch};
use crate::{icons, motion};

/// The list pane's width (`max-w-90`), the provider rail's included.
const CONTENT_WIDTH: f32 = 360.0;
/// The provider rail (`w-11`).
const RAIL_WIDTH: f32 = 44.0;
/// The effort column (`w-48`).
const EFFORT_WIDTH: f32 = 192.0;
/// The docked body's fixed height (`h-86.5`), so a model with more options never resizes it.
const BODY_HEIGHT: f32 = 346.0;
/// The Antigravity pseudo-model that stands for "the agent's default".
const ANTIGRAVITY_DEFAULT_MODEL: &str = "antigravity-default";

/// Which rail entry the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerTab {
    /// The starred models of every provider.
    Favorites,
    /// One provider instance's models.
    Provider(String),
}

/// The picker's own state: what is typed, the tab, the highlighted row and the open menus.
#[derive(Default)]
pub struct ModelPickerState {
    /// The search field.
    pub query: TextEdit,
    /// The rail entry; `None` picks one from the selection.
    pub tab: Option<PickerTab>,
    /// The highlighted list row, for ↑ ↓ and Enter.
    pub highlighted: usize,
    /// Providers whose older models show ("Show more").
    pub legacy_open: HashSet<String>,
    /// Whether the footer's Permissions menu is open.
    pub permissions_open: bool,
    /// The option row whose choices show beside the effort column.
    pub option_menu: Option<String>,
    /// The permission mode the pointer previews.
    pub preview_mode: Option<RuntimeMode>,
}

/// One row of the model list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    /// A model to pick.
    Model {
        /// Its provider instance.
        instance_id: String,
        /// Its id.
        slug: String,
    },
    /// The toggle that shows or hides a provider's older models.
    ShowMore {
        /// The provider instance.
        instance_id: String,
        /// Whether they show.
        expanded: bool,
    },
}

/// What a picker reads besides its own state.
pub struct Catalog<'a> {
    /// The providers, in the server's order.
    pub providers: &'a [ProviderSummary],
    /// The starred models.
    pub favorites: &'a [ModelFavorite],
    /// The model and options the next message runs on.
    pub active: Option<&'a ModelSelection>,
}

impl Catalog<'_> {
    fn provider(&self, instance_id: &str) -> Option<&ProviderSummary> {
        self.providers
            .iter()
            .find(|provider| provider.instance_id == instance_id)
    }

    /// The provider and model a selection names.
    #[must_use]
    pub fn resolve(
        &self,
        selection: &ModelSelection,
    ) -> Option<(&ProviderSummary, &ProviderModel)> {
        let provider = self.provider(&selection.instance_id)?;
        Some((provider, provider.model(&selection.model)?))
    }

    fn is_favorite(&self, instance_id: &str, slug: &str) -> bool {
        self.favorites
            .iter()
            .any(|favorite| favorite.provider == instance_id && favorite.model == slug)
    }

    fn is_active(&self, instance_id: &str, slug: &str) -> bool {
        self.active
            .is_some_and(|active| active.instance_id == instance_id && active.model == slug)
    }

    /// Every model the picker offers, provider by provider (`flatModels`): a ready provider's,
    /// and the model in use even while its provider is not ready, so the choice stays visible.
    fn models(&self) -> Vec<(&ProviderSummary, &ProviderModel)> {
        self.providers
            .iter()
            .filter(|provider| provider.enabled)
            .flat_map(|provider| {
                provider.models.iter().filter_map(move |model| {
                    let hidden =
                        provider.driver == "antigravity" && model.slug == ANTIGRAVITY_DEFAULT_MODEL;
                    let offered = provider.is_picker_ready()
                        || self.is_active(&provider.instance_id, &model.slug);
                    (offered && !hidden).then_some((provider, model))
                })
            })
            .collect()
    }

    /// The rail's providers: every one turned on (`isProviderInstancePickerVisible`).
    fn rail(&self) -> impl Iterator<Item = &ProviderSummary> {
        self.providers.iter().filter(|provider| provider.enabled)
    }

    /// The tab a picker opens on: Favorites while one is pickable, else the model's provider,
    /// else the first ready one.
    #[must_use]
    pub fn default_tab(&self) -> PickerTab {
        let models = self.models();
        if models
            .iter()
            .any(|(provider, model)| self.is_favorite(&provider.instance_id, &model.slug))
        {
            return PickerTab::Favorites;
        }
        self.active
            .and_then(|active| self.provider(&active.instance_id))
            .or_else(|| self.rail().find(|provider| provider.is_picker_ready()))
            .map_or(PickerTab::Favorites, |provider| {
                PickerTab::Provider(provider.instance_id.clone())
            })
    }

    /// The list's rows for `tab` and `query`: ranked across every provider while searching;
    /// Favorites in provider order; a provider's favorites first and its older models behind
    /// "Show more" (`ModelPickerContent`).
    #[must_use]
    pub fn rows(
        &self,
        tab: &PickerTab,
        query: &str,
        legacy_open: &HashSet<String>,
    ) -> Vec<PickerRow> {
        let row_of = |(provider, model): &(&ProviderSummary, &ProviderModel)| PickerRow::Model {
            instance_id: provider.instance_id.clone(),
            slug: model.slug.clone(),
        };
        let models = self.models();
        if !query.trim().is_empty() {
            let mut ranked: Vec<(i64, bool, usize, PickerRow)> = models
                .iter()
                .enumerate()
                .filter_map(|(order, entry)| {
                    let favorite = self.is_favorite(&entry.0.instance_id, &entry.1.slug);
                    let score = search_score(entry.0, entry.1, favorite, query)?;
                    Some((score, favorite, order, row_of(entry)))
                })
                .collect();
            ranked.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
            return ranked.into_iter().map(|(.., row)| row).collect();
        }
        let PickerTab::Provider(instance_id) = tab else {
            return models
                .iter()
                .filter(|(provider, model)| self.is_favorite(&provider.instance_id, &model.slug))
                .map(row_of)
                .collect();
        };
        let (mut favorites, mut current, mut legacy) = (Vec::new(), Vec::new(), Vec::new());
        for entry in models
            .iter()
            .filter(|(provider, _)| &provider.instance_id == instance_id)
        {
            if self.is_favorite(instance_id, &entry.1.slug) {
                favorites.push(row_of(entry));
            } else if entry.1.is_legacy {
                legacy.push(row_of(entry));
            } else {
                current.push(row_of(entry));
            }
        }
        favorites.append(&mut current);
        if !legacy.is_empty() {
            let expanded = legacy_open.contains(instance_id);
            if expanded {
                favorites.append(&mut legacy);
            }
            favorites.push(PickerRow::ShowMore {
                instance_id: instance_id.clone(),
                expanded,
            });
        }
        favorites
    }
}

/// `scoreQueryMatch`'s tiers: the score each kind of match starts from (`None` skips the kind),
/// the characters a word starts after, and whether where the match falls counts.
pub(crate) struct MatchTiers {
    /// The whole value is the query.
    pub exact: i64,
    /// The value starts with the query.
    pub prefix: Option<i64>,
    /// A word of the value starts with the query.
    pub boundary: Option<i64>,
    /// The value holds the query.
    pub includes: Option<i64>,
    /// The query's characters appear in order.
    pub fuzzy: Option<i64>,
    /// What a word starts after.
    pub markers: &'static [char],
    /// Score every match of a kind alike, wherever it falls and however long the value is.
    pub ignore_position: bool,
}

/// `scoreQueryMatch` (`@t3tools/shared/searchRanking`); `value` and `query` come trimmed and
/// lowercased. Lower is better; positions count in characters.
pub(crate) fn score_query_match(value: &str, query: &str, tiers: &MatchTiers) -> Option<i64> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    if value == query {
        return Some(tiers.exact);
    }
    let count = |text: &str| i64::try_from(text.chars().count()).unwrap_or(i64::MAX);
    let at = |byte: usize| count(&value[..byte]);
    let (value_len, query_len) = (count(value), count(query));
    let penalty = if tiers.ignore_position {
        0
    } else {
        (value_len - query_len).clamp(0, 64)
    };
    let placed = |index: i64| {
        if tiers.ignore_position {
            0
        } else {
            index * 2 + penalty
        }
    };
    if let Some(base) = tiers.prefix
        && value.starts_with(query)
    {
        return Some(base + penalty);
    }
    if let Some(base) = tiers.boundary
        && let Some(index) = tiers
            .markers
            .iter()
            .filter_map(|marker| {
                value
                    .find(&format!("{marker}{query}"))
                    .map(|byte| at(byte + marker.len_utf8()))
            })
            .min()
    {
        return Some(base + placed(index));
    }
    if let Some(base) = tiers.includes
        && let Some(byte) = value.find(query)
    {
        return Some(base + placed(at(byte)));
    }
    let base = tiers.fuzzy?;
    let mut wanted = query.chars().peekable();
    let (mut first, mut previous, mut gaps) = (None, None, 0_i64);
    for (index, glyph) in value.chars().enumerate() {
        let Some(&next) = wanted.peek() else {
            break;
        };
        if glyph != next {
            continue;
        }
        let index = i64::try_from(index).unwrap_or(i64::MAX);
        first.get_or_insert(index);
        if let Some(previous) = previous {
            gaps += index - previous - 1;
        }
        previous = Some(index);
        wanted.next();
    }
    if wanted.peek().is_some() {
        return None;
    }
    let (first, last) = (first.unwrap_or(0), previous.unwrap_or(0));
    let span = last - first + 1 - query_len;
    let lead = if tiers.ignore_position {
        0
    } else {
        first * 2 + (value_len - query_len).min(64)
    };
    Some(base + lead + gaps * 3 + span)
}

/// The model search's field score: [`score_query_match`] with `ignorePosition`, and the in-order
/// subsequence only from three characters.
fn score_field(value: &str, token: &str, base: i64) -> Option<i64> {
    score_query_match(
        value,
        token,
        &MatchTiers {
            exact: base,
            prefix: Some(base + 2),
            boundary: Some(base + 4),
            includes: Some(base + 6),
            fuzzy: (token.chars().count() >= 3).then_some(base + 100),
            markers: &[' ', '-', '_', '/'],
            ignore_position: true,
        },
    )
}

/// `scoreModelPickerSearch`: every query word must match a field (name, short name, backend,
/// driver, provider, all of them together, id); lower is better, favorites rank up.
fn search_score(
    provider: &ProviderSummary,
    model: &ProviderModel,
    favorite: bool,
    query: &str,
) -> Option<i64> {
    let normalize = |text: &str| text.trim().to_lowercase();
    let words: Vec<String> = normalize(query)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return Some(0);
    }
    let joined = words.join(" ");
    let name = normalize(&model.name);
    let short = model
        .short_name
        .as_deref()
        .map(normalize)
        .unwrap_or_default();
    let squash = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined == squash(&name) || (!short.is_empty() && joined == squash(&short)) {
        return Some(-1000);
    }
    let sub = model
        .sub_provider
        .as_deref()
        .map(normalize)
        .unwrap_or_default();
    let all = normalize(
        &[
            model.name.as_str(),
            model.short_name.as_deref().unwrap_or_default(),
            model.sub_provider.as_deref().unwrap_or_default(),
            provider.driver.as_str(),
            provider.label(),
        ]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" "),
    );
    let fields = [
        name,
        short,
        sub,
        normalize(&provider.driver),
        normalize(provider.label()),
        all,
        normalize(&model.slug),
    ];
    let mut score = 0;
    for word in &words {
        score += fields
            .iter()
            .zip((0_i64..).step_by(10))
            .filter_map(|(field, base)| score_field(field, word, base))
            .min()?;
    }
    Some(if favorite { score - 24 } else { score })
}

/// The model families a driver names natively (`providerClients`' `modelFamilies`).
fn native_families(driver: &str) -> &'static [&'static str] {
    match driver {
        "codex" => &["GPT-", "GPT "],
        "claudeAgent" => &["Claude "],
        "cursor" => &["Grok "],
        "antigravity" => &["Gemini "],
        "muse" => &["Muse "],
        _ => &[],
    }
}

/// `modelShortName`: the name without its family where the provider's own mark says it (`Claude
/// Opus 5.5` → `Opus 5.5` beside Claude's mark), or `None` when nothing shorter reads clearly.
fn short_name(name: &str, driver: &str) -> Option<String> {
    const FAMILIES: [&str; 6] = ["Claude ", "GPT-", "GPT ", "Gemini ", "Muse ", "Grok "];
    const VARIANTS: [&str; 32] = [
        "pro",
        "flash",
        "mini",
        "max",
        "lite",
        "nano",
        "ultra",
        "plus",
        "fast",
        "turbo",
        "preview",
        "latest",
        "thinking",
        "reasoning",
        "build",
        "code",
        "image",
        "vision",
        "audio",
        "live",
        "custom",
        "tools",
        "exp",
        "experimental",
        "chat",
        "tts",
        "stt",
        "non",
        "transcribe",
        "",
        "",
        "",
    ];
    let is_version = |word: &str| {
        let word = word.strip_prefix(['v', 'V']).unwrap_or(word);
        let digits = word.trim_end_matches(|glyph: char| glyph.is_ascii_alphabetic());
        word.len() - digits.len() <= 1
            && !digits.is_empty()
            && digits
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let words = |text: &str| -> Vec<String> {
        let mut plain = String::new();
        let mut depth = 0;
        for glyph in text.chars() {
            match glyph {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ if depth == 0 => plain.push(glyph),
                _ => {}
            }
        }
        plain
            .split(|glyph: char| glyph.is_whitespace() || glyph == '-')
            .filter(|word| !word.is_empty() && !is_version(word))
            .map(str::to_owned)
            .collect()
    };
    let names_model = |text: &str| {
        words(text)
            .iter()
            .any(|word| !VARIANTS.contains(&word.to_lowercase().as_str()))
    };
    let unprefixed = name
        .split_once(": ")
        .filter(|(vendor, rest)| {
            vendor.len() <= 25
                && vendor.starts_with(|glyph: char| glyph.is_ascii_uppercase())
                && !rest.starts_with(char::is_whitespace)
        })
        .map_or(name, |(_, rest)| rest);
    let without_family = FAMILIES
        .iter()
        .find(|family| unprefixed.starts_with(**family))
        .and_then(|family| {
            let rest = unprefixed[family.len()..].trim();
            let keep = if native_families(driver).contains(family) {
                !words(rest).is_empty()
            } else {
                names_model(rest)
            };
            keep.then(|| {
                if rest.contains(char::is_whitespace) {
                    rest.to_owned()
                } else {
                    rest.replace('-', " ")
                }
            })
        });
    let short = without_family.unwrap_or_else(|| {
        if names_model(unprefixed) {
            unprefixed.to_owned()
        } else {
            name.to_owned()
        }
    });
    (short != name).then_some(short)
}

/// The trigger's model name (`getTriggerDisplayModelName`).
pub(crate) fn trigger_name(provider: &ProviderSummary, model: &ProviderModel) -> String {
    model
        .short_name
        .clone()
        .or_else(|| short_name(&model.name, &provider.driver))
        .unwrap_or_else(|| model.name.clone())
}

/// A model's options split the way the web composer places them (`splitSpeed` and
/// `columnControls`): speed and Ultracode in the footer, the reasoning control at the top of the
/// column, every other option under it.
struct Controls<'a> {
    speed: Option<&'a SelectOption>,
    fast: Option<&'a ProviderOptionDescriptor>,
    ultracode: Option<&'a ProviderOptionDescriptor>,
    effort: Option<&'a ProviderOptionDescriptor>,
    others: Vec<&'a ProviderOptionDescriptor>,
}

impl<'a> Controls<'a> {
    fn of(model: &'a ProviderModel) -> Self {
        let mut controls = Self {
            speed: None,
            fast: None,
            ultracode: None,
            effort: None,
            others: Vec::new(),
        };
        for descriptor in &model.options {
            match descriptor {
                ProviderOptionDescriptor::Select(select) if select.id == "serviceTier" => {
                    controls.speed = Some(select);
                }
                ProviderOptionDescriptor::Boolean(toggle) if toggle.id == "fastMode" => {
                    controls.fast = Some(descriptor);
                }
                ProviderOptionDescriptor::Boolean(toggle) if toggle.id == "ultracode" => {
                    controls.ultracode = Some(descriptor);
                }
                _ if controls.effort.is_none() && descriptor.is_reasoning() => {
                    controls.effort = Some(descriptor);
                }
                _ => controls.others.push(descriptor),
            }
        }
        controls
    }
}

/// The label of `descriptor`'s value under `selections`.
fn value_label(
    descriptor: &ProviderOptionDescriptor,
    selections: Option<&Map<String, Value>>,
) -> Option<String> {
    let value = descriptor.value(selections)?;
    match descriptor {
        ProviderOptionDescriptor::Select(select) => select
            .choice(value.as_str()?)
            .map(|choice| choice.label.clone()),
        ProviderOptionDescriptor::Boolean(_) => Some(
            if value == Value::Bool(true) {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
        ),
    }
}

/// What the trigger shows after the model name (`describeComposerEffort`, effort as a word): the
/// effort, a bolt for Fast, the Ultracode mark, a context window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffortSuffix {
    /// The effort level's word (`High`, `Extra High`, `Thinking On`).
    pub word: Option<String>,
    /// `Fast` or `Ultrafast`.
    pub speed: Option<&'static str>,
    /// Whether Ultracode is on.
    pub ultracode: bool,
    /// The context window's label.
    pub context_window: Option<String>,
}

impl EffortSuffix {
    /// The suffix of `model` under `selections`.
    #[must_use]
    pub fn of(model: &ProviderModel, selections: Option<&Map<String, Value>>) -> Self {
        let controls = Controls::of(model);
        let word = controls.effort.and_then(|effort| match effort {
            ProviderOptionDescriptor::Boolean(toggle) => {
                value_label(effort, selections).map(|state| format!("{} {state}", toggle.label))
            }
            ProviderOptionDescriptor::Select(select) => value_label(effort, selections)
                .or_else(|| (select.id == "thinking").then(|| select.label.clone())),
        });
        let speed = if controls
            .fast
            .and_then(|fast| fast.value(selections))
            .is_some_and(|on| on == Value::Bool(true))
        {
            Some("Fast")
        } else {
            controls.speed.and_then(|tier| {
                let current = ProviderOptionDescriptor::Select(tier.clone()).value(selections)?;
                let label = tier.choice(current.as_str()?)?.label.as_str();
                match label {
                    "Fast" => Some("Fast"),
                    "Ultrafast" => Some("Ultrafast"),
                    _ => None,
                }
            })
        };
        let ultracode = controls
            .ultracode
            .and_then(|toggle| toggle.value(selections))
            .is_some_and(|on| on == Value::Bool(true));
        let context_window = model
            .options
            .iter()
            .find(|descriptor| descriptor.id() == "contextWindow")
            .and_then(|descriptor| value_label(descriptor, selections));
        Self {
            word,
            speed,
            ultracode,
            context_window,
        }
    }

    /// The words a screen reader and the trigger's label read (`High · Fast`).
    #[must_use]
    pub fn detail(&self) -> String {
        let mut parts: Vec<String> = self.word.iter().cloned().collect();
        parts.extend(self.speed.map(str::to_owned));
        if self.ultracode {
            parts.push("Ultracode".to_owned());
        }
        parts.extend(self.context_window.clone());
        parts.join(" · ")
    }
}

/// A permission mode's glyph (`runtimeModeConfig`).
#[must_use]
pub fn mode_icon(mode: RuntimeMode) -> &'static Icon {
    match mode {
        RuntimeMode::ApprovalRequired => &icons::LOCK,
        RuntimeMode::AutoAcceptEdits => &icons::PEN_LINE,
        RuntimeMode::Auto => &icons::SHIELD_CHECK,
        RuntimeMode::FullAccess => &icons::SHIELD_OFF,
    }
}

fn interactive(control: El) -> El {
    control.cursor(Cursor::Pointer)
}

/// The colour and opacity curve of the picker's rows and rail (`transition-colors`).
fn row_feel(control: El) -> El {
    control.hover_motion(motion::TRANSITION, motion::TRANSITION)
}

fn check(size: f32, color: Color) -> El {
    glyph(&icons::CHECK, size, color)
}

/// The rail (`ModelPickerSidebar`): Favorites, a rule, then each provider turned on; the
/// selected one carries the primary bar on its right edge.
fn rail(catalog: &Catalog<'_>, tab: &PickerTab, palette: &Palette) -> El {
    // `transition-[top] duration-200 ease-out`: the bar slides to the tab picked.
    let selected_bar = || {
        el().absolute(33.0, 8.0)
            .size(3.0, 20.0)
            .radius(1.5)
            .fill(palette.primary)
            .matched("model-picker/rail-bar")
            .matched_motion(Curve::tween(0.2, Easing::EASE_OUT))
    };
    let mut favorites = interactive(row_feel(
        el().key("model-picker/tab/favorites")
            .role("button")
            .label("Favorites")
            .checked(*tab == PickerTab::Favorites)
            .size(36.0, 36.0)
            .radius(metrics::RADIUS_MD - 2.0)
            .center()
            .hover_fill(palette.wash(0.10))
            .on_press(|app: &mut App| app.picker_tab(PickerTab::Favorites))
            .child(glyph(&icons::STAR_FILLED, 20.0, palette.foreground)),
    ));
    if *tab == PickerTab::Favorites {
        favorites = favorites.child(selected_bar());
    }
    let mut column = col()
        .key("model-picker/rail")
        .role("toolbar")
        .label("Providers")
        .w(RAIL_WIDTH)
        .h_full()
        .padding(4.0)
        .gap(4.0)
        .fill(fade(palette.surface_muted, 0.3))
        .corners([metrics::RADIUS_LG - 1.0, 0.0, 0.0, 0.0])
        .child(favorites)
        .child(el().w_full().h(1.0).fill(fade(palette.border, 0.7)));
    for provider in catalog.rail() {
        let ready = provider.is_picker_ready();
        let selected = *tab == PickerTab::Provider(provider.instance_id.clone());
        let instance_id = provider.instance_id.clone();
        let label = if ready {
            provider.label().to_owned()
        } else {
            unavailable_reason(provider)
        };
        let mut button = el()
            .key(format!("model-picker/tab/{}", provider.instance_id))
            .role("button")
            .label(label)
            .checked(selected)
            .size(36.0, 36.0)
            .radius(metrics::RADIUS_MD - 2.0)
            .center()
            .child(picker_mark(provider, 20.0, palette));
        button = if ready {
            interactive(row_feel(button.hover_fill(palette.wash(0.10)))).on_press(
                move |app: &mut App| {
                    app.picker_tab(PickerTab::Provider(instance_id.clone()));
                },
            )
        } else {
            button
                .opacity(0.5)
                .disabled(true)
                .cursor(Cursor::NotAllowed)
        };
        if selected {
            button = button.child(selected_bar());
        }
        column = column.child(button);
    }
    column
}

/// Why a provider offers nothing (`describeUnavailableInstance`).
fn unavailable_reason(provider: &ProviderSummary) -> String {
    let label = provider.label();
    if provider.status == "disabled" {
        return format!("{label}: Disabled in settings.");
    }
    let state = match provider.status.as_str() {
        "error" => "Unavailable.",
        "warning" => "Limited.",
        _ => "Not ready.",
    };
    match provider
        .message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
    {
        Some(message) => format!("{label}: {state} {message}"),
        None => format!("{label}: {state}"),
    }
}

/// One model row (`ModelListRow`): the provider's mark, the name, a check on the one in use, a
/// New badge, and the favourite star that shows on hover.
fn model_row(
    index: usize,
    provider: &ProviderSummary,
    model: &ProviderModel,
    highlighted: bool,
    selected: bool,
    favorite: bool,
    palette: &Palette,
) -> El {
    let key = format!("model/{}/{}", provider.instance_id, model.slug);
    let pick = ModelSelection::new(provider.instance_id.clone(), model.slug.clone());
    let (instance_id, slug) = (provider.instance_id.clone(), model.slug.clone());
    let mut name = row().grow(1.0).min_w(0.0).gap(8.0).center_y().child(
        text(model.name.clone())
            .font(palette.ui(type_::BODY))
            .color(palette.foreground)
            .truncate()
            .shrink(),
    );
    if selected {
        name = name.child(check(14.0, palette.muted));
    }
    if let Some(sub) = &model.sub_provider {
        name = name.child(
            text(sub.clone())
                .font(palette.ui(type_::SMALL))
                .color(fade(palette.muted, 0.7))
                .truncate()
                .shrink(),
        );
    }
    if model.badge.as_deref() == Some("new") {
        name = name.child(
            el().px(2.0)
                .py(1.0)
                .radius(metrics::RADIUS_SM)
                .fill(fade(palette.info, 0.15))
                .border(1.0, fade(palette.info, 0.35))
                .child(
                    text("NEW")
                        .font(palette.ui(rune::tok::TextStyle::new(9.0, 700.0).lh(10.0)))
                        .color(palette.info),
                ),
        );
    }
    let star = interactive(
        el().key(format!("{key}/favorite"))
            .role("button")
            .label(if favorite {
                "Remove from favorites"
            } else {
                "Add to favorites"
            })
            .size(24.0, 24.0)
            .radius(metrics::RADIUS_SM + 2.0)
            .center()
            .hover_fill(palette.wash(0.09))
            .hover_alone()
            .on_press(move |app: &mut App| app.toggle_favorite(&instance_id, &slug))
            .child(if favorite {
                glyph(&icons::STAR_FILLED, 12.0, palette.warning)
            } else {
                // Shown on hover, and on the row the keyboard highlights.
                glyph(&icons::STAR, 12.0, palette.muted)
                    .group_opacity(if highlighted { 1.0 } else { 0.0 }, 1.0)
                    .group_motion(motion::TRANSITION, motion::TRANSITION)
            }),
    );
    let mut item = interactive(row_feel(
        row()
            .key(key)
            .role("option")
            .label(format!("{}, {}", model.name, provider.label()))
            .checked(selected)
            .w_full()
            .min_h(32.0)
            .px(8.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .radius(metrics::RADIUS_SM)
            .hover_group()
            .hover_fill(palette.wash(0.09))
            .on_hover(move |app: &mut App| app.model_picker.highlighted = index)
            .on_press(move |app: &mut App| app.pick_model(pick.clone()))
            .child(picker_mark(provider, 16.0, palette))
            .child(name)
            .child(star),
    ));
    if highlighted {
        item = item.fill(palette.wash(0.09));
    }
    item
}

fn show_more_row(
    index: usize,
    instance_id: &str,
    expanded: bool,
    highlighted: bool,
    palette: &Palette,
) -> El {
    let owner = instance_id.to_owned();
    let mut item = interactive(
        row()
            .key(format!("model-picker/more/{instance_id}"))
            .role("option")
            .label(if expanded { "Show less" } else { "Show more" })
            .expanded(expanded)
            .w_full()
            .min_h(32.0)
            .px(8.0)
            .py(4.0)
            .center_y()
            .radius(metrics::RADIUS_SM)
            .hover_group()
            .hover_fill(palette.wash(0.09))
            .on_hover(move |app: &mut App| app.model_picker.highlighted = index)
            .on_press(move |app: &mut App| app.toggle_legacy(&owner))
            .child(
                text(if expanded { "Show less" } else { "Show more" })
                    .font(palette.ui(type_::BODY))
                    .color(palette.muted)
                    .group_color(palette.foreground),
            ),
    );
    if highlighted {
        item = item.fill(palette.wash(0.09));
    }
    item
}

/// The search field (`ComboboxSearchInput`): a borderless input over a hairline rule.
fn search(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let input = TextInput::new(&app.model_picker.query)
        .placeholder("Search models...")
        .label("Search models")
        .plain()
        .width(None)
        .autofocus()
        .on_edit(|app: &mut App| &mut app.model_picker.query)
        .on_change(|app: &mut App, _: &mut Tx| app.picker_edited())
        .on_submit(|app: &mut App, _: &mut Tx| app.picker_activate())
        .build(&kit);
    col()
        .w_full()
        .px(12.0)
        .pt(10.0)
        .child(
            row()
                .key("model-picker/search")
                .w_full()
                .h(26.0)
                .mb(6.0)
                .gap(4.0)
                .center_y()
                .cursor(Cursor::Text)
                .child(glyph(&icons::SEARCH, 16.0, fade(palette.muted, 0.55)))
                .child(el().grow(1.0).min_w(0.0).child(input)),
        )
        .child(el().w_full().h(1.0).fill(fade(palette.border, 0.7)))
}

/// The list pane: the rail (hidden while searching) beside the search field and the rows.
fn content(
    app: &App,
    catalog: &Catalog<'_>,
    tab: &PickerTab,
    rows: &[PickerRow],
    palette: &Palette,
) -> El {
    let searching = !app.model_picker.query.text.trim().is_empty();
    let mut list = col()
        .key("model-picker/list")
        .role("listbox")
        .label("Models")
        .w_full()
        .pl(8.0)
        .pr(1.0)
        .py(6.0)
        .gap(2.0);
    for (index, entry) in rows.iter().enumerate() {
        let highlighted = index == app.model_picker.highlighted;
        let item = match entry {
            PickerRow::Model { instance_id, slug } => {
                let Some((provider, model)) =
                    catalog.resolve(&ModelSelection::new(instance_id.clone(), slug.clone()))
                else {
                    continue;
                };
                model_row(
                    index,
                    provider,
                    model,
                    highlighted,
                    catalog.is_active(instance_id, slug),
                    catalog.is_favorite(instance_id, slug),
                    palette,
                )
            }
            PickerRow::ShowMore {
                instance_id,
                expanded,
            } => show_more_row(index, instance_id, *expanded, highlighted, palette),
        };
        list = list.child(item);
    }
    if rows.is_empty() {
        let empty = if *tab == PickerTab::Favorites && !searching {
            "No favorites yet"
        } else {
            "No models found"
        };
        list = list.child(
            text(empty)
                .key("model-picker/empty")
                .font(palette.ui(type_::BODY))
                .color(palette.muted)
                .align(Align::Center)
                .w_full()
                .padding(8.0),
        );
    }
    let mut column = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(fade(palette.surface_muted, 0.4))
        .child(search(app, palette))
        .child(list.scroll(ScrollSpec::default()).grow(1.0).min_h(0.0));
    let mut pane = row().w(CONTENT_WIDTH).h_full();
    if !searching && catalog.rail().next().is_some() {
        column = column.border_sides([0.0, 0.0, 0.0, 1.0], fade(palette.border, 0.7));
        pane = pane.child(rail(catalog, tab, palette));
    } else {
        column = column.corners([metrics::RADIUS_LG - 1.0, 0.0, 0.0, 0.0]);
    }
    pane.child(column)
}

/// A level row of the effort column (`ColumnRow`): the label, then a check on the selected one or
/// a muted "Default" on the default.
fn level_row(
    key: String,
    label: &str,
    selected: bool,
    is_default: bool,
    change: (String, Value),
    palette: &Palette,
) -> El {
    let (id, value) = change;
    let mut item = interactive(row_feel(
        row()
            .key(key)
            .role("radio")
            .label(label.to_owned())
            .checked(selected)
            .w_full()
            .h(32.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(metrics::RADIUS_SM)
            .hover_fill(palette.wash(0.09))
            .on_press(move |app: &mut App| app.set_model_option(&id, value.clone()))
            .child(
                text(label.to_owned())
                    .font(palette.ui(type_::BODY))
                    .color(palette.foreground)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            ),
    ));
    if selected {
        item = item.child(check(14.0, palette.foreground));
    } else if is_default {
        item = item.child(
            text("Default")
                .font(palette.ui(type_::SMALL))
                .color(fade(palette.muted, 0.7)),
        );
    }
    item
}

/// An option's name over its value (`OptionRowText`).
fn option_text(label: &str, value: &str, palette: &Palette) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label.to_owned())
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .truncate(),
        )
        .child(
            text(value.to_owned())
                .font(palette.ui(type_::BODY))
                .color(palette.foreground)
                .truncate(),
        )
}

/// An option besides reasoning: a switch toggles in place (`OptionSwitchRow`); a select names
/// its choice and opens the rest beside the column (`OptionMenuRow`).
fn option_row(
    descriptor: &ProviderOptionDescriptor,
    selections: Option<&Map<String, Value>>,
    open: bool,
    palette: &Palette,
) -> El {
    let id = descriptor.id().to_owned();
    let value = value_label(descriptor, selections).unwrap_or_default();
    let base = |key: String| {
        interactive(row_feel(
            row()
                .key(key)
                .w_full()
                .min_h(32.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .radius(metrics::RADIUS_SM)
                .hover_fill(palette.wash(0.09)),
        ))
    };
    match descriptor {
        ProviderOptionDescriptor::Boolean(toggle) => {
            let on = descriptor.value(selections) == Some(Value::Bool(true));
            let key = format!("effort/option/{id}");
            let track = small_switch(&format!("{key}/switch"), on, palette);
            base(key)
                .role("switch")
                .label(toggle.label.clone())
                .checked(on)
                .on_press(move |app: &mut App| app.set_model_option(&id, Value::Bool(!on)))
                .child(option_text(&toggle.label, &value, palette))
                .child(track)
        }
        ProviderOptionDescriptor::Select(select) => {
            let mut item = base(format!("effort/option/{id}"))
                .role("button")
                .label(format!("{}: {value}", select.label))
                .expanded(open)
                .on_press(move |app: &mut App| app.toggle_option_menu(&id))
                .child(option_text(&select.label, &value, palette))
                .child(glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted).ml(-4.0));
            if open {
                item = item.fill(palette.wash(0.09));
            }
            item
        }
    }
}

/// The choices of an option row, beside the column (`OptionMenuRow`'s menu).
fn option_menu(
    select: &SelectOption,
    selections: Option<&Map<String, Value>>,
    palette: &Palette,
) -> El {
    let current = ProviderOptionDescriptor::Select(select.clone()).value(selections);
    // `max-w-72` over `min-w-40`: descriptions fill the widest, bare labels size the menu.
    let described = select
        .selectable()
        .any(|choice| choice.description.is_some());
    let panel = col()
        .key("model-picker/option-menu")
        .role("menu")
        .label(select.label.clone())
        .padding(4.0);
    let mut menu = palette
        .popover(if described {
            panel.w(288.0)
        } else {
            panel.min_w(160.0)
        })
        .anchored_fit(
            format!("effort/option/{}", select.id),
            Side::Right,
            Align::Start,
            6.0,
        );
    menu = motion::cut(menu);
    for choice in select.selectable() {
        let chosen = current.as_ref().and_then(Value::as_str) == Some(choice.id.as_str());
        let (id, value) = (select.id.clone(), Value::String(choice.id.clone()));
        let mut words = col().grow(1.0).min_w(0.0).child(
            text(choice.label.clone())
                .font(palette.ui(type_::BODY))
                .color(palette.foreground),
        );
        if let Some(description) = &choice.description {
            words = words.child(
                text(description.clone())
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted)
                    .max_lines(2),
            );
        }
        let mut item = interactive(
            row()
                .key(format!("effort/option/{}/{}", select.id, choice.id))
                .role("menuitemradio")
                .label(choice.label.clone())
                .checked(chosen)
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(4.0)
                .gap(12.0)
                .center_y()
                .radius(metrics::RADIUS_SM)
                .hover_fill(palette.accent)
                .on_press(move |app: &mut App| {
                    app.model_picker.option_menu = None;
                    app.set_model_option(&id, value.clone());
                })
                .child(words),
        );
        if choice.is_default {
            item = item.child(
                text("Default")
                    .font(palette.ui(type_::SMALL))
                    .color(fade(palette.muted, 0.7)),
            );
        }
        item = item.child(if chosen {
            check(14.0, palette.foreground)
        } else {
            el().size(14.0, 14.0)
        });
        if chosen {
            item = item.fill(palette.wash(0.08));
        }
        menu = menu.child(item);
    }
    menu
}

/// The column's heading over its hairline, on the search field's line: the control's name and the
/// model it serves.
fn column_header(heading: &str, model_label: String, palette: &Palette) -> El {
    col()
        .w_full()
        .px(12.0)
        .pt(10.0)
        .child(
            row()
                .w_full()
                .h(26.0)
                .mb(6.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(heading.to_owned())
                        .font(palette.ui(type_::BODY))
                        .color(palette.muted),
                )
                .child(el().grow(1.0))
                .child(
                    text(model_label)
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate()
                        .shrink(),
                ),
        )
        .child(el().w_full().h(1.0).fill(fade(palette.border, 0.7)))
}

/// The reasoning control's rows (`EffortRows`): each selectable level, or On and Off.
fn effort_levels(
    effort: &ProviderOptionDescriptor,
    selections: Option<&Map<String, Value>>,
    palette: &Palette,
) -> Vec<El> {
    let value = effort.value(selections);
    match effort {
        ProviderOptionDescriptor::Select(select) => select
            .selectable()
            .map(|choice| {
                level_row(
                    format!("effort/{}/{}", select.id, choice.id),
                    &choice.label,
                    value.as_ref().and_then(Value::as_str) == Some(choice.id.as_str()),
                    choice.is_default,
                    (select.id.clone(), Value::String(choice.id.clone())),
                    palette,
                )
            })
            .collect(),
        ProviderOptionDescriptor::Boolean(toggle) => [(true, "On"), (false, "Off")]
            .into_iter()
            .map(|(state, label)| {
                level_row(
                    format!("effort/{}/{label}", toggle.id),
                    label,
                    (value == Some(Value::Bool(true))) == state,
                    false,
                    (toggle.id.clone(), Value::Bool(state)),
                    palette,
                )
            })
            .collect(),
    }
}

/// The effort column (`ComposerEffortColumn`): the reasoning levels under their name, every other
/// option below them.
fn effort_column(
    model: Option<(&ProviderSummary, &ProviderModel)>,
    selections: Option<&Map<String, Value>>,
    open_menu: Option<&str>,
    palette: &Palette,
) -> El {
    let controls = model.map(|(_, model)| Controls::of(model));
    let heading = controls.as_ref().map_or("Effort", |controls| {
        controls.effort.map_or(
            if controls.others.is_empty() {
                "Effort"
            } else {
                "Options"
            },
            ProviderOptionDescriptor::label,
        )
    });
    let model_label = model
        .map(|(provider, model)| trigger_name(provider, model))
        .unwrap_or_default();
    let header = column_header(heading, model_label, palette);
    let mut body = col()
        .key("model-picker/effort")
        .role("radiogroup")
        .label(heading.to_owned())
        .w_full()
        .px(8.0)
        .pt(10.0)
        .pb(6.0)
        .gap(2.0);
    let no_levels = || {
        row().h(32.0).px(8.0).center_y().child(
            text("No effort levels")
                .font(palette.ui(type_::BODY))
                .color(palette.muted),
        )
    };
    match controls {
        Some(controls) if controls.effort.is_some() || !controls.others.is_empty() => {
            if let Some(effort) = controls.effort {
                body = body.children(effort_levels(effort, selections, palette));
            }
            if !controls.others.is_empty() {
                let mut others = col().w_full().gap(2.0);
                if controls.effort.is_some() {
                    others = others
                        .mt(4.0)
                        .pt(4.0)
                        .border_sides([1.0, 0.0, 0.0, 0.0], fade(palette.border, 0.7));
                }
                for descriptor in controls.others {
                    others = others.child(option_row(
                        descriptor,
                        selections,
                        open_menu == Some(descriptor.id()),
                        palette,
                    ));
                }
                body = body.child(others);
            }
        }
        _ => body = body.child(no_levels()),
    }
    col()
        .w(EFFORT_WIDTH)
        .h_full()
        .fill(fade(palette.surface_muted, 0.4))
        .border_sides([0.0, 0.0, 0.0, 1.0], fade(palette.border, 0.7))
        .corners([0.0, metrics::RADIUS_LG - 1.0, 0.0, 0.0])
        .child(header)
        .child(body.scroll(ScrollSpec::default()).grow(1.0).min_h(0.0))
}

/// A footer segment (`FOOTER_SEGMENT`): 24 points, muted until checked or hovered.
fn segment(
    key: String,
    label: &str,
    checked: bool,
    first: bool,
    last: bool,
    palette: &Palette,
) -> El {
    let radius = metrics::RADIUS_MD - 2.0;
    let mut item = interactive(
        row()
            .key(key)
            .role("radio")
            .label(label.to_owned())
            .checked(checked)
            .h(24.0)
            .px(8.0)
            .gap(4.0)
            .center()
            .corners([
                if first { radius } else { 0.0 },
                if last { radius } else { 0.0 },
                if last { radius } else { 0.0 },
                if first { radius } else { 0.0 },
            ])
            .hover_group(),
    );
    if checked {
        item = item.fill(fade(palette.input, 0.72));
    }
    item
}

fn segment_text(label: &str, checked: bool, palette: &Palette) -> El {
    let label = text(label.to_owned()).font(palette.ui(type_::SMALL));
    if checked {
        label.color(palette.foreground)
    } else {
        label.color(palette.muted).group_color(palette.foreground)
    }
}

fn segment_track(key: &str, label: &str, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label.to_owned())
        .padding(2.0)
        .radius(metrics::RADIUS_MD)
        .fill(fade(palette.input, 0.4))
}

/// Speed one click away (`SpeedControl`): a model's service tiers, or Standard and Fast.
fn speed_control(
    controls: &Controls<'_>,
    selections: Option<&Map<String, Value>>,
    palette: &Palette,
) -> Option<El> {
    if let Some(tier) = controls.speed {
        let current = ProviderOptionDescriptor::Select(tier.clone()).value(selections);
        let choices: Vec<_> = tier.selectable().collect();
        let mut track = segment_track("model-picker/speed", &tier.label, palette);
        for (index, choice) in choices.iter().enumerate() {
            let checked = current.as_ref().and_then(Value::as_str) == Some(choice.id.as_str());
            let (id, value) = (tier.id.clone(), Value::String(choice.id.clone()));
            let mut item = segment(
                format!("model-picker/speed/{}", choice.id),
                &choice.label,
                checked,
                index == 0,
                index + 1 == choices.len(),
                palette,
            )
            .on_press(move |app: &mut App| app.set_model_option(&id, value.clone()));
            if matches!(choice.label.as_str(), "Fast" | "Ultrafast") {
                item = item.child(glyph(
                    &icons::ZAP_FILLED,
                    12.0,
                    if checked {
                        palette.foreground
                    } else {
                        palette.muted
                    },
                ));
            }
            track = track.child(item.child(segment_text(&choice.label, checked, palette)));
        }
        return Some(track);
    }
    let fast = controls.fast?;
    let on = fast.value(selections) == Some(Value::Bool(true));
    let mut track = segment_track("model-picker/speed", fast.label(), palette);
    for (state, label) in [(false, "Standard"), (true, "Fast")] {
        let checked = on == state;
        let mut item = segment(
            format!("model-picker/speed/{}", label.to_lowercase()),
            label,
            checked,
            !state,
            state,
            palette,
        )
        .on_press(move |app: &mut App| app.set_model_option("fastMode", Value::Bool(state)));
        if state {
            item = item.child(glyph(
                &icons::ZAP_FILLED,
                12.0,
                if checked {
                    palette.foreground
                } else {
                    palette.muted
                },
            ));
        }
        track = track.child(item.child(segment_text(label, checked, palette)));
    }
    Some(track)
}

/// Ultracode's toggle (`UltracodeControl`).
fn ultracode_control(
    controls: &Controls<'_>,
    selections: Option<&Map<String, Value>>,
    palette: &Palette,
) -> Option<El> {
    let toggle = controls.ultracode?;
    let on = toggle.value(selections) == Some(Value::Bool(true));
    let item = segment(
        "model-picker/ultracode".to_owned(),
        toggle.label(),
        on,
        true,
        true,
        palette,
    )
    .role("button")
    .on_press(move |app: &mut App| app.set_model_option("ultracode", Value::Bool(!on)))
    .child(glyph(
        &icons::WORKFLOW,
        12.0,
        if on {
            palette.foreground
        } else {
            palette.muted
        },
    ))
    .child(segment_text(toggle.label(), on, palette));
    Some(
        row()
            .padding(2.0)
            .radius(metrics::RADIUS_MD)
            .fill(fade(palette.input, 0.4))
            .child(item),
    )
}

/// The modes a thread can run in under its provider, and the one it really runs in
/// (`resolveCompatibleRuntimeMode`).
#[must_use]
pub fn compatible_modes(
    provider: Option<&ProviderSummary>,
    mode: RuntimeMode,
) -> (Vec<RuntimeMode>, RuntimeMode) {
    let modes: Vec<RuntimeMode> = RuntimeMode::ALL
        .into_iter()
        .filter(|candidate| {
            provider.is_none_or(|provider| provider.supports_runtime_mode(candidate.as_str()))
        })
        .collect();
    let mode = if modes.contains(&mode) {
        mode
    } else {
        modes.first().copied().unwrap_or(mode)
    };
    (modes, mode)
}

/// Permissions as one horizontal toggle, the shown mode named below (`ComposerPermissionsSection`).
pub fn permissions_section(
    app: &App,
    modes: &[RuntimeMode],
    current: RuntimeMode,
    palette: &Palette,
) -> El {
    let shown = app
        .model_picker
        .preview_mode
        .filter(|mode| modes.contains(mode))
        .unwrap_or(current);
    let mut toggle = row()
        .key("permissions/modes")
        .role("radiogroup")
        .label("Permissions")
        .w_full()
        .padding(2.0)
        .radius(metrics::RADIUS_MD)
        .fill(fade(palette.input, 0.4));
    for (index, mode) in modes.iter().copied().enumerate() {
        let checked = mode == current;
        let radius = metrics::RADIUS_MD - 2.0;
        let (first, last) = (index == 0, index + 1 == modes.len());
        let mut item = interactive(
            row()
                .key(format!("mode/{}", mode.as_str()))
                .role("menuitemradio")
                .label(mode.label())
                .checked(checked)
                .grow(1.0)
                .h(24.0)
                .center()
                .corners([
                    if first { radius } else { 0.0 },
                    if last { radius } else { 0.0 },
                    if last { radius } else { 0.0 },
                    if first { radius } else { 0.0 },
                ])
                .on_hover_change(move |app: &mut App, hovered: bool, _: &mut Tx| {
                    if hovered {
                        app.model_picker.preview_mode = Some(mode);
                    } else if app.model_picker.preview_mode == Some(mode) {
                        app.model_picker.preview_mode = None;
                    }
                })
                .on_press(move |app: &mut App| app.pick_permission(mode)),
        );
        item = if checked {
            item.fill(fade(palette.input, 0.72)).child(glyph(
                mode_icon(mode),
                14.0,
                palette.foreground,
            ))
        } else {
            item.hover_fill(palette.accent)
                .hover_group()
                .child(glyph(mode_icon(mode), 14.0, palette.muted).group_color(palette.foreground))
        };
        toggle = toggle.child(item);
    }
    col()
        .key("permissions")
        .w(288.0)
        .px(8.0)
        .py(6.0)
        .gap(6.0)
        .child(
            text("Permissions")
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.muted),
        )
        .child(toggle)
        .child(
            col()
                .gap(2.0)
                .child(
                    text(shown.label())
                        .key("permissions/shown")
                        .font(palette.ui(type_::BODY))
                        .color(if shown == current {
                            palette.foreground
                        } else {
                            palette.muted
                        }),
                )
                .child(
                    text(shown.description())
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .min_h(32.0),
                ),
        )
}

/// The footer (`ComposerPickerFooter`): speed and Ultracode, then the Permissions menu.
fn footer(
    app: &App,
    controls: Option<&Controls<'_>>,
    selections: Option<&Map<String, Value>>,
    modes: (&[RuntimeMode], RuntimeMode),
    palette: &Palette,
) -> El {
    let (_, current) = modes;
    let open = app.model_picker.permissions_open;
    let mut bar = row()
        .key("model-picker/footer")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(fade(palette.surface_muted, 0.4))
        .border_sides([1.0, 0.0, 0.0, 0.0], fade(palette.border, 0.7))
        .corners([0.0, 0.0, metrics::RADIUS_LG - 1.0, metrics::RADIUS_LG - 1.0]);
    if let Some(controls) = controls {
        bar = bar.children(speed_control(controls, selections, palette));
        bar = bar.children(ultracode_control(controls, selections, palette));
    }
    let ink = if open {
        palette.foreground
    } else {
        palette.muted
    };
    let mut trigger = interactive(
        row()
            .key("model-picker/permissions")
            .role("button")
            .label(format!("Permissions: {}", current.label()))
            .expanded(open)
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(metrics::RADIUS_MD - 2.0)
            .hover_fill(palette.wash(0.09))
            .hover_group()
            .on_press(|app: &mut App| app.toggle_permissions_menu())
            .child(glyph(mode_icon(current), 14.0, ink).group_color(palette.foreground))
            .child(
                text(current.label())
                    .font(palette.ui(type_::SMALL))
                    .color(ink)
                    .group_color(palette.foreground),
            )
            .child(glyph(&icons::CHEVRON_UP, 12.0, ink).group_color(palette.foreground)),
    );
    if open {
        trigger = trigger.fill(palette.wash(0.09));
    }
    bar.child(el().grow(1.0)).child(trigger)
}

/// The picker, docked above the model trigger.
pub fn model_picker(app: &App, palette: &Palette) -> El {
    let favorites = favorites(app);
    let catalog = Catalog {
        providers: &app.vm.settings.providers,
        favorites: &favorites,
        active: app.vm.composer.model.as_ref(),
    };
    let tab = app
        .model_picker
        .tab
        .clone()
        .unwrap_or_else(|| catalog.default_tab());
    let rows = catalog.rows(
        &tab,
        &app.model_picker.query.text,
        &app.model_picker.legacy_open,
    );
    let active = catalog.active.and_then(|active| catalog.resolve(active));
    let selections = catalog.active.and_then(|active| active.options.as_ref());
    let controls = active.map(|(_, model)| Controls::of(model));
    let provider = catalog
        .active
        .and_then(|active| catalog.provider(&active.instance_id));
    let (modes, current) = compatible_modes(provider, app.vm.composer.runtime_mode);
    let mut picker = palette
        .popover(
            col()
                .key("model-picker")
                .role("dialog")
                .label("Choose a model")
                .w(CONTENT_WIDTH + EFFORT_WIDTH + 2.0),
        )
        .anchored_fit("composer/model", Side::Top, Align::End, 4.0)
        .modal(true, App::close_overlay)
        .on_key_preview(picker_keys)
        .child(
            row()
                .w_full()
                .h(BODY_HEIGHT)
                .min_h(0.0)
                .shrink()
                .child(content(app, &catalog, &tab, &rows, palette))
                .child(effort_column(
                    active,
                    selections,
                    app.model_picker.option_menu.as_deref(),
                    palette,
                )),
        )
        .child(footer(
            app,
            controls.as_ref(),
            selections,
            (&modes, current),
            palette,
        ));
    if let (Some(open), Some(controls)) =
        (app.model_picker.option_menu.as_deref(), controls.as_ref())
        && let Some(ProviderOptionDescriptor::Select(select)) = controls
            .others
            .iter()
            .find(|other| other.id() == open)
            .copied()
    {
        picker = picker.child(option_menu(select, selections, palette));
    }
    if app.model_picker.permissions_open {
        let menu = palette
            .popover(
                col()
                    .key("model-picker/permissions-menu")
                    .role("menu")
                    .label("Permissions")
                    .padding(4.0),
            )
            .anchored_fit("model-picker/permissions", Side::Top, Align::End, 4.0)
            .child(permissions_section(app, &modes, current, palette));
        picker = picker.child(motion::cut(menu));
    }
    motion::popover_surface(picker, Side::Top, Align::End)
}

/// The permissions chip's menu, above the chip.
pub fn mode_menu(app: &App, palette: &Palette) -> El {
    let providers = &app.vm.settings.providers;
    let provider = app.vm.composer.model.as_ref().and_then(|model| {
        providers
            .iter()
            .find(|provider| provider.instance_id == model.instance_id)
    });
    let (modes, current) = compatible_modes(provider, app.vm.composer.runtime_mode);
    let menu = palette
        .popover(
            col()
                .key("mode-menu")
                .role("menu")
                .label("Permissions")
                .padding(4.0),
        )
        .anchored_fit("composer/mode", Side::Top, Align::Start, 4.0)
        .modal(true, App::close_overlay)
        .child(permissions_section(app, &modes, current, palette));
    motion::cut(menu)
}

/// The registry agent an `acpRegistry` instance runs, when T3 Code carries its brand: the
/// stem of its registry icon (`…/antigravity.svg`), else its name.
fn registry_brand(provider: &ProviderSummary) -> Option<&str> {
    if provider.driver != "acpRegistry" {
        return None;
    }
    let stem = provider.icon_url.as_deref().and_then(|url| {
        let file = url.split(['?', '#']).next()?.rsplit('/').next()?;
        file.strip_suffix(".svg").filter(|stem| !stem.is_empty())
    });
    [stem, Some(provider.label())]
        .into_iter()
        .flatten()
        .find(|agent| crate::provider_icons::brand(agent).is_some())
}

/// A provider's mark in the picker and its trigger (`ProviderInstanceIcon`): a registry agent
/// T3 Code knows wears its own brand, as its registry icon does on the web, not the generic
/// registry glyph: in the registry's muted ink, or a multicolour mark (Antigravity's arch) in
/// its own colours.
fn picker_mark(provider: &ProviderSummary, size: f32, palette: &Palette) -> El {
    match registry_brand(provider) {
        Some(agent) => el()
            .size(size, size)
            .center()
            .child(crate::provider_icons::provider_glyph(
                agent,
                size,
                palette.muted,
            )),
        None => crate::provider_icons::provider_mark(provider, size, palette),
    }
}

/// The trigger's suffix (`describeComposerEffort`): the effort word, the Fast bolt, the
/// Ultracode mark and a context window, muted until the trigger is hovered or open.
fn suffix_tail(suffix: &EffortSuffix, ink: Color, palette: &Palette) -> Option<El> {
    let word = |words: &str, font| {
        text(words.to_owned())
            .font(palette.ui(font))
            .color(ink)
            .group_color(palette.foreground)
            .truncate()
            .max_w(96.0)
    };
    let mut parts = Vec::new();
    parts.extend(
        suffix
            .word
            .as_deref()
            .map(|words| word(words, type_::BODY_MEDIUM)),
    );
    if suffix.speed.is_some() {
        parts.push(glyph(&icons::ZAP_FILLED, 12.0, ink).group_color(palette.foreground));
    }
    if suffix.ultracode {
        parts.push(glyph(&icons::WORKFLOW, 12.0, ink).group_color(palette.foreground));
    }
    parts.extend(
        suffix
            .context_window
            .as_deref()
            .map(|window| word(window, type_::SMALL)),
    );
    (!parts.is_empty()).then(|| row().gap(6.0).center_y().ml(-2.0).children(parts))
}

/// The model trigger (`ProviderModelPicker`'s `ComposerControl`): the provider's mark, the
/// model's short name and its effort suffix; no chrome until hovered or open.
pub fn trigger(app: &App, enabled: bool, palette: &Palette) -> El {
    let open = app.overlay == Overlay::ModelPicker;
    let mut control = model_chip(
        app,
        app.vm.composer.model.as_ref(),
        "composer/model",
        open,
        palette,
    );
    if !enabled {
        return control
            .opacity(0.64)
            .disabled(true)
            .cursor(Cursor::NotAllowed);
    }
    control = interactive(
        control
            .hover_fill(palette.accent)
            .press_fill(palette.accent),
    )
    .on_press(|app: &mut App| app.toggle_overlay(Overlay::ModelPicker));
    if open {
        control = control.fill(palette.accent);
    }
    control
}

/// The trigger's face for `active` (a side chat's model too): the provider's mark, the model's
/// short name and its effort suffix, keyed `key`; `open` while its picker shows.
pub fn model_chip(
    app: &App,
    active: Option<&ModelSelection>,
    key: &str,
    open: bool,
    palette: &Palette,
) -> El {
    let catalog = Catalog {
        providers: &app.vm.settings.providers,
        favorites: &[],
        active,
    };
    let resolved = catalog.active.and_then(|active| catalog.resolve(active));
    let selections = catalog.active.and_then(|active| active.options.as_ref());
    let name = resolved.map_or_else(
        || {
            catalog
                .active
                .map(|active| active.model.clone())
                .filter(|model| !model.is_empty() && model != ANTIGRAVITY_DEFAULT_MODEL)
                .unwrap_or_else(|| "Choose model".to_owned())
        },
        |(provider, model)| trigger_name(provider, model),
    );
    let suffix = resolved
        .map(|(_, model)| EffortSuffix::of(model, selections))
        .unwrap_or_default();
    let detail = suffix.detail();
    let mut control = row()
        .key(key.to_owned())
        .role("button")
        .label(if detail.is_empty() {
            name.clone()
        } else {
            format!("{name}, {detail}")
        })
        .expanded(open)
        .min_w(52.0)
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .hover_group();
    let provider = catalog
        .active
        .and_then(|active| catalog.provider(&active.instance_id));
    if let Some(provider) = provider {
        control = control.child(picker_mark(provider, 16.0, palette));
    } else {
        // With no provider yet, a dashed mark holds its slot so "Choose model" reads as a control.
        control = control.child(glyph(&icons::CIRCLE_DASHED, 16.0, palette.muted));
    }
    control = control.child(
        text(name)
            .font(palette.ui(type_::BODY_MEDIUM))
            .color(if open {
                palette.foreground
            } else {
                fade(palette.foreground, 0.8)
            })
            .group_color(palette.foreground)
            .truncate()
            .shrink()
            .max_w(224.0),
    );
    let suffix_ink = if open {
        palette.foreground
    } else {
        palette.muted
    };
    control.children(suffix_tail(&suffix, suffix_ink, palette))
}

/// The starred models, once the settings arrived.
fn favorites(app: &App) -> Vec<ModelFavorite> {
    app.store.read(|state| {
        state
            .settings()
            .and_then(|settings| settings.favorites.clone())
            .unwrap_or_default()
    })
}

fn picker_keys(app: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    match event.key {
        Key::Down => app.picker_move(1),
        Key::Up => app.picker_move(-1),
        Key::Enter => app.picker_activate(),
        Key::Escape
            if app.model_picker.permissions_open || app.model_picker.option_menu.is_some() =>
        {
            app.model_picker.permissions_open = false;
            app.model_picker.option_menu = None;
        }
        _ => return false,
    }
    true
}

impl App {
    fn picker_catalog_rows(&self) -> (Vec<PickerRow>, PickerTab) {
        let favorites = favorites(self);
        let catalog = Catalog {
            providers: &self.vm.settings.providers,
            favorites: &favorites,
            active: self.vm.composer.model.as_ref(),
        };
        let tab = self
            .model_picker
            .tab
            .clone()
            .unwrap_or_else(|| catalog.default_tab());
        let rows = catalog.rows(
            &tab,
            &self.model_picker.query.text,
            &self.model_picker.legacy_open,
        );
        (rows, tab)
    }

    /// The picker opened: an empty search on the tab the selection belongs to, the model in use
    /// highlighted, and its older models shown when it is one.
    pub(crate) fn model_picker_opened(&mut self) {
        let favorites = favorites(self);
        let catalog = Catalog {
            providers: &self.vm.settings.providers,
            favorites: &favorites,
            active: self.vm.composer.model.as_ref(),
        };
        let tab = catalog.default_tab();
        let mut legacy_open = HashSet::new();
        if let Some(active) = catalog.active
            && catalog.resolve(active).is_some_and(|(_, model)| {
                model.is_legacy && !catalog.is_favorite(&active.instance_id, &model.slug)
            })
        {
            legacy_open.insert(active.instance_id.clone());
        }
        let rows = catalog.rows(&tab, "", &legacy_open);
        let highlighted = rows
            .iter()
            .position(|row| matches!(row, PickerRow::Model { instance_id, slug } if catalog.is_active(instance_id, slug)))
            .unwrap_or(0);
        self.model_picker = ModelPickerState {
            tab: Some(tab),
            highlighted,
            legacy_open,
            ..ModelPickerState::default()
        };
        if self.store.read(|state| state.settings().is_none()) {
            self.send(UiCommand::LoadSettings);
        }
    }

    /// The search changed: the first row is highlighted again.
    pub fn picker_edited(&mut self) {
        self.model_picker.highlighted = 0;
    }

    /// Shows a rail entry's models; the search clears.
    pub fn picker_tab(&mut self, tab: PickerTab) {
        self.model_picker.query.clear();
        self.model_picker.tab = Some(tab);
        self.model_picker.highlighted = 0;
        self.model_picker.option_menu = None;
        self.model_picker.permissions_open = false;
    }

    /// Moves the highlight by `step`, wrapping.
    pub fn picker_move(&mut self, step: isize) {
        let count = self.picker_catalog_rows().0.len();
        if count == 0 {
            return;
        }
        let count = isize::try_from(count).unwrap_or(1);
        let at = isize::try_from(self.model_picker.highlighted).unwrap_or(0) + step;
        self.model_picker.highlighted = usize::try_from(at.rem_euclid(count)).unwrap_or(0);
    }

    /// Picks the highlighted row, or opens or closes its "Show more".
    pub fn picker_activate(&mut self) {
        let (rows, _) = self.picker_catalog_rows();
        match rows.get(self.model_picker.highlighted).cloned() {
            Some(PickerRow::Model { instance_id, slug }) => {
                self.pick_model(ModelSelection::new(instance_id, slug));
            }
            Some(PickerRow::ShowMore { instance_id, .. }) => self.toggle_legacy(&instance_id),
            None => {}
        }
    }

    /// Shows or hides a provider's older models.
    pub fn toggle_legacy(&mut self, instance_id: &str) {
        if !self.model_picker.legacy_open.remove(instance_id) {
            self.model_picker.legacy_open.insert(instance_id.to_owned());
        }
    }

    /// Picks the model the open thread's next message runs on. Picking the model in use again
    /// keeps its options; another model starts on its defaults (`pickModelSelection`). The
    /// picker stays open on the new model's levels, as the web's docked picker does.
    pub fn pick_model(&mut self, selection: ModelSelection) {
        self.model_picker.option_menu = None;
        self.model_picker.permissions_open = false;
        let picked = match self.vm.composer.model.clone() {
            Some(current) if current.same_model(&selection) => current,
            _ => ModelSelection {
                options: None,
                ..selection
            },
        };
        self.choose_model(picked);
    }

    /// Sets one option of the model in use (`effort`, `thought_level`, `fastMode`, ...): every
    /// option's value is kept, so the next message sends them all.
    pub fn set_model_option(&mut self, id: &str, value: Value) {
        let Some(current) = self.vm.composer.model.clone() else {
            return;
        };
        let options = {
            let catalog = Catalog {
                providers: &self.vm.settings.providers,
                favorites: &[],
                active: Some(&current),
            };
            let Some((_, model)) = catalog.resolve(&current) else {
                return;
            };
            option_selections(&model.options, current.options.as_ref(), Some((id, value)))
        };
        self.choose_model(ModelSelection {
            options: Some(options).filter(|options| !options.is_empty()),
            ..current
        });
    }

    /// Records `selection` for the open thread's next message, or forgets the pick when it is
    /// what the thread already runs on.
    fn choose_model(&mut self, selection: ModelSelection) {
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        let own = self.store.read(|state| {
            state
                .thread_or_archived(&thread_id)
                .and_then(|thread| ModelSelection::from_wire(&thread.model_selection))
        });
        if own.as_ref() == Some(&selection) {
            self.model_choices.remove(&thread_id);
        } else {
            self.model_choices.insert(thread_id, selection);
        }
        self.refresh();
    }

    /// Stars or unstars a model (`server.updateSettings` `favorites`), shown at once.
    pub fn toggle_favorite(&mut self, instance_id: &str, slug: &str) {
        let Some(mut settings) = self.store.read(|state| state.settings().cloned()) else {
            return;
        };
        let mut favorites = settings.favorites.take().unwrap_or_default();
        let before = favorites.len();
        favorites.retain(|favorite| !(favorite.provider == instance_id && favorite.model == slug));
        if favorites.len() == before {
            favorites.push(ModelFavorite {
                provider: instance_id.to_owned(),
                model: slug.to_owned(),
            });
        }
        let mut patch = Map::new();
        patch.insert("favorites".to_owned(), json!(favorites));
        settings.favorites = Some(favorites);
        self.store.update(|state| state.set_settings(settings));
        self.send(UiCommand::SaveSettings {
            patch,
            provider_instance: None,
        });
        self.refresh();
    }

    /// Opens or closes the footer's Permissions menu.
    pub fn toggle_permissions_menu(&mut self) {
        self.model_picker.option_menu = None;
        self.model_picker.preview_mode = None;
        self.model_picker.permissions_open = !self.model_picker.permissions_open;
    }

    /// Opens or closes an option row's choices.
    pub fn toggle_option_menu(&mut self, id: &str) {
        self.model_picker.permissions_open = false;
        self.model_picker.option_menu = if self.model_picker.option_menu.as_deref() == Some(id) {
            None
        } else {
            Some(id.to_owned())
        };
    }

    /// Picks a permission mode: the menu closes, a picker around it stays open.
    pub fn pick_permission(&mut self, mode: RuntimeMode) {
        let overlay = self.overlay;
        self.model_picker.permissions_open = false;
        self.model_picker.preview_mode = None;
        self.set_runtime_mode(mode);
        if overlay == Overlay::ModelPicker {
            self.overlay = overlay;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_registry_agent_t3_knows_wears_its_brand_not_the_registry_glyph() {
        let registry = |id: &str, name: &str, icon: Option<&str>| {
            ProviderSummary::list(&[json!({
                "instanceId": id, "driver": "acpRegistry", "displayName": name,
                "iconUrl": icon, "enabled": true, "installed": true, "status": "ready",
            })])
            .remove(0)
        };
        let antigravity = registry(
            "acpRegistry_antigravity",
            "Agent",
            Some("https://cdn.agentclientprotocol.com/registry/v1/latest/antigravity.svg?v=2"),
        );
        assert_eq!(registry_brand(&antigravity), Some("antigravity"));
        let named = registry("acpRegistry_gemini", "Gemini CLI", None);
        assert_eq!(registry_brand(&named), Some("Gemini CLI"), "by name");
        let unknown = registry(
            "acpRegistry_foo",
            "Foo Agent",
            Some("https://x.test/foo.svg"),
        );
        assert_eq!(registry_brand(&unknown), None, "the registry glyph stays");
        let all = providers();
        let own = all
            .iter()
            .find(|provider| provider.driver == "antigravity")
            .expect("the Antigravity driver");
        assert_eq!(
            registry_brand(own),
            None,
            "a driver's own mark already is its brand"
        );
    }

    fn providers() -> Vec<ProviderSummary> {
        ProviderSummary::list(&provider_json())
    }

    /// `server.getConfig` providers in TS Nightly's shape.
    fn provider_json() -> Vec<Value> {
        vec![
            json!({
                "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
                "enabled": true, "installed": true, "status": "ready",
                "auth": { "status": "authenticated" },
                "models": [
                    { "slug": "claude-opus-5-5", "name": "Claude Opus 5.5", "isDefault": true,
                      "capabilities": { "optionDescriptors": [
                        { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                            { "id": "low", "label": "Low" },
                            { "id": "medium", "label": "Medium", "isDefault": true },
                            { "id": "high", "label": "High" },
                            { "id": "xhigh", "label": "Extra High" },
                            { "id": "ultrathink", "label": "Ultrathink" }
                        ], "promptInjectedValues": ["ultrathink"] },
                        { "id": "ultracode", "label": "Ultracode", "type": "boolean" },
                        { "id": "fastMode", "label": "Fast Mode", "type": "boolean" }
                      ] } },
                    { "slug": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5" },
                    { "slug": "claude-fable-5-1", "name": "Claude Fable 5.1", "isLegacy": true }
                ]
            }),
            json!({
                "instanceId": "antigravity", "driver": "antigravity", "displayName": "Antigravity",
                "enabled": true, "installed": true, "status": "ready",
                "supportedRuntimeModes": ["approval-required", "full-access"],
                "models": [
                    { "slug": "gemini-4-neon", "name": "Gemini 4 Neon",
                      "capabilities": { "optionDescriptors": [{
                        "id": "thought_level", "label": "Thinking Level", "type": "select",
                        "options": [
                            { "id": "low", "label": "Low" }, { "id": "high", "label": "High" },
                            { "id": "xhigh", "label": "Extra" }
                        ], "currentValue": "high", "role": "reasoning" }] } },
                    { "slug": "antigravity-default", "name": "Default" }
                ]
            }),
            json!({
                "instanceId": "acpRegistry_devin", "driver": "acpRegistry", "displayName": "Devin",
                "iconUrl": "https://cdn.agentclientprotocol.com/registry/v1/latest/devin.svg",
                "enabled": true, "installed": true, "status": "ready",
                "models": [
                    { "slug": "swe-2-1-medium", "name": "SWE-2.1",
                      "capabilities": { "optionDescriptors": [
                        { "id": "mode", "label": "Session Mode", "type": "select", "options": [
                            { "id": "accept-edits", "label": "Code", "description": "Write and edit code" },
                            { "id": "plan", "label": "Plan", "description": "Plan changes before implementing" },
                            { "id": "bypass", "label": "Bypass Permissions", "description": "Auto-approve all tool calls unless your organization's policy requires approval" }
                        ], "currentValue": "accept-edits", "role": "mode" },
                        { "id": "speed", "label": "Speed", "type": "select", "options": [
                            { "id": "standard", "label": "Standard" }, { "id": "ultrafast", "label": "Ultrafast" }
                        ], "currentValue": "standard" }
                      ] } }
                ]
            }),
            json!({
                "instanceId": "codex", "driver": "codex", "displayName": "Codex",
                "enabled": true, "installed": false, "status": "error", "message": "Codex CLI not found.",
                "models": [{ "slug": "gpt-6-astra", "name": "GPT-6 Astra" }]
            }),
        ]
    }

    fn slugs(rows: &[PickerRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                PickerRow::Model { slug, .. } => slug.clone(),
                PickerRow::ShowMore { expanded, .. } => format!("<more {expanded}>"),
            })
            .collect()
    }

    #[test]
    fn a_provider_tab_lists_favorites_first_and_older_models_behind_show_more() {
        let providers = providers();
        let favorites = [ModelFavorite {
            provider: "claudeAgent".into(),
            model: "claude-sonnet-5-5".into(),
        }];
        let catalog = Catalog {
            providers: &providers,
            favorites: &favorites,
            active: None,
        };
        let tab = PickerTab::Provider("claudeAgent".into());
        assert_eq!(
            slugs(&catalog.rows(&tab, "", &HashSet::new())),
            ["claude-sonnet-5-5", "claude-opus-5-5", "<more false>"]
        );
        let open: HashSet<String> = ["claudeAgent".to_owned()].into();
        assert_eq!(
            slugs(&catalog.rows(&tab, "", &open)),
            [
                "claude-sonnet-5-5",
                "claude-opus-5-5",
                "claude-fable-5-1",
                "<more true>"
            ]
        );
        assert_eq!(
            slugs(&catalog.rows(&PickerTab::Favorites, "", &open)),
            ["claude-sonnet-5-5"]
        );
        assert_eq!(
            catalog.default_tab(),
            PickerTab::Favorites,
            "a pickable favorite opens Favorites"
        );
        assert!(
            catalog.rows(&PickerTab::Provider("antigravity".into()), "", &open)
                .iter()
                .all(|row| !matches!(row, PickerRow::Model { slug, .. } if slug == ANTIGRAVITY_DEFAULT_MODEL)),
            "Antigravity's default stand-in is never listed"
        );
    }

    #[test]
    fn search_ranks_names_ids_and_providers_across_every_ready_provider() {
        let providers = providers();
        let catalog = Catalog {
            providers: &providers,
            favorites: &[],
            active: None,
        };
        let any = PickerTab::Provider("claudeAgent".into());
        let none = HashSet::new();
        assert_eq!(
            slugs(&catalog.rows(&any, "opus", &none)),
            ["claude-opus-5-5"]
        );
        assert_eq!(slugs(&catalog.rows(&any, "neon", &none)), ["gemini-4-neon"]);
        assert_eq!(
            slugs(&catalog.rows(&any, "devin", &none)),
            ["swe-2-1-medium"],
            "by provider name"
        );
        assert_eq!(
            slugs(&catalog.rows(&any, "swe-2-1", &none)),
            ["swe-2-1-medium"],
            "by model id"
        );
        assert_eq!(
            slugs(&catalog.rows(&any, "claude 5.5", &none)),
            ["claude-opus-5-5", "claude-sonnet-5-5"],
            "every word must match; the older model only shows behind Show more elsewhere"
        );
        assert!(
            catalog.rows(&any, "astra", &none).is_empty(),
            "a provider in error offers nothing"
        );
        assert!(catalog.rows(&any, "zzzz", &none).is_empty());
    }

    #[test]
    fn the_model_in_use_stays_listed_while_its_provider_is_not_ready() {
        let providers = providers();
        let active = ModelSelection::new("codex", "gpt-6-astra");
        let catalog = Catalog {
            providers: &providers,
            favorites: &[],
            active: Some(&active),
        };
        assert_eq!(
            slugs(&catalog.rows(&PickerTab::Provider("codex".into()), "", &HashSet::new())),
            ["gpt-6-astra"]
        );
        assert_eq!(catalog.default_tab(), PickerTab::Provider("codex".into()));
    }

    #[test]
    fn short_names_drop_the_family_their_mark_already_says() {
        assert_eq!(
            short_name("Claude Opus 5.5", "claudeAgent").as_deref(),
            Some("Opus 5.5")
        );
        assert_eq!(
            short_name("Gemini 4 Neon", "antigravity").as_deref(),
            Some("4 Neon")
        );
        assert_eq!(
            short_name("GPT-6 Astra", "codex").as_deref(),
            Some("6 Astra")
        );
        assert_eq!(short_name("SWE-2.1", "acpRegistry"), None);
        assert_eq!(
            short_name("Claude Opus 5.5", "opencode").as_deref(),
            Some("Opus 5.5"),
            "Opus names a model"
        );
        assert_eq!(
            short_name("Gemini 3.8 Flash", "opencode"),
            None,
            "a variant alone needs its family"
        );
        assert_eq!(
            short_name("Anthropic: Claude Sonnet 5.5", "opencode").as_deref(),
            Some("Sonnet 5.5")
        );
    }

    #[test]
    fn the_trigger_suffix_names_effort_speed_and_ultracode() {
        let providers = providers();
        let opus = &providers[0].models[0];
        assert_eq!(EffortSuffix::of(opus, None).word.as_deref(), Some("Medium"));
        let mut picked = Map::new();
        picked.insert("effort".into(), json!("xhigh"));
        picked.insert("fastMode".into(), json!(true));
        picked.insert("ultracode".into(), json!(true));
        let suffix = EffortSuffix::of(opus, Some(&picked));
        assert_eq!(suffix.word.as_deref(), Some("Extra High"));
        assert_eq!(suffix.speed, Some("Fast"));
        assert!(suffix.ultracode);
        assert_eq!(suffix.detail(), "Extra High · Fast · Ultracode");
        let neon = &providers[1].models[0];
        assert_eq!(EffortSuffix::of(neon, None).word.as_deref(), Some("High"));
        let swe = &providers[2].models[0];
        let swe_suffix = EffortSuffix::of(swe, None);
        assert_eq!(swe_suffix.word, None, "a session mode is no effort");
        let controls = Controls::of(swe);
        assert_eq!(
            controls.others.len(),
            2,
            "mode and speed sit under the levels"
        );
        assert!(
            controls.speed.is_none(),
            "only serviceTier joins the footer"
        );
    }

    #[test]
    fn providers_narrow_the_permission_modes() {
        let providers = providers();
        let (modes, mode) = compatible_modes(Some(&providers[1]), RuntimeMode::Auto);
        assert_eq!(
            modes,
            [RuntimeMode::ApprovalRequired, RuntimeMode::FullAccess]
        );
        assert_eq!(
            mode,
            RuntimeMode::ApprovalRequired,
            "an unsupported mode falls to the first"
        );
        assert_eq!(
            compatible_modes(Some(&providers[0]), RuntimeMode::Auto).0,
            RuntimeMode::ALL
        );
    }

    /// The window over a live store: thread `t1` on Claude Opus 5.5, the providers above.
    pub(crate) mod window {
        use rune::{Cursor, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
        use serde_json::{Value, json};
        use t3_client_runtime::StoreHandle;
        use t3_client_runtime::commands::{self, ModelSelection, RuntimeMode};
        use t3_client_runtime::store::ConnectionStatus;
        use t3_client_runtime::wire::{ModelFavorite, ServerSettings, ShellStreamItem};
        use tokio::sync::mpsc;

        use crate::app::{App, Link, Overlay, UiCommand};

        const NOW: i64 = 1_796_649_600_000;

        fn golden(file: &str, schema: &str, name: &str) -> Value {
            let golden = t3_parity_harness::load_golden_json(file);
            golden["schemas"][schema]["samples"]
                .as_array()
                .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
                .map(|sample| sample["output"].clone())
                .expect("a golden sample")
        }

        pub(crate) fn store() -> StoreHandle {
            let mut project = golden(
                "contracts/orchestration_v2.json",
                "OrchestrationProjectShell",
                "sample0",
            );
            project["id"] = json!("p1");
            project["title"] = json!("postplan");
            project["workspaceRoot"] = json!("/w/postplan");
            let mut thread = golden(
                "contracts/orchestration_v2.json",
                "OrchestrationV2ThreadShell",
                "composedA",
            );
            for (key, value) in [
                ("id", json!("t1")),
                ("projectId", json!("p1")),
                ("title", json!("Add expiring draft share links")),
                ("status", json!("idle")),
                (
                    "lineage",
                    json!({ "parentThreadId": null, "rootThreadId": "t1" }),
                ),
                (
                    "modelSelection",
                    json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" }),
                ),
                ("runtimeMode", json!("full-access")),
                ("worktreePath", Value::Null),
                ("settledOverride", Value::Null),
                ("settledAt", Value::Null),
                ("archivedAt", Value::Null),
                ("deletedAt", Value::Null),
            ] {
                thread[key] = value;
            }
            let snapshot = ShellStreamItem::decode(&json!({
                "kind": "snapshot",
                "snapshot": {
                    "schemaVersion": 1, "snapshotSequence": 3, "threads": [thread],
                    "archivedThreads": [], "projects": [project],
                }
            }))
            .expect("a snapshot");
            let mut config = golden("contracts/auth_server.json", "ServerConfig", "minimal");
            config["providers"] = Value::Array(super::provider_json());
            let config: t3_contracts::server::ServerConfig =
                serde_json::from_value(config).expect("a server config");
            let store = StoreHandle::new();
            store.update(|state| {
                state.apply_shell_item(snapshot);
                state.set_config(config);
                state.set_connection(ConnectionStatus::Live);
            });
            store
        }

        pub(crate) fn open(
            store: StoreHandle,
            size: (f32, f32),
            dark: bool,
        ) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
            let (commands, received) = mpsc::unbounded_channel();
            let link = Link {
                commands,
                waker: std::sync::Arc::default(),
                favicons: None,
                attachment_images: None,
            };
            let mut runtime = crate::app()
                .init(move || App::new(store, Some(link), NOW))
                .headless_runtime(size, Env::new(dark, 2.0));
            runtime.frame(0.0);
            runtime.click("thread/t1");
            settle(&mut runtime);
            (runtime, received)
        }

        pub(crate) fn settle(runtime: &mut Runtime<App>) {
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
        }

        fn press(runtime: &mut Runtime<App>, key: Key) {
            runtime.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            runtime.frame(0.016);
        }

        fn drain(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
            std::iter::from_fn(|| commands.try_recv().ok()).collect()
        }

        fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
            runtime
                .presented(key)
                .unwrap_or_else(|| panic!("{key} is on screen"))
                .0
        }

        fn options(runtime: &Runtime<App>) -> Value {
            runtime
                .state
                .vm
                .composer
                .model
                .as_ref()
                .and_then(|model| model.options.clone())
                .map_or(Value::Null, Value::Object)
        }

        #[test]
        fn the_picker_opens_above_its_trigger_and_sets_effort_speed_and_ultracode() {
            let (mut runtime, mut commands) = open(store(), (1440.0, 900.0), true);
            assert!(runtime.presented("model-picker").is_none());
            runtime.click("composer/model");
            settle(&mut runtime);
            let picker = rect(&runtime, "model-picker");
            let trigger = rect(&runtime, "composer/model");
            assert!(
                picker[1] + picker[3] <= trigger[1],
                "{picker:?} sits above {trigger:?}"
            );
            assert!(
                (picker[2] - 554.0).abs() < 1.0,
                "list, rail and effort column: {picker:?}"
            );
            for key in [
                "model-picker/rail",
                "model-picker/tab/favorites",
                "model-picker/tab/claudeAgent",
                "model-picker/tab/antigravity",
                "model-picker/tab/acpRegistry_devin",
                "model-picker/search",
                "model/claudeAgent/claude-opus-5-5",
                "model/claudeAgent/claude-sonnet-5-5",
                "model-picker/more/claudeAgent",
                "effort/effort/xhigh",
                "model-picker/speed/fast",
                "model-picker/ultracode",
                "model-picker/permissions",
            ] {
                assert!(runtime.presented(key).is_some(), "{key} is on screen");
            }
            assert!(
                runtime.presented("effort/effort/ultrathink").is_none(),
                "prompt-only levels stay off"
            );
            assert!(
                runtime.presented("model/codex/gpt-6-astra").is_none(),
                "a provider in error lists nothing"
            );

            runtime.click("effort/effort/xhigh");
            runtime.frame(0.016);
            assert_eq!(options(&runtime), json!({ "effort": "xhigh" }));
            runtime.click("model-picker/speed/fast");
            runtime.frame(0.016);
            runtime.click("model-picker/ultracode");
            runtime.frame(0.016);
            assert_eq!(
                options(&runtime),
                json!({ "effort": "xhigh", "ultracode": true, "fastMode": true })
            );
            assert!(
                runtime.presented("model-picker").is_some(),
                "the docked picker stays open"
            );

            press(&mut runtime, Key::Escape);
            settle(&mut runtime);
            assert!(
                runtime.presented("model-picker").is_none(),
                "Escape closes it"
            );
            drain(&mut commands);
            runtime.state.draft = TextEdit::new("Ship it");
            runtime.click("composer/send");
            runtime.frame(0.016);
            let sent = drain(&mut commands);
            let [
                UiCommand::Send {
                    model: Some(model), ..
                },
            ] = sent.as_slice()
            else {
                panic!("one send with the picked model: {sent:?}");
            };
            let wire = commands::message_dispatch(
                "c",
                "t1",
                "m",
                "Ship it",
                &[],
                Some(model),
                commands::DispatchMode::Auto,
            );
            assert_eq!(
                wire["modelSelection"],
                json!({
                    "instanceId": "claudeAgent", "model": "claude-opus-5-5",
                    "options": [
                        { "id": "effort", "value": "xhigh" },
                        { "id": "ultracode", "value": true },
                        { "id": "fastMode", "value": true }
                    ]
                })
            );
        }

        #[test]
        fn search_and_the_keyboard_pick_across_providers() {
            let (mut runtime, mut commands) = open(store(), (1440.0, 900.0), false);
            runtime.click("composer/model");
            settle(&mut runtime);
            assert_eq!(
                runtime.state.model_picker.highlighted, 0,
                "the model in use is highlighted"
            );
            for glyph in "neon".chars() {
                press(&mut runtime, Key::Text(glyph.to_string()));
            }
            settle(&mut runtime);
            assert_eq!(runtime.state.model_picker.query.text, "neon");
            assert!(
                runtime.presented("model-picker/rail").is_none(),
                "searching hides the rail"
            );
            assert!(
                runtime
                    .presented("model/antigravity/gemini-4-neon")
                    .is_some()
            );
            assert!(
                runtime
                    .presented("model/claudeAgent/claude-opus-5-5")
                    .is_none()
            );
            press(&mut runtime, Key::Enter);
            settle(&mut runtime);
            assert_eq!(
                runtime.state.vm.composer.model,
                Some(ModelSelection::new("antigravity", "gemini-4-neon")),
                "another model starts on its defaults"
            );
            assert!(
                runtime.presented("effort/thought_level/xhigh").is_some(),
                "its own levels show"
            );
            runtime.click("effort/thought_level/xhigh");
            runtime.frame(0.016);
            assert_eq!(options(&runtime), json!({ "thought_level": "xhigh" }));

            assert!(
                runtime.presented("model-picker/rail").is_none(),
                "the search stays after a pick"
            );
            runtime.update(|app, _| {
                app.model_picker.query.clear();
                app.picker_edited();
            });
            settle(&mut runtime);
            runtime.click("model-picker/tab/claudeAgent");
            settle(&mut runtime);
            press(&mut runtime, Key::Down);
            press(&mut runtime, Key::Enter);
            settle(&mut runtime);
            assert_eq!(
                runtime
                    .state
                    .vm
                    .composer
                    .model
                    .as_ref()
                    .map(|model| model.model.as_str()),
                Some("claude-sonnet-5-5")
            );
            runtime.click("model-picker/more/claudeAgent");
            settle(&mut runtime);
            assert!(
                runtime
                    .presented("model/claudeAgent/claude-fable-5-1")
                    .is_some(),
                "Show more"
            );

            runtime.click("model-picker/tab/acpRegistry_devin");
            settle(&mut runtime);
            runtime.click("model/acpRegistry_devin/swe-2-1-medium");
            settle(&mut runtime);
            runtime.click("effort/option/mode");
            settle(&mut runtime);
            assert!(runtime.presented("model-picker/option-menu").is_some());
            runtime.click("effort/option/mode/plan");
            settle(&mut runtime);
            assert!(runtime.presented("model-picker/option-menu").is_none());
            assert_eq!(
                options(&runtime),
                json!({ "mode": "plan", "speed": "standard" })
            );
            assert!(
                drain(&mut commands)
                    .iter()
                    .all(|command| !matches!(command, UiCommand::Send { .. })),
                "picking never sends"
            );
        }

        #[test]
        fn permissions_set_the_runtime_mode_from_the_picker_and_the_chip() {
            let store = store();
            let (mut runtime, mut commands) = open(store.clone(), (1440.0, 900.0), true);
            assert!(
                runtime.presented("composer/mode").is_some(),
                "unknown default: the chip shows"
            );
            store.update(|state| state.set_settings(ServerSettings::default()));
            settle(&mut runtime);
            assert!(
                runtime.presented("composer/mode").is_none(),
                "the default mode hides the chip; the picker's footer holds it"
            );
            runtime.click("composer/model");
            settle(&mut runtime);
            drain(&mut commands);
            runtime.click("model-picker/permissions");
            settle(&mut runtime);
            for mode in RuntimeMode::ALL {
                assert!(
                    runtime
                        .presented(&format!("mode/{}", mode.as_str()))
                        .is_some(),
                    "{mode:?}"
                );
            }
            runtime.click("mode/auto");
            settle(&mut runtime);
            assert_eq!(
                drain(&mut commands),
                [UiCommand::SetRuntimeMode {
                    thread_id: "t1".into(),
                    mode: RuntimeMode::Auto
                }]
            );
            assert!(
                runtime.presented("model-picker").is_some(),
                "the picker stays open"
            );
            assert!(runtime.presented("model-picker/permissions-menu").is_none());

            store.update(|state| {
                state.set_settings(ServerSettings {
                    default_runtime_mode: "approval-required".into(),
                    ..ServerSettings::default()
                });
            });
            runtime.update(|app, _| app.close_overlay());
            settle(&mut runtime);
            runtime.click("composer/mode");
            settle(&mut runtime);
            assert!(runtime.presented("mode-menu").is_some());
            runtime.click("mode/approval-required");
            settle(&mut runtime);
            assert!(
                runtime.presented("mode-menu").is_none(),
                "a pick closes the chip's menu"
            );
        }

        #[test]
        fn stars_save_to_the_server_and_fill_the_favorites_tab() {
            let store = store();
            store.update(|state| state.set_settings(ServerSettings::default()));
            let (mut runtime, mut commands) = open(store.clone(), (1440.0, 900.0), true);
            runtime.click("composer/model");
            settle(&mut runtime);
            drain(&mut commands);
            runtime.click("model/claudeAgent/claude-sonnet-5-5/favorite");
            settle(&mut runtime);
            let favorite = ModelFavorite {
                provider: "claudeAgent".into(),
                model: "claude-sonnet-5-5".into(),
            };
            let sent = drain(&mut commands);
            assert!(
                matches!(sent.as_slice(), [UiCommand::SaveSettings { patch, .. }] if patch["favorites"] == json!([favorite])),
                "{sent:?}"
            );
            assert_eq!(
                store.read(|state| state
                    .settings()
                    .and_then(|settings| settings.favorites.clone())),
                Some(vec![favorite])
            );
            runtime.click("model-picker/tab/favorites");
            settle(&mut runtime);
            assert!(
                runtime
                    .presented("model/claudeAgent/claude-sonnet-5-5")
                    .is_some()
            );
            assert!(
                runtime
                    .presented("model/claudeAgent/claude-opus-5-5")
                    .is_none()
            );
            runtime.update(|app, _| app.close_overlay());
            settle(&mut runtime);
            runtime.click("composer/model");
            settle(&mut runtime);
            assert_eq!(
                runtime.state.model_picker.tab,
                Some(super::PickerTab::Favorites),
                "a pickable favorite opens Favorites"
            );
        }

        #[test]
        fn controls_show_the_pointer_and_a_disabled_send_refuses_it() {
            let (mut runtime, _) = open(store(), (1440.0, 900.0), true);
            let center = |rect: [f32; 4]| (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
            for key in ["composer/model", "composer/attach", "composer/mode"] {
                let (x, y) = center(rect(&runtime, key));
                runtime.pointer_move(x, y);
                runtime.frame(0.016);
                assert_eq!(runtime.cursor(), Cursor::Pointer, "{key}");
            }
            let (x, y) = center(rect(&runtime, "composer/send"));
            runtime.pointer_move(x, y);
            runtime.frame(0.016);
            assert_eq!(runtime.cursor(), Cursor::NotAllowed, "nothing to send yet");
            runtime.click("composer/model");
            settle(&mut runtime);
            for key in [
                "model/claudeAgent/claude-sonnet-5-5",
                "model-picker/tab/antigravity",
                "effort/effort/high",
                "model-picker/permissions",
            ] {
                let (x, y) = center(rect(&runtime, key));
                runtime.pointer_move(x, y);
                runtime.frame(0.016);
                assert_eq!(runtime.cursor(), Cursor::Pointer, "{key}");
            }
            let (x, y) = center(rect(&runtime, "model-picker/tab/codex"));
            runtime.pointer_move(x, y);
            runtime.frame(0.016);
            assert_eq!(runtime.cursor(), Cursor::NotAllowed, "a provider in error");
        }

        #[test]
        fn the_picker_and_its_menus_lay_out_without_spills_or_overlaps() {
            for (size, dark) in [
                ((1440.0, 900.0), true),
                ((1440.0, 900.0), false),
                ((900.0, 640.0), true),
            ] {
                let (mut runtime, _) = open(store(), size, dark);
                runtime.click("composer/model");
                settle(&mut runtime);
                runtime.click("model-picker/permissions");
                settle(&mut runtime);
                // Menus float over the picker, as the web's do: only leaving the window counts.
                let ours = |problem: &String| {
                    [
                        "model-picker",
                        "model/",
                        "effort",
                        "permissions",
                        "mode/",
                        "composer/",
                    ]
                    .iter()
                    .any(|key| problem.starts_with(key))
                        && (problem.contains("leaves the window") || !problem.contains("-menu"))
                };
                let (_, problems) =
                    crate::audit::audit(&runtime, size, &["model-picker", "effort", "permissions"]);
                let ours_now: Vec<&String> =
                    problems.iter().filter(|problem| ours(problem)).collect();
                assert!(ours_now.is_empty(), "{size:?} dark={dark}: {ours_now:#?}");
                runtime.click("model-picker/tab/acpRegistry_devin");
                settle(&mut runtime);
                runtime.click("model/acpRegistry_devin/swe-2-1-medium");
                settle(&mut runtime);
                runtime.click("effort/option/mode");
                settle(&mut runtime);
                assert!(runtime.presented("model-picker/option-menu").is_some());
                let (_, problems) =
                    crate::audit::audit(&runtime, size, &["model-picker", "effort", "permissions"]);
                let ours_now: Vec<&String> =
                    problems.iter().filter(|problem| ours(problem)).collect();
                assert!(
                    ours_now.is_empty(),
                    "{size:?} dark={dark} with the option menu: {ours_now:#?}"
                );
                let picker = rect(&runtime, "model-picker");
                assert!(
                    picker[0] >= 0.0 && picker[0] + picker[2] <= size.0,
                    "{picker:?} inside {size:?}"
                );
                assert!(picker[1] >= 0.0, "{picker:?} below the top edge");
            }
        }

        /// `T3_PICKER_PNG_DIR=<dir> cargo test -p t3-ui-rune picker_pngs -- --ignored` renders the
        /// open picker with Rune's real renderer, light and dark.
        #[test]
        #[ignore = "renders PNGs for review"]
        fn picker_pngs() {
            let dir = std::path::PathBuf::from(
                std::env::var("T3_PICKER_PNG_DIR").expect("T3_PICKER_PNG_DIR"),
            );
            std::fs::create_dir_all(&dir).expect("the output directory");
            for (name, dark, menu, devin) in [
                ("picker-dark", true, false, false),
                ("picker-light", false, false, false),
                ("permissions-dark", true, true, false),
                ("permissions-light", false, true, false),
                ("options-dark", true, false, true),
                ("options-light", false, false, true),
            ] {
                let store = store();
                let png = dir.join(format!("{name}.png"));
                let argv = vec![
                    "--snap".to_owned(),
                    png.display().to_string(),
                    "--size".to_owned(),
                    "1280x820".to_owned(),
                    "--scale".to_owned(),
                    "2".to_owned(),
                    "--theme".to_owned(),
                    if dark { "dark" } else { "light" }.to_owned(),
                    "--settle".to_owned(),
                ];
                crate::app()
                    .init(move || {
                        let mut app = App::new(store, None, NOW);
                        app.select_thread("t1");
                        let mut options = serde_json::Map::new();
                        options.insert("effort".into(), json!("xhigh"));
                        options.insert("fastMode".into(), json!(true));
                        let pick = if devin {
                            ModelSelection::new("acpRegistry_devin", "swe-2-1-medium")
                        } else {
                            ModelSelection {
                                options: Some(options),
                                ..ModelSelection::new("claudeAgent", "claude-opus-5-5")
                            }
                        };
                        app.model_choices.insert("t1".into(), pick);
                        app.refresh();
                        app.open_overlay(Overlay::ModelPicker);
                        app.model_picker.highlighted = usize::from(!devin);
                        app.model_picker.permissions_open = menu;
                        if devin {
                            app.toggle_option_menu("mode");
                        }
                        app
                    })
                    .args(argv)
                    .try_run()
                    .expect("a render");
            }
        }
    }
}
