//! Port of `templates/v2/theme.py`: derive a presentation theme from
//! generated template layouts (a compact style profile, LLM role selection
//! with a deterministic fallback, and materialisation).

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::single_match_else, clippy::needless_lifetimes, clippy::many_single_char_names)]

use std::collections::BTreeSet;

use presenton_llm::Message;
use serde_json::{Map, Value, json};

use super::llm::{OutputModel, TemplateLlm, generation_structured, prompt, user_text};
use super::pyutil::{dumps_sep, py_round};
use crate::state::AppState;

const MAX_PROFILE_COLORS: usize = 14;
const MAX_PROFILE_PAIRS: usize = 8;
const MAX_PROFILE_FONTS: usize = 5;
const NEAR_COLOR_DISTANCE: f64 = 8.0;
const SLIDE_AREA: f64 = 1280.0 * 720.0;

/// `ProfileColor`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileColor {
    pub id: String,
    pub hex: String,
    pub fill_count: i64,
    pub fill_area: f64,
    pub text_count: i64,
    pub stroke_count: i64,
    pub chart_count: i64,
    pub infographic_count: i64,
    pub slide_count: i64,
    pub lightness: f64,
    pub saturation: f64,
}

/// `ProfileColorPair`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileColorPair {
    pub foreground: String,
    pub background: String,
    pub count: i64,
    pub contrast: f64,
}

/// `ProfileFont`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileFont {
    pub id: String,
    pub family: String,
    pub usage_count: i64,
    pub average_size: Option<f64>,
    pub url: Option<String>,
}

/// `ThemeProfile`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeProfile {
    pub colors: Vec<ProfileColor>,
    pub color_pairs: Vec<ProfileColorPair>,
    pub fonts: Vec<ProfileFont>,
}

impl ThemeProfile {
    /// `model_dump(mode="json", exclude_none=True)` without font URLs (the
    /// prompt profile).
    #[must_use]
    pub fn prompt_dump(&self) -> Value {
        let colors: Vec<Value> = self
            .colors
            .iter()
            .map(|c| {
                json!({
                    "id": c.id, "hex": c.hex, "fill_count": c.fill_count, "fill_area": c.fill_area,
                    "text_count": c.text_count, "stroke_count": c.stroke_count, "chart_count": c.chart_count,
                    "infographic_count": c.infographic_count, "slide_count": c.slide_count,
                    "lightness": c.lightness, "saturation": c.saturation,
                })
            })
            .collect();
        let pairs: Vec<Value> = self
            .color_pairs
            .iter()
            .map(|p| json!({"foreground": p.foreground, "background": p.background, "count": p.count, "contrast": p.contrast}))
            .collect();
        let fonts: Vec<Value> = self
            .fonts
            .iter()
            .map(|f| {
                let mut m = Map::new();
                m.insert("id".into(), json!(f.id));
                m.insert("family".into(), json!(f.family));
                m.insert("usage_count".into(), json!(f.usage_count));
                if let Some(s) = f.average_size {
                    m.insert("average_size".into(), json!(s));
                }
                Value::Object(m)
            })
            .collect();
        json!({"colors": colors, "color_pairs": pairs, "fonts": fonts})
    }
}

/// `ThemeRoleSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeRoleSelection {
    pub primary: String,
    pub background: String,
    pub card: String,
    pub stroke: String,
    pub background_text: String,
    pub primary_text: String,
    pub graph_colors: Vec<String>,
    pub text_font: Option<String>,
}

