//! Port of `components/slide-editor/text/local-fonts.ts`: `localFontOptionsFromUnknown` and
//! `renderLocalFontFaceCss`.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;

use serde::Deserialize;
use serde_json::Value;

use super::js;

/// JS `\s`.
pub const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
/// JS `.` (no line terminators).
pub const JS_DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Weight {
    Num(f64),
    Str(String),
}

impl Weight {
    fn css(&self) -> String {
        match self {
            Self::Num(n) => js::num_to_string(*n),
            Self::Str(s) => s.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontFace {
    pub source_url: String,
    pub style: String,
    pub weight: Weight,
}

/// `LocalFontOption`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontOption {
    pub family: String,
    pub source_url: String,
    #[serde(default)]
    pub italic_source_url: Option<String>,
    #[serde(default)]
    pub faces: Option<Vec<FontFace>>,
    #[serde(default)]
    pub aliases: Option<Vec<String>>,
}

static LOCAL_FONT_OPTIONS: LazyLock<Vec<FontOption>> = LazyLock::new(|| {
    let mut v: Vec<FontOption> =
        serde_json::from_str(include_str!("assets/local-fonts.json")).expect("local-fonts.json");
    // APPLICATION_FONT_OPTIONS
    v.push(FontOption {
        family: "Syne".into(),
        source_url: "/vendor/fonts/sans_serif/syne/Syne[wght].ttf".into(),
        italic_source_url: None,
        faces: None,
        aliases: None,
    });
    v
});

fn family_key(family: &str) -> String {
    js::trim(family).to_lowercase()
}

/// `localFontOptionForFamily`.
#[must_use]
pub fn local_font_option_for_family(family: &str) -> Option<&'static FontOption> {
    let mut key = family_key(family);
    if key == "inter variable" {
        key = "inter".into();
    }
    // Map semantics: the last option with a key wins.
    LOCAL_FONT_OPTIONS
        .iter()
        .rev()
        .find(|o| family_key(&o.family) == key)
}

static IMPORTANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"{JS_SPACE}*!important{JS_SPACE}*$")).expect("regex"));
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r#"^(?:'({JS_DOT}*)'|"({JS_DOT}*)")$"#)).expect("regex"));
static FONT_FAMILY_CSS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"font-family{JS_SPACE}*:{JS_SPACE}*([^;{{}}]+)")).expect("regex")
});
static FONT_ASSET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\.(?:eot|otf|ttf|woff2?)(?:[?#]{JS_DOT}*)?$")).expect("regex")
});
static WGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*wght[^\]]*\]").expect("regex"));
static WEIGHT_STR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[0-9]{{1,4}}(?:{JS_SPACE}+[0-9]{{1,4}})?$")).expect("regex")
});
static ALIAS_WEIGHT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{JS_SPACE}+(?:thin|extra[-_ ]?light|light|regular|medium|semi[-_ ]?bold|bold|extra[-_ ]?bold|black)(?:{JS_SPACE}+italic)?$"
    ))
    .expect("regex")
});
static ALIAS_ITALIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"{JS_SPACE}+italic$")).expect("regex"));
static FIELD_SEP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"[-_]|{JS_SPACE}")).expect("regex"));

/// Replace the first match of an ASCII-only, lowercase pattern case-insensitively (JS `/i`).
fn replace_ci(re: &Regex, s: &str, with: &str) -> String {
    let lower = s.to_ascii_lowercase();
    match re.find(&lower) {
        Some(m) => format!("{}{with}{}", &s[..m.start()], &s[m.end()..]),
        None => s.to_owned(),
    }
}

fn is_match_ci(re: &Regex, s: &str) -> bool {
    re.is_match(&s.to_ascii_lowercase())
}

fn strip_quotes(s: &str) -> String {
    match QUOTED.captures(s) {
        Some(c) => c
            .get(1)
            .or_else(|| c.get(2))
            .map_or("", |m| m.as_str())
            .to_owned(),
        None => s.to_owned(),
    }
}

/// `normalizeFontFamily`.
fn normalize_font_family(value: &str) -> String {
    let s = replace_ci(&IMPORTANT, js::trim(value), "");
    js::trim(&strip_quotes(&s)).to_owned()
}

/// `fontWeightFromFileName`.
#[must_use]
pub fn font_weight_from_file_name(name: &str) -> f64 {
    let l = name.to_ascii_lowercase();
    let has = |p: &str| Regex::new(p).expect("regex").is_match(&l);
    if l.contains("black") {
        900.0
    } else if has(r"extra[-_ ]?bold") {
        800.0
    } else if has(r"semi[-_ ]?bold") {
        600.0
    } else if l.contains("bold") {
        700.0
    } else if l.contains("medium") {
        500.0
    } else if has(r"extra[-_ ]?light") {
        200.0
    } else if l.contains("light") {
        300.0
    } else if l.contains("thin") {
        100.0
    } else {
        400.0
    }
}

fn is_font_asset_url(v: &str) -> bool {
    v.to_ascii_lowercase().starts_with("data:font/") || is_match_ci(&FONT_ASSET, v)
}

fn font_weight_from_source(family: &str, source: &str) -> Weight {
    if is_match_ci(&WGHT, source) {
        return Weight::Str("100 900".into());
    }
    Weight::Num(font_weight_from_file_name(&format!("{family} {source}")))
}

fn read_font_weight(v: Option<&Value>) -> Option<Weight> {
    match v {
        Some(Value::Number(n)) => {
            let f = n.as_f64().filter(|f| f.is_finite())?;
            Some(Weight::Num(js::min(1000.0, js::max(1.0, js::round(f)))))
        }
        Some(Value::String(s)) => {
            let n = js::trim(s);
            WEIGHT_STR.is_match(n).then(|| Weight::Str(n.to_owned()))
        }
        _ => None,
    }
}

fn read_font_style(v: Option<&Value>) -> Option<&'static str> {
    let Some(Value::String(s)) = v else {
        return None;
    };
    match js::trim(s).to_lowercase().as_str() {
        "italic" | "oblique" => Some("italic"),
        "normal" => Some("normal"),
        _ => None,
    }
}

fn font_family_aliases(family: &str) -> Vec<String> {
    let a = replace_ci(&ALIAS_WEIGHT, family, "");
    let a = replace_ci(&ALIAS_ITALIC, &a, "");
    let a = js::trim(&a);
    if !a.is_empty() && family_key(a) != family_key(family) {
        vec![a.to_owned()]
    } else {
        Vec::new()
    }
}

fn addable_font_map_key(field: Option<&str>) -> bool {
    field.is_some_and(|f| {
        ![
            "css", "font_css", "fonts", "url", "src", "href", "source", "data",
        ]
        .contains(&f.to_lowercase().as_str())
    })
}

fn is_font_family_field(field: Option<&str>) -> bool {
    field.is_some_and(|f| {
        ["family", "fontfamily", "fontname"]
            .contains(&FIELD_SEP.replace_all(f, "").to_lowercase().as_str())
    })
}

#[derive(Default)]
struct Collector {
    options: Vec<(String, FontOption)>,
}

impl Collector {
    fn add(&mut self, option: FontOption, prefer_source: bool) {
        let key = family_key(&option.family);
        if key.is_empty() {
            return;
        }
        if let Some(slot) = self.options.iter_mut().find(|(k, _)| *k == key) {
            if prefer_source {
                slot.1 = option;
            }
            return;
        }
        self.options.push((key, option));
    }

    fn add_source_font(
        &mut self,
        family: Option<&Value>,
        source: Option<&Value>,
        weight: Option<&Value>,
        style: Option<&Value>,
    ) {
        let (Some(Value::String(family)), Some(Value::String(source))) = (family, source) else {
            return;
        };
        let family = normalize_font_family(family);
        let source = js::trim(source).to_owned();
        if family.is_empty() || !is_font_asset_url(&source) {
            return;
        }
        if let Some(catalog) = local_font_option_for_family(&family)
            && source.starts_with("/vendor/fonts/")
        {
            self.add(catalog.clone(), true);
            return;
        }
        let weight =
            read_font_weight(weight).unwrap_or_else(|| font_weight_from_source(&family, &source));
        let style = read_font_style(style).unwrap_or_else(|| {
            if format!("{family} {source}")
                .to_ascii_lowercase()
                .contains("italic")
            {
                "italic"
            } else {
                "normal"
            }
        });
        let aliases = font_family_aliases(&family);
        self.add(
            FontOption {
                family: family.clone(),
                source_url: source.clone(),
                italic_source_url: None,
                faces: Some(vec![FontFace {
                    source_url: source,
                    style: style.to_owned(),
                    weight,
                }]),
                aliases: Some(aliases),
            },
            true,
        );
    }

    fn add_family(&mut self, family: Option<&str>) {
        let Some(family) = family else { return };
        for candidate in family.split(',') {
            let c = normalize_font_family(candidate);
            if c.is_empty() {
                continue;
            }
            if let Some(o) = local_font_option_for_family(&c) {
                self.add(o.clone(), false);
            }
        }
    }