impl ThemeRoleSelection {
    fn from_dump(v: &Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Self {
            primary: s("primary"),
            background: s("background"),
            card: s("card"),
            stroke: s("stroke"),
            background_text: s("background_text"),
            primary_text: s("primary_text"),
            graph_colors: v["graph_colors"].as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            text_font: v["text_font"].as_str().map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ColorStats {
    hex: String,
    fill_count: i64,
    fill_area: f64,
    text_count: i64,
    stroke_count: i64,
    chart_count: i64,
    infographic_count: i64,
    slides: BTreeSet<usize>,
}

impl ColorStats {
    fn new(hex: &str) -> Self {
        Self { hex: hex.to_owned(), ..Self::default() }
    }

    #[allow(clippy::cast_precision_loss)]
    fn importance(&self) -> f64 {
        self.fill_area * 12.0
            + self.fill_count as f64
            + self.text_count as f64 * 1.5
            + self.stroke_count as f64 * 0.75
            + self.chart_count as f64 * 2.0
            + self.infographic_count as f64 * 2.0
            + self.slides.len() as f64
    }

    fn merge(&mut self, other: &Self) {
        self.fill_count += other.fill_count;
        self.fill_area += other.fill_area;
        self.text_count += other.text_count;
        self.stroke_count += other.stroke_count;
        self.chart_count += other.chart_count;
        self.infographic_count += other.infographic_count;
        self.slides.extend(other.slides.iter().copied());
    }
}

#[derive(Debug, Clone)]
struct FontStats {
    family: String,
    usage_count: i64,
    total_size: f64,
    sized_count: i64,
}

/// An insertion-ordered map (Python `dict`) for the small profile tables.
#[derive(Debug)]
struct Ordered<K, V>(Vec<(K, V)>);

impl<K, V> Default for Ordered<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: PartialEq + Clone, V> Ordered<K, V> {
    fn get(&self, k: &K) -> Option<&V> {
        self.0.iter().find(|(key, _)| key == k).map(|(_, v)| v)
    }

    fn entry(&mut self, k: &K, default: impl FnOnce() -> V) -> &mut V {
        let i = match self.0.iter().position(|(key, _)| key == k) {
            Some(i) => i,
            None => {
                self.0.push((k.clone(), default()));
                self.0.len() - 1
            }
        };
        &mut self.0[i].1
    }
}

struct Collector {
    color_stats: Ordered<String, ColorStats>,
    font_stats: Ordered<String, FontStats>,
    pair_counts: Ordered<(String, String), i64>,
}

/// `build_theme_profile(layouts, available_fonts)`; `layouts` is a
/// `SlideLayouts` dump, `available_fonts` a `{name: url}` object.
#[must_use]
pub fn build_theme_profile(layouts: &Value, available_fonts: &Map<String, Value>) -> ThemeProfile {
    let mut c = Collector { color_stats: Ordered::default(), font_stats: Ordered::default(), pair_counts: Ordered::default() };
    for (slide_index, layout) in layouts["layouts"].as_array().into_iter().flatten().enumerate() {
        let mut slide_fill_candidates: Vec<(String, f64)> = Vec::new();
        let mut unpaired_text_colors: Vec<String> = Vec::new();
        for component in layout["components"].as_array().into_iter().flatten() {
            for element in component["elements"].as_array().into_iter().flatten() {
                collect_element_profile(&mut c, element, slide_index, None, &mut slide_fill_candidates, &mut unpaired_text_colors);
            }
        }
        if !slide_fill_candidates.is_empty() {
            // `max(..., key=(area, fill_count))`: the first maximum wins.
            let key = |item: &(String, f64)| {
                #[allow(clippy::cast_precision_loss)]
                let fills = c.color_stats.get(&item.0).map_or(0, |s| s.fill_count) as f64;
                (item.1, fills)
            };
            let mut best = &slide_fill_candidates[0];
            for item in &slide_fill_candidates[1..] {
                if key(item) > key(best) {
                    best = item;
                }
            }
            let slide_background = best.0.clone();
            for text_color in &unpaired_text_colors {
                if *text_color != slide_background {
                    *c.pair_counts.entry(&(text_color.clone(), slide_background.clone()), || 0) += 1;
                }
            }
        }
    }
    if c.color_stats.0.is_empty() {
        for color in ["#FFFFFF", "#111111", "#2563EB", "#E5E7EB"] {
            c.color_stats.0.push((color.to_owned(), ColorStats::new(color)));
        }
    }

    let (clustered, raw_to_cluster) = cluster_colors(&c.color_stats);
    let mut profile_colors = Vec::new();
    let mut color_id_by_hex: Vec<(String, String)> = Vec::new();
    for (index, stats) in clustered.iter().take(MAX_PROFILE_COLORS).enumerate() {
        let id = format!("c{index}");
        color_id_by_hex.push((stats.hex.clone(), id.clone()));
        let (lightness, saturation) = hls(&stats.hex);
        profile_colors.push(ProfileColor {
            id,
            hex: stats.hex.clone(),
            fill_count: stats.fill_count,
            fill_area: py_round(stats.fill_area, 3),
            text_count: stats.text_count,
            stroke_count: stats.stroke_count,
            chart_count: stats.chart_count,
            infographic_count: stats.infographic_count,
            slide_count: i64::try_from(stats.slides.len()).unwrap_or(0),
            lightness: py_round(lightness, 3),
            saturation: py_round(saturation, 3),
        });
    }
    let id_for = |hex: Option<&String>| hex.and_then(|h| color_id_by_hex.iter().find(|(x, _)| x == h).map(|(_, id)| id.clone()));
    let mut merged: Ordered<(String, String), i64> = Ordered::default();
    for ((fg, bg), count) in &c.pair_counts.0 {
        let fg_id = id_for(raw_to_cluster.iter().find(|(r, _)| r == fg).map(|(_, h)| h));
        let bg_id = id_for(raw_to_cluster.iter().find(|(r, _)| r == bg).map(|(_, h)| h));
        let (Some(fg_id), Some(bg_id)) = (fg_id, bg_id) else { continue };
        if fg_id == bg_id {
            continue;
        }
        *merged.entry(&(fg_id, bg_id), || 0) += count;
    }
    let mut pairs = merged.0;
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let hex_of = |id: &str| profile_colors.iter().find(|c| c.id == id).map(|c| c.hex.clone()).unwrap_or_default();
    let color_pairs = pairs
        .into_iter()
        .take(MAX_PROFILE_PAIRS)
        .map(|((fg, bg), count)| ProfileColorPair {
            contrast: py_round(contrast_ratio(&hex_of(&fg), &hex_of(&bg)), 2),
            foreground: fg,
            background: bg,
            count,
        })
        .collect();
    ThemeProfile { fonts: build_profile_fonts(c.font_stats, available_fonts), colors: profile_colors, color_pairs }
}

fn collect_element_profile(
    c: &mut Collector,
    element: &Value,
    slide_index: usize,
    inherited_background: Option<&str>,
    slide_fill_candidates: &mut Vec<(String, f64)>,
    unpaired_text_colors: &mut Vec<String>,
) {
    let element_type = element["type"].as_str().unwrap_or("");
    let area = normalized_element_area(element);
    let own_fill = color_from_style(&element["fill"]);
    if let Some(fill) = &own_fill {
        record_color(c, fill, "fill", slide_index, area);
        slide_fill_candidates.push((fill.clone(), area));
    }
    let effective_background = own_fill.as_deref().or(inherited_background).map(str::to_owned);
    if let Some(stroke) = color_from_style(&element["stroke"]) {
        record_color(c, &stroke, "stroke", slide_index, 0.0);
    }
    if let Some(icon) = normalize_hex(&element["color"]) {
        record_color(c, &icon, "fill", slide_index, 0.0);
    }
    let mut text_colors = Vec::new();
    if let Some(font) = element.get("font").filter(|f| f.is_object()) {
        if let Some(color) = normalize_hex(&font["color"]) {
            text_colors.push(color);
        }
        record_font(c, font);
    }
    for font in embedded_fonts(element) {
        if let Some(color) = normalize_hex(&font["color"]) {
            text_colors.push(color);
        }
        record_font(c, &font);
    }
    for fill in embedded_fills(element) {
        record_color(c, &fill, "fill", slide_index, 0.0);
    }
    for text_color in text_colors {
        record_color(c, &text_color, "text", slide_index, 0.0);
        match &effective_background {
            Some(bg) if *bg != text_color => *c.pair_counts.entry(&(text_color, bg.clone()), || 0) += 1,
            _ => unpaired_text_colors.push(text_color),
        }
    }
    if let Some(colors) = element["colors"].as_array() {
        let category = if element_type == "infographic" { "infographic" } else { "chart" };
        for v in colors {
            if let Some(color) = normalize_hex(v) {
                record_color(c, &color, category, slide_index, 0.0);
            }
        }
    }
    for (key, category) in [("title_color", "text"), ("legend_color", "text"), ("text_color", "text"), ("axis_color", "stroke"), ("grid_color", "stroke")] {
        if let Some(color) = normalize_hex(&element[key]) {
            record_color(c, &color, category, slide_index, 0.0);
        }
    }
    for child in element_children(element) {
        collect_element_profile(c, child, slide_index, effective_background.as_deref(), slide_fill_candidates, unpaired_text_colors);
    }
}

fn element_children(element: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    for key in ["children", "elements"] {
        if let Some(a) = element[key].as_array() {
            out.extend(a.iter().filter(|c| c.is_object()));
        }
    }
    for key in ["child", "item"] {
        if element[key].is_object() {
            out.push(&element[key]);
        }
    }
    out
}

fn embedded_fonts(element: &Value) -> Vec<Value> {
    fn visit(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(m) => {
                if let Some(f @ Value::Object(_)) = m.get("font") {
                    out.push(f.clone());
                }
                for child in m.values() {
                    visit(child, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|c| visit(c, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for key in ["runs", "items", "columns", "rows"] {
        visit(&element[key], &mut out);
    }
    out
}

fn embedded_fills(element: &Value) -> Vec<String> {
    fn visit(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(c) = m.get("color").and_then(color_from_style) {
                    out.push(c);
                }
                for child in m.values() {
                    visit(child, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|c| visit(c, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for key in ["columns", "rows"] {
        visit(&element[key], &mut out);
    }
    out
}

fn record_color(c: &mut Collector, color: &str, category: &str, slide_index: usize, area: f64) {
    let stats = c.color_stats.entry(&color.to_owned(), || ColorStats::new(color));
    stats.slides.insert(slide_index);
    match category {
        "fill" => {
            stats.fill_count += 1;
            stats.fill_area += area.clamp(0.0, 1.0);
        }
        "text" => stats.text_count += 1,
        "stroke" => stats.stroke_count += 1,
        "chart" => stats.chart_count += 1,
        "infographic" => stats.infographic_count += 1,
        _ => {}
    }
}

fn record_font(c: &mut Collector, font: &Value) {
    let Some(family) = font["family"].as_str() else { return };
    let family = super::pyutil::py_strip(family);
    if family.is_empty() {
        return;
    }
    let key = casefold(family);
    let stats = c.font_stats.entry(&key, || FontStats { family: family.to_owned(), usage_count: 0, total_size: 0.0, sized_count: 0 });
    stats.usage_count += 1;
    if let Some(size) = font["size"].as_f64().filter(|s| *s > 0.0) {
        stats.total_size += size;
        stats.sized_count += 1;
    }
}

fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

fn build_profile_fonts(mut font_stats: Ordered<String, FontStats>, available: &Map<String, Value>) -> Vec<ProfileFont> {
    let mut available_by_name: Ordered<String, (String, String)> = Ordered::default();
    for (name, url) in available {
        let Some(url) = url.as_str() else { continue };
        let (name, url) = (super::pyutil::py_strip(name), super::pyutil::py_strip(url));
        if name.is_empty() || url.is_empty() {
            continue;
        }
        *available_by_name.entry(&casefold(name), || (String::new(), String::new())) = (name.to_owned(), url.to_owned());
    }
    for (key, (name, _)) in &available_by_name.0 {
        font_stats.entry(key, || FontStats { family: name.clone(), usage_count: 0, total_size: 0.0, sized_count: 0 });
    }
    let mut ordered = font_stats.0;
    ordered.sort_by(|a, b| b.1.usage_count.cmp(&a.1.usage_count).then_with(|| casefold(&a.1.family).cmp(&casefold(&b.1.family))));
    ordered
        .into_iter()
        .take(MAX_PROFILE_FONTS)
        .enumerate()
        .map(|(index, (key, stats))| {
            #[allow(clippy::cast_precision_loss)]
            let average_size = (stats.sized_count > 0).then(|| py_round(stats.total_size / stats.sized_count as f64, 1));
            ProfileFont {
                id: format!("f{index}"),
                family: stats.family,
                usage_count: stats.usage_count,
                average_size,
                url: available_by_name.get(&key).map(|(_, u)| u.clone()),
            }
        })
        .collect()
}

fn importance_order(a: &ColorStats, b: &ColorStats) -> std::cmp::Ordering {
    b.importance().total_cmp(&a.importance()).then_with(|| a.hex.cmp(&b.hex))
}

fn cluster_colors(stats: &Ordered<String, ColorStats>) -> (Vec<ColorStats>, Vec<(String, String)>) {
    let mut ordered: Vec<&ColorStats> = stats.0.iter().map(|(_, s)| s).collect();
    ordered.sort_by(|a, b| importance_order(a, b));
    let mut clusters: Vec<ColorStats> = Vec::new();
    let mut raw_to_cluster: Vec<(String, String)> = Vec::new();
    for s in ordered {
        let i = match clusters.iter().position(|c| rgb_distance(&c.hex, &s.hex) <= NEAR_COLOR_DISTANCE) {
            Some(i) => i,
            None => {
                clusters.push(ColorStats::new(&s.hex));
                clusters.len() - 1
            }
        };
        clusters[i].merge(s);
        let cluster_hex = clusters[i].hex.clone();
        match raw_to_cluster.iter_mut().find(|(r, _)| *r == s.hex) {
            Some(entry) => entry.1 = cluster_hex,
            None => raw_to_cluster.push((s.hex.clone(), cluster_hex)),
        }
    }
    clusters.sort_by(importance_order);
    (clusters, raw_to_cluster)
}

/// `generate_template_theme(layouts, available_fonts)`: the theme data dump.
pub async fn generate_template_theme(state: &AppState, layouts: &Value, available_fonts: &Map<String, Value>) -> Value {
    let profile = build_theme_profile(layouts, available_fonts);
    let selection = match select_theme_roles_with_llm(state, &profile).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "[templates.v2.theme] LLM role selection failed; using deterministic roles");
            select_theme_roles_deterministically(&profile)
        }
    };
    materialize_theme(&profile, &selection)
}

/// `select_theme_roles_with_llm`.
pub async fn select_theme_roles_with_llm(state: &AppState, profile: &ThemeProfile) -> Result<ThemeRoleSelection, super::llm::StructuredError> {
    let color_ids: BTreeSet<String> = profile.colors.iter().map(|c| c.id.clone()).collect();
    let font_ids: BTreeSet<String> = profile.fonts.iter().map(|f| f.id.clone()).collect();
    let validate_ids = move |v: &Value| -> Result<(), String> {
        let s = ThemeRoleSelection::from_dump(v);
        let selected: BTreeSet<String> = [&s.primary, &s.background, &s.card, &s.stroke, &s.background_text, &s.primary_text]
            .into_iter()
            .cloned()
            .chain(s.graph_colors.iter().cloned())
            .collect();
        let invalid: Vec<String> = selected.difference(&color_ids).cloned().collect();
        if !invalid.is_empty() {
            let list = invalid.iter().map(|i| crate::llm::utils::py_repr(&Value::String(i.clone()))).collect::<Vec<_>>().join(", ");
            return Err(format!("unknown theme color IDs: [{list}]"));
        }
        if let Some(font) = &s.text_font
            && !font_ids.contains(font)
        {
            return Err(format!("unknown theme font ID: {font}"));
        }
        Ok(())
    };
    let llm = TemplateLlm::resolve(state).await?;
    let payload = generation_structured(
        &llm,
        vec![Message::system(prompt("THEME_ROLE_SYSTEM_PROMPT")), user_text(dumps_sep(&profile.prompt_dump(), true, ",", ":"))],
        "template semantic theme",
        OutputModel::ThemeRoleSelection,
        "TemplateThemeRoleSelection",
        2,
        Some(&validate_ids),
        2000,
    )
    .await?;
    Ok(ThemeRoleSelection::from_dump(&payload))
}

/// `max(items, key=...)`: the first maximal item.
fn first_max<'a, T, K: PartialOrd>(items: &'a [T], key: impl Fn(&T) -> K) -> &'a T {
    let mut best = &items[0];
    let mut best_key = key(best);
    for item in &items[1..] {
        let k = key(item);
        if k > best_key {
            best = item;
            best_key = k;
        }
    }
    best
}

/// `select_theme_roles_deterministically`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn select_theme_roles_deterministically(profile: &ThemeProfile) -> ThemeRoleSelection {
    let colors = &profile.colors;
    let background = first_max(colors, |c| (c.fill_area, c.slide_count as f64, c.fill_count as f64, -c.saturation)).clone();
    let non_background: Vec<ProfileColor> = {
        let v: Vec<ProfileColor> = colors.iter().filter(|c| c.id != background.id).cloned().collect();
        if v.is_empty() { colors.clone() } else { v }
    };
    let primary = first_max(&non_background, |c| ((c.chart_count + c.infographic_count) as f64, c.saturation, c.fill_count as f64, c.slide_count as f64)).clone();
    let card = first_max(&non_background, |c| (c.fill_area, c.fill_count as f64, -c.saturation)).clone();
    let stroke = first_max(&non_background, |c| (c.stroke_count, c.fill_count)).clone();
    let mut graph = non_background.clone();
    graph.sort_by(|a, b| {
        (b.chart_count + b.infographic_count)
            .cmp(&(a.chart_count + a.infographic_count))
            .then_with(|| b.saturation.total_cmp(&a.saturation))
            .then_with(|| b.fill_count.cmp(&a.fill_count))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut graph_colors: Vec<String> = graph.iter().take(10).map(|c| c.id.clone()).collect();
    if graph_colors.is_empty() {
        graph_colors.push(primary.id.clone());
    }
    ThemeRoleSelection {
        background_text: best_text_candidate(colors, &background.hex).id.clone(),
        primary_text: best_text_candidate(colors, &primary.hex).id.clone(),
        primary: primary.id,
        background: background.id,
        card: card.id,
        stroke: stroke.id,
        graph_colors,
        text_font: profile.fonts.first().map(|f| f.id.clone()),
    }
}

/// `materialize_theme`: a `PresentationThemeData` dump.
#[must_use]
pub fn materialize_theme(profile: &ThemeProfile, selection: &ThemeRoleSelection) -> Value {
    let color = |id: &str| profile.colors.iter().find(|c| c.id == id).map(|c| c.hex.clone()).unwrap_or_default();
    let primary = color(&selection.primary);
    let background = color(&selection.background);
    let mut card = color(&selection.card);
    let mut stroke = color(&selection.stroke);
    let background_text = repair_text_color(&color(&selection.background_text), &background, &profile.colors);
    let primary_text = repair_text_color(&color(&selection.primary_text), &primary, &profile.colors);
    if rgb_distance(&card, &background) < 10.0 {
        card = surface_variant(&background, 0.06);
    }
    if rgb_distance(&stroke, &background) < 12.0 {
        stroke = surface_variant(&background, 0.14);
    }
    let graph = complete_graph_colors(&selection.graph_colors.iter().map(|id| color(id)).collect::<Vec<_>>(), &primary);
    let selected_font = selection
        .text_font
        .as_deref()
        .and_then(|id| profile.fonts.iter().find(|f| f.id == id))
        .or_else(|| profile.fonts.first());
    let mut colors = Map::new();
    for (k, v) in [
        ("primary", primary),
        ("background", background),
        ("card", card),
        ("stroke", stroke),
        ("background_text", background_text),
        ("primary_text", primary_text),
    ] {
        colors.insert(k.into(), json!(v));
    }
    for (i, g) in graph.iter().enumerate().take(10) {
        colors.insert(format!("graph_{i}"), json!(g));
    }
    json!({
        "colors": colors,
        "fonts": {"textFont": {
            "name": selected_font.map_or("Inter", |f| f.family.as_str()),
            "url": selected_font.and_then(|f| f.url.clone()).unwrap_or_default(),
        }},
    })
}

/// `template_theme_for_presentation`.
#[must_use]
pub fn template_theme_for_presentation(template_id: &str, template_name: &str, template_description: Option<&str>, theme: Option<&Value>) -> Option<Value> {
    let theme = theme.filter(|t| t.is_object())?;
    Some(json!({
        "name": format!("{template_name} Theme"),
        "description": template_description.filter(|d| !d.is_empty()).unwrap_or("Theme generated from the template"),
        "data": theme,
        "source": "template",
        "template_id": template_id,
    }))
}

/// `contrast_ratio`.
#[must_use]
pub fn contrast_ratio(first: &str, second: &str) -> f64 {
    let (a, b) = (relative_luminance(first), relative_luminance(second));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn best_text_candidate<'a>(colors: &'a [ProfileColor], background: &str) -> &'a ProfileColor {
    let accessible: Vec<ProfileColor> = colors.iter().filter(|c| contrast_ratio(&c.hex, background) >= 4.5).cloned().collect();
    let pool: &[ProfileColor] = if accessible.is_empty() { colors } else { &accessible };
    #[allow(clippy::cast_precision_loss)]
    let best = first_max(pool, |c| (c.text_count as f64, contrast_ratio(&c.hex, background), c.slide_count as f64));
    colors.iter().find(|c| c.id == best.id).unwrap_or(&colors[0])
}

fn repair_text_color(selected: &str, surface: &str, candidates: &[ProfileColor]) -> String {
    if contrast_ratio(selected, surface) >= 4.5 {
        return selected.to_owned();
    }
    let mut observed: Vec<&ProfileColor> = candidates.iter().collect();
    observed.sort_by(|a, b| b.text_count.cmp(&a.text_count).then_with(|| contrast_ratio(&b.hex, surface).total_cmp(&contrast_ratio(&a.hex, surface))));
    if let Some(c) = observed.into_iter().find(|c| contrast_ratio(&c.hex, surface) >= 4.5) {
        return c.hex.clone();
    }
    if contrast_ratio("#FFFFFF", surface) > contrast_ratio("#000000", surface) { "#FFFFFF".into() } else { "#000000".into() }
}

fn complete_graph_colors(selected: &[String], primary: &str) -> Vec<String> {
    let mut colors: Vec<String> = Vec::new();
    for c in selected.iter().map(String::as_str).chain([primary]) {
        if let Some(n) = normalize_hex(&json!(c))
            && !colors.contains(&n)
        {
            colors.push(n);
        }
    }
    let (r, g, b) = rgb(primary);
    let (hue, lightness, saturation) = rgb_to_hls(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    for index in 1..25 {
        let l = (lightness + if index % 2 == 1 { 0.10 } else { -0.08 }).clamp(0.25, 0.78);
        let generated = hex_from_rgb_float(hls_to_rgb(py_mod1(hue + f64::from(index) * 0.137), l, saturation.max(0.45)));
        if !colors.contains(&generated) {
            colors.push(generated);
        }
        if colors.len() == 10 {
            break;
        }
    }
    colors.truncate(10);
    colors
}

fn surface_variant(color: &str, distance: f64) -> String {
    let (r, g, b) = rgb(color);
    let (h, l, s) = rgb_to_hls(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    let target = if l > 0.55 { (l - distance).max(0.0) } else { (l + distance).min(1.0) };
    hex_from_rgb_float(hls_to_rgb(h, target, s))
}

fn normalized_element_area(element: &Value) -> f64 {
    let size = &element["size"];
    match (size["width"].as_f64(), size["height"].as_f64()) {
        (Some(w), Some(h)) => (w * h / SLIDE_AREA).max(0.0),
        _ => 0.0,
    }
}

fn color_from_style(v: &Value) -> Option<String> {
    v.as_object().and_then(|m| normalize_hex(m.get("color").unwrap_or(&Value::Null)))
}

/// `_normalize_hex`.
#[must_use]
pub fn normalize_hex(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    let mut n: String = super::pyutil::py_strip(s).trim_start_matches('#').to_owned();
    if n.chars().count() == 3 {
        n = n.chars().flat_map(|c| [c, c]).collect();
    }
    if n.chars().count() == 8 {
        n = n.chars().take(6).collect();
    }
    if n.len() != 6 || !n.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", n.to_uppercase()))
}

fn rgb(color: &str) -> (u8, u8, u8) {
    let n = normalize_hex(&json!(color)).unwrap_or_else(|| "#000000".into());
    let p = |i: usize| u8::from_str_radix(&n[i..i + 2], 16).unwrap_or(0);
    (p(1), p(3), p(5))
}

fn rgb_distance(a: &str, b: &str) -> f64 {
    let (x, y) = (rgb(a), rgb(b));
    let d = |p: u8, q: u8| (f64::from(p) - f64::from(q)).powi(2);
    (d(x.0, y.0) + d(x.1, y.1) + d(x.2, y.2)).sqrt()
}

fn hls(color: &str) -> (f64, f64) {
    let (r, g, b) = rgb(color);
    let (_, l, s) = rgb_to_hls(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    (l, s)
}

fn relative_luminance(color: &str) -> f64 {
    let (r, g, b) = rgb(color);
    let lin = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hex_from_rgb_float((r, g, b): (f64, f64, f64)) -> String {
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
    format!("#{:02X}{:02X}{:02X}", c(r), c(g), c(b))
}

/// Python `x % 1.0`.
fn py_mod1(x: f64) -> f64 {
    let r = x % 1.0;
    if r < 0.0 { r + 1.0 } else { r }
}

/// `colorsys.rgb_to_hls`.
#[allow(clippy::float_cmp, clippy::many_single_char_names)]
fn rgb_to_hls(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let maxc = r.max(g).max(b);
    let minc = r.min(g).min(b);
    let sumc = maxc + minc;
    let rangec = maxc - minc;
    let l = sumc / 2.0;
    if minc == maxc {
        return (0.0, l, 0.0);
    }
    let s = if l <= 0.5 { rangec / sumc } else { rangec / (2.0 - maxc - minc) };
    let rc = (maxc - r) / rangec;
    let gc = (maxc - g) / rangec;
    let bc = (maxc - b) / rangec;
    let h = if r == maxc {
        bc - gc
    } else if g == maxc {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    (py_mod1(h / 6.0), l, s)
}

/// `colorsys.hls_to_rgb`.
#[allow(clippy::float_cmp)]
fn hls_to_rgb(h: f64, l: f64, s: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (l, l, l);
    }
    let m2 = if l <= 0.5 { l * (1.0 + s) } else { l + s - (l * s) };
    let m1 = 2.0 * l - m2;
    (hv(m1, m2, h + 1.0 / 3.0), hv(m1, m2, h), hv(m1, m2, h - 1.0 / 3.0))
}

fn hv(m1: f64, m2: f64, hue: f64) -> f64 {
    let hue = py_mod1(hue);
    if hue < 1.0 / 6.0 {
        return m1 + (m2 - m1) * hue * 6.0;
    }
    if hue < 0.5 {
        return m2;
    }
    if hue < 2.0 / 3.0 {
        return m1 + (m2 - m1) * (2.0 / 3.0 - hue) * 6.0;
    }
    m1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(normalize_hex(&json!(" fff ")), Some("#FFFFFF".into()));
        assert_eq!(normalize_hex(&json!("#11223344")), Some("#112233".into()));
        assert_eq!(surface_variant("#FFFFFF", 0.06), "#F0F0F0");
        assert!((contrast_ratio("#000000", "#FFFFFF") - 21.0).abs() < 1e-9);
    }

    #[test]
    fn bundled_templates_match_python() {
        let Some(root) = std::env::var_os("TEMPLATES_DIR") else { return };
        let expected: Value = serde_json::from_str(include_str!("../../tests/fixtures/template_v2_theme.json")).expect("fixture");
        for (name, want) in expected.as_object().expect("object") {
            let path = std::path::Path::new(&root).join(name).join("template.json");
            let data: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("template")).expect("json");
            let layouts = crate::template_schema::normalize_slide_layouts(&json!({"layouts": data["layouts"]})).expect("layouts");
            let fonts = want["fonts"].as_object().cloned().unwrap_or_default();
            let profile = build_theme_profile(&layouts, &fonts);
            assert_eq!(dumps_sep(&profile.prompt_dump(), true, ",", ":"), want["prompt"].as_str().expect("prompt"), "{name}");
            let selection = select_theme_roles_deterministically(&profile);
            assert_eq!(selection.primary, want["selection"]["primary"].as_str().expect("p"), "{name}");
            assert_eq!(materialize_theme(&profile, &selection), want["theme"], "{name}");
        }
    }
}