    fn visit(&mut self, entry: Option<&Value>, fallback: Option<&str>) {
        match entry {
            Some(Value::String(s)) => {
                if let Some(f) = fallback
                    && addable_font_map_key(Some(f))
                {
                    self.add_source_font(Some(&Value::String(f.to_owned())), entry, None, None);
                }
                if is_font_family_field(fallback) {
                    self.add_family(Some(s));
                } else {
                    self.add_family(fallback);
                }
                let lower = s.to_ascii_lowercase();
                let found: Vec<String> = FONT_FAMILY_CSS
                    .captures_iter(&lower)
                    .map(|c| c.get(1).map_or("", |m| &s[m.start()..m.end()]).to_owned())
                    .collect();
                for f in found {
                    self.add_family(Some(js::trim(&f)));
                }
            }
            Some(Value::Array(a)) => {
                for item in a {
                    self.visit(Some(item), fallback);
                }
            }
            Some(Value::Object(record)) => {
                let declared_family = [
                    "family",
                    "name",
                    "font_name",
                    "fontFamily",
                    "font_family",
                    "font-family",
                ]
                .iter()
                .fold(None, |acc, k| super::util::nn(acc, record.get(*k)));
                let declared_source = ["url", "src", "href", "source", "data"]
                    .iter()
                    .fold(None, |acc, k| super::util::nn(acc, record.get(*k)));
                let fallback_value = fallback
                    .filter(|f| addable_font_map_key(Some(f)))
                    .map(|f| Value::String(f.to_owned()));
                let weight = ["weight", "fontWeight", "font_weight"]
                    .iter()
                    .fold(None, |acc, k| super::util::nn(acc, record.get(*k)));
                let style = ["style", "fontStyle", "font_style"]
                    .iter()
                    .fold(None, |acc, k| super::util::nn(acc, record.get(*k)));
                self.add_source_font(
                    super::util::nn(declared_family, fallback_value.as_ref()),
                    declared_source,
                    weight,
                    style,
                );
                if let Some(Value::String(f)) = declared_family {
                    self.add_family(Some(f));
                }
                for (key, nested) in record {
                    if [
                        "family",
                        "name",
                        "font_name",
                        "fontFamily",
                        "font_family",
                        "font-family",
                    ]
                    .contains(&key.as_str())
                    {
                        continue;
                    }
                    if !["css", "font_css", "fonts", "url", "src", "href", "source"]
                        .contains(&key.as_str())
                    {
                        self.add_family(Some(key));
                    }
                    self.visit(Some(nested), Some(key));
                }
            }
            _ => {}
        }
    }
}

/// `localFontOptionsFromUnknown`.
#[must_use]
pub fn local_font_options_from_unknown(value: Option<&Value>) -> Vec<FontOption> {
    let mut c = Collector::default();
    c.visit(value, None);
    c.options.into_iter().map(|(_, o)| o).collect()
}

fn escape_css_string(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // `asset` is lower-cased
fn font_source(url: &str) -> String {
    let asset = url.split(['?', '#']).next().unwrap_or("").to_lowercase();
    let format = if asset.ends_with(".woff2") {
        "woff2"
    } else if asset.ends_with(".woff") {
        "woff"
    } else if asset.ends_with(".otf") {
        "opentype"
    } else if asset.ends_with(".eot") {
        "embedded-opentype"
    } else {
        "truetype"
    };
    format!("url(\"{}\") format(\"{format}\")", escape_css_string(url))
}

/// `renderLocalFontFaceCss`.
#[must_use]
pub fn render_local_font_face_css(option: &FontOption) -> String {
    let mut families: Vec<&str> = vec![&option.family];
    for a in option.aliases.iter().flatten() {
        if !families.contains(&a.as_str()) {
            families.push(a);
        }
    }
    let mut out = String::new();
    if let Some(faces) = option.faces.as_ref().filter(|f| !f.is_empty()) {
        for family in &families {
            for face in faces {
                let _ = write!(
                    out,
                    "@font-face{{font-family:\"{}\";src:{};font-style:{};font-weight:{};font-display:swap}}",
                    escape_css_string(family),
                    font_source(&face.source_url),
                    face.style,
                    face.weight.css()
                );
            }
        }
        return out;
    }
    for family in &families {
        let f = escape_css_string(family);
        let _ = write!(
            out,
            "@font-face{{font-family:\"{f}\";src:{};font-style:normal;font-weight:100 900;font-display:swap}}",
            font_source(&option.source_url)
        );
        if let Some(i) = &option.italic_source_url {
            let _ = write!(
                out,
                "@font-face{{font-family:\"{f}\";src:{};font-style:italic;font-weight:100 900;font-display:swap}}",
                font_source(i)
            );
        }
    }
    out
}
