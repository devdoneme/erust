//! Themes: a folder in `themes/` with templates, sections, translations and
//! assets, and a `theme.json` that says what a shop owner may change. A child
//! theme names a `parent` and holds only the files it changes. Files are read
//! again when they change, so none of this needs a new build of erust.
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Map, Value};
use minijinja::value::Kwargs;
use minijinja::{AutoEscape, Environment, State};

use super::{store::Store, ApiError, ApiResult};

pub const DEFAULT: &str = "default";
const SETTING: &str = "design/theme/name";
/// How long a change to a file may take to show.
const CHECK_EVERY: Duration = Duration::from_secs(1);
const MAX_SECTIONS: usize = 40;
const MAX_ITEMS: usize = 30;

pub struct Theme {
    pub name: String,
    /// This theme first, then its parent and so on.
    chain: Vec<String>,
    /// `title`, `version`, `settings` (groups of fields) and `pages`.
    pub about: Value,
    /// By type: `label`, `settings` and what `data` to load.
    pub sections: BTreeMap<String, Value>,
    locales: Arc<BTreeMap<String, Value>>,
    default_locale: String,
    stamp: String,
    env: Environment<'static>,
}

fn root() -> PathBuf {
    crate::paths().join("themes")
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The theme's folders, nearest first.
fn chain(name: &str) -> Result<Vec<(String, Value)>, String> {
    let mut found: Vec<(String, Value)> = Vec::new();
    let mut next = Some(name.to_string());
    while let Some(name) = next {
        if !is_name(&name) || found.len() == 5 || found.iter().any(|(n, _)| *n == name) {
            return Err(format!("theme {name}: not a valid name, or its parents never end"));
        }
        let manifest = read_json(&root().join(&name).join("theme.json"))?;
        next = manifest["parent"].as_str().map(str::to_string);
        found.push((name, manifest));
    }
    Ok(found)
}

/// Changes whenever a file of the theme or its parents does.
fn stamp(chain: &[String]) -> String {
    fn walk(dir: &Path, sum: &mut (u128, u64)) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, sum);
            } else if let Ok(changed) = entry.metadata().and_then(|m| m.modified()) {
                let nanos = changed.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
                sum.0 = sum.0.max(nanos);
                sum.1 += 1;
            }
        }
    }
    let mut sum = (0, 0);
    chain.iter().for_each(|name| walk(&root().join(name), &mut sum));
    format!("{:x}-{}", sum.0, sum.1)
}

/// A file of the theme, or of the nearest parent that has it.
fn locate(chain: &[String], file: &str) -> Option<PathBuf> {
    // Plain names only: nothing outside the theme can be asked for.
    if !Path::new(file).components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    chain.iter().map(|name| root().join(name).join(file)).find(|path| path.is_file())
}

fn lookup<'a>(tree: &'a Value, key: &str) -> Option<&'a str> {
    key.split('.').try_fold(tree, |at, part| at.get(part)).and_then(Value::as_str)
}

/// `t("cart.title")`, `t("cart.items", count=3)`: in the page's language, else
/// the theme's own, else the key.
fn translate(locales: &BTreeMap<String, Value>, default: &str, lang: &str, key: &str, kwargs: &Kwargs) -> Result<String, minijinja::Error> {
    let text = [lang, default].iter().find_map(|l| lookup(locales.get(*l)?, key));
    let mut text = text.unwrap_or(key).to_string();
    for name in kwargs.args() {
        let value: minijinja::Value = kwargs.get(name)?;
        text = text.replace(&format!("{{{name}}}"), &value.to_string());
    }
    Ok(text)
}

fn load(name: &str) -> Result<Theme, String> {
    let found = chain(name)?;
    let chain: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
    let stamp = stamp(&chain);
    let own = &found[0].1;
    // Parents first, so what is nearer replaces it.
    let (mut settings, mut pages, mut defaults) = (Vec::new(), Map::new(), Map::new());
    let mut locales: BTreeMap<String, Value> = BTreeMap::new();
    let mut sections = BTreeMap::new();
    let mut default_locale = "en".to_string();
    for (name, manifest) in found.iter().rev() {
        settings.extend(manifest["settings"].as_array().cloned().unwrap_or_default());
        pages.extend(manifest["pages"].as_object().cloned().unwrap_or_default());
        defaults.extend(manifest["defaults"].as_object().cloned().unwrap_or_default());
        if let Some(locale) = manifest["default_locale"].as_str() {
            default_locale = locale.into();
        }
        let each = |folder: &str| -> Result<Vec<(String, Value)>, String> {
            let mut files = Vec::new();
            for entry in std::fs::read_dir(root().join(name).join(folder)).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "json") {
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    files.push((stem, read_json(&path)?));
                }
            }
            Ok(files)
        };
        sections.extend(each("sections")?);
        for (lang, texts) in each("locales")? {
            merge(locales.entry(lang).or_insert(json!({})), texts);
        }
    }
    for field in settings.iter_mut().flat_map(|g: &mut Value| g["fields"].as_array_mut().into_iter().flatten()) {
        if let Some(value) = field["id"].as_str().and_then(|id| defaults.get(id)) {
            field["default"] = value.clone();
        }
    }

    let locales = Arc::new(locales);
    let mut env = Environment::new();
    // Everything a template prints is escaped, whatever it is called.
    env.set_auto_escape_callback(|_| AutoEscape::Html);
    // As usual, but nothing for `none`, and links stay readable: the usual one
    // writes each / as &#x2f;.
    env.set_formatter(|out, _, value| {
        if value.is_none() || value.is_undefined() {
            return Ok(());
        }
        let text = value.to_string();
        let text = if value.is_safe() { text } else { super::emails::escape(&text).replace('\'', "&#39;") };
        out.write_str(&text).map_err(minijinja::Error::from)
    });
    let files = chain.clone();
    env.set_loader(move |file| match locate(&files, file) {
        Some(path) => std::fs::read_to_string(path).map(Some)
            .map_err(|e| minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, e.to_string())),
        None => Ok(None),
    });
    let (texts, fallback) = (locales.clone(), default_locale.clone());
    env.add_function("t", move |state: &State, key: String, kwargs: Kwargs| {
        let lang = state.lookup("lang").map(|v| v.to_string()).unwrap_or_default();
        translate(&texts, &fallback, &lang, &key, &kwargs)
    });
    env.add_filter("day", |state: &State, seconds: i64| day(seconds, state.lookup("lang").is_some_and(|l| l.as_str() == Some("vi"))));
    let (theme, version) = (name.to_string(), stamp.clone());
    env.add_function("asset", move |file: String| format!("/theme/{theme}/{file}?v={version}"));
    Ok(Theme {
        name: name.into(),
        about: json!({
            "name": name, "title": own["title"].as_str().unwrap_or(name), "version": own["version"], "parent": own["parent"],
            "settings": settings, "pages": pages,
        }),
        chain, sections, locales, default_locale, stamp, env,
    })
}

/// The UTC day of a time in seconds: 25/12/2026 in Vietnamese, else 2026-12-25.
fn day(seconds: i64, vietnamese: bool) -> String {
    // Days since 1 March of the year 0, in eras of 400 years.
    let z = seconds.div_euclid(86_400) + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    if vietnamese { format!("{day:02}/{month:02}/{year}") } else { format!("{year}-{month:02}-{day:02}") }
}

#[test]
fn days_have_the_right_date() {
    assert_eq!((day(0, false).as_str(), day(1_709_164_800, true).as_str()), ("1970-01-01", "29/02/2024"));
    assert_eq!((day(951_868_799, false).as_str(), day(1_798_156_800, false).as_str()), ("2000-02-29", "2026-12-25"));
}

fn merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                merge(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (into, from) => *into = from,
    }
}

type Cached = HashMap<String, (Instant, Arc<Theme>)>;

fn loaded() -> std::sync::MutexGuard<'static, Cached> {
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// How many themes are kept ready.
pub fn cached() -> usize {
    loaded().len()
}

pub fn flush() {
    loaded().clear();
}

/// The theme, read again when a file changed. A mistake made in one while the
/// shop runs is logged and the last good version stays.
pub fn get(name: &str) -> Result<Arc<Theme>, String> {
    let mut cache = loaded();
    let old = match cache.get(name) {
        Some((checked, theme)) if checked.elapsed() < CHECK_EVERY => return Ok(theme.clone()),
        Some((_, theme)) if theme.stamp == stamp(&theme.chain) => Some((theme.clone(), true)),
        Some((_, theme)) => Some((theme.clone(), false)),
        None => None,
    };
    let theme = match old {
        Some((theme, true)) => theme,
        old => match (load(name), old) {
            (Ok(theme), _) => Arc::new(theme),
            (Err(error), Some((theme, _))) => {
                eprintln!("theme {name}: {error}");
                theme
            }
            (Err(error), None) => return Err(error),
        },
    };
    cache.insert(name.into(), (Instant::now(), theme.clone()));
    Ok(theme)
}

pub fn names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("theme.json").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_name(n))
        .collect();
    names.sort();
    names
}

pub fn exists(name: &str) -> bool {
    is_name(name) && root().join(name).join("theme.json").is_file()
}

/// The store view's theme, else `THEME`, else the default one.
pub fn active(store: &Store) -> String {
    let wanted = [store.config(SETTING).unwrap_or_default().to_string(), larust_support::config_env::env("THEME")];
    wanted.into_iter().find(|name| exists(name)).unwrap_or_else(|| DEFAULT.into())
}

/// The file behind `/theme/{name}/{file}`, from its `assets` folder.
pub fn asset(name: &str, file: &str) -> Option<PathBuf> {
    locate(&get(name).ok()?.chain, &format!("assets/{file}"))
}

// --- what the shop owner chose ---

fn wrong(field: &Value, why: &str) -> ApiError {
    let label = field["label"].as_str().or(field["id"].as_str()).unwrap_or_default();
    ApiError::bad_request(format!("{label}: {why}"))
}

/// A safe address for a link or picture: here, or on the web.
fn is_link(text: &str) -> bool {
    let local = (text.starts_with('/') && !text.starts_with("//") && !text.starts_with("/\\")) || text.starts_with('#');
    let web = ["https://", "http://", "mailto:", "tel:"].iter().any(|s| text.starts_with(s));
    text.len() <= 1000 && (local || web) && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// The value as templates may rely on it. Colours go into a style sheet and
/// links into `href`, so escaping alone would not make them safe.
fn check(field: &Value, value: &Value) -> ApiResult<Value> {
    let text = |max: usize| match value.as_str() {
        Some(text) if text.chars().count() <= max => Ok(json!(text)),
        _ => Err(wrong(field, &format!("a text of at most {max} characters is needed."))),
    };
    match field["type"].as_str().unwrap_or_default() {
        "text" => text(300),
        "textarea" => text(5000),
        "color" => match value.as_str() {
            Some(c) if c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()) => Ok(value.clone()),
            _ => Err(wrong(field, "a colour like #1a2b3c is needed.")),
        },
        "url" | "image" => match value.as_str().map(str::trim) {
            Some("") => Ok(json!("")),
            Some(link) if is_link(link) => Ok(json!(link)),
            _ => Err(wrong(field, "an address starting with / or https:// is needed.")),
        },
        "checkbox" => value.as_bool().map(|v| json!(v)).ok_or_else(|| wrong(field, "yes or no is needed.")),
        "number" | "category" => {
            let (min, max) = (field["min"].as_i64().unwrap_or(0), field["max"].as_i64().unwrap_or(i64::MAX));
            match value.as_i64() {
                Some(v) if (min..=max).contains(&v) => Ok(json!(v)),
                _ => Err(wrong(field, "the number is out of range.")),
            }
        }
        "select" => {
            let known = field["options"].as_array().into_iter().flatten().any(|o| o["value"] == *value);
            if known { Ok(value.clone()) } else { Err(wrong(field, "choose one of the options.")) }
        }
        "list" => {
            let items = value.as_array().filter(|i| i.len() <= MAX_ITEMS);
            let items = items.ok_or_else(|| wrong(field, &format!("at most {MAX_ITEMS} entries are allowed.")))?;
            let fields = field["fields"].as_array().cloned().unwrap_or_default();
            items.iter().map(|item| check_all(&fields, item)).collect::<ApiResult<Vec<_>>>().map(Value::from)
        }
        kind => Err(wrong(field, &format!("the theme uses the unknown type {kind:?}."))),
    }
}

/// Every field, with its default where nothing was chosen.
fn check_all(fields: &[Value], given: &Value) -> ApiResult<Value> {
    let mut all = Map::new();
    for field in fields {
        let id = field["id"].as_str().unwrap_or_default();
        let value = match given.get(id) {
            Some(value) if !value.is_null() => check(field, value)?,
            _ => default_of(field),
        };
        all.insert(id.into(), value);
    }
    Ok(Value::Object(all))
}

fn default_of(field: &Value) -> Value {
    if !field["default"].is_null() {
        if field["type"] == "list" {
            // Entries in theme.json may leave fields out too.
            return check(field, &field["default"]).unwrap_or(json!([]));
        }
        return field["default"].clone();
    }
    match field["type"].as_str().unwrap_or_default() {
        "checkbox" => json!(false),
        "number" | "category" => json!(field["min"].as_i64().unwrap_or(0)),
        "list" => json!([]),
        "color" => json!("#000000"),
        _ => json!(""),
    }
}

impl Theme {
    fn fields(&self) -> Vec<Value> {
        let groups = self.about["settings"].as_array().into_iter().flatten();
        groups.flat_map(|g| g["fields"].as_array().cloned().unwrap_or_default()).collect()
    }

    fn section_fields(&self, kind: &str) -> Option<Vec<Value>> {
        Some(self.sections.get(kind)?["settings"].as_array().cloned().unwrap_or_default())
    }

    /// Complete settings and pages from what was sent; a mistake is refused.
    pub fn checked(&self, given: &Value) -> ApiResult<Value> {
        let settings = check_all(&self.fields(), &given["settings"])?;
        let mut pages = Map::new();
        for (page, about) in self.about["pages"].as_object().into_iter().flatten() {
            let own = given["pages"][page].as_array();
            let list = own.or(about["sections"].as_array()).cloned().unwrap_or_default();
            if list.len() > MAX_SECTIONS {
                return Err(ApiError::bad_request(format!("At most {MAX_SECTIONS} sections fit on a page.")));
            }
            let mut sections = Vec::new();
            for section in list {
                let kind = section["type"].as_str().unwrap_or_default();
                let fields = self.section_fields(kind)
                    .ok_or_else(|| ApiError::bad_request(format!("The theme has no section {kind:?}.")))?;
                sections.push(json!({
                    "type": kind, "enabled": section["enabled"].as_bool().unwrap_or(true),
                    "settings": check_all(&fields, &section["settings"])?,
                }));
            }
            pages.insert(page.clone(), json!(sections));
        }
        Ok(json!({ "settings": settings, "pages": pages }))
    }

    /// What was saved, as far as it still fits: a theme's fields and sections
    /// may have changed since.
    fn usable(&self, saved: &Value) -> Value {
        if let Ok(good) = self.checked(saved) {
            return good;
        }
        let keep = |fields: &[Value], given: &Value| -> Value {
            fields.iter().filter_map(|f| {
                let id = f["id"].as_str()?;
                Some((id.to_string(), check(f, given.get(id)?).ok()?))
            }).collect::<Map<_, _>>().into()
        };
        let mut kept = json!({ "settings": keep(&self.fields(), &saved["settings"]), "pages": {} });
        for (page, list) in saved["pages"].as_object().into_iter().flatten() {
            let sections = list.as_array().into_iter().flatten().filter_map(|s| {
                let fields = self.section_fields(s["type"].as_str()?)?;
                Some(json!({ "type": s["type"], "enabled": s["enabled"], "settings": keep(&fields, &s["settings"]) }))
            });
            kept["pages"][page] = sections.take(MAX_SECTIONS).collect();
        }
        self.checked(&kept).unwrap_or_else(|error| {
            eprintln!("theme {}: {}", self.name, error.1);
            json!({ "settings": {}, "pages": {} })
        })
    }

    /// The published choices, or the draft when there is one and it is asked for.
    pub fn chosen(&self, store: &Store, draft: bool) -> Value {
        let read = |kind: &str| store.config(&key(&self.name, kind)).and_then(|t| serde_json::from_str::<Value>(t).ok());
        let saved = if draft { read("draft").or_else(|| read("settings")) } else { read("settings") };
        self.usable(&saved.unwrap_or_default())
    }

    pub fn has_draft(&self, store: &Store) -> bool {
        store.config(&key(&self.name, "draft")).is_some()
    }

    /// The shop's language: the store view's, when the theme speaks it.
    pub fn language(&self, store: &Store) -> String {
        let wanted = store.config("general/locale/code").and_then(|l| l.get(..2)).unwrap_or_default();
        if self.locales.contains_key(wanted) { wanted.into() } else { self.default_locale.clone() }
    }

    /// A message of the shop's rules, which are written in English.
    pub fn message(&self, lang: &str, text: &str) -> String {
        let known = self.locales.get(lang).and_then(|l| l["errors"].as_object());
        let Some(known) = known else { return text.into() };
        if let Some(found) = known.get(text).and_then(Value::as_str) {
            return found.into();
        }
        // "Product * is not available." matches any one part.
        known.iter().find_map(|(pattern, found)| {
            let (before, after) = pattern.split_once('*')?;
            let part = text.strip_prefix(before)?.strip_suffix(after)?;
            Some(found.as_str()?.replace('*', part))
        })
        .unwrap_or_else(|| text.into())
    }

    pub fn render(&self, file: &str, context: &minijinja::Value) -> Result<String, String> {
        // {:#} names the file and line, for whoever writes the theme.
        self.env.get_template(file).and_then(|t| t.render(context)).map_err(|e| format!("{e:#}"))
    }
}

fn key(theme: &str, kind: &str) -> String {
    format!("theme/{theme}/{kind}")
}

async fn write(path: &str, value: Option<&str>) -> ApiResult<()> {
    let query = match value {
        Some(_) => "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, $1, $2) \
                    ON CONFLICT (scope, scope_id, path) DO UPDATE SET value = excluded.value",
        None => "DELETE FROM core_config_data WHERE scope = 'default' AND scope_id = 0 AND path = $1 AND $2::TEXT IS NULL",
    };
    sqlx::query(query).bind(path).bind(value).execute(pool()?).await?;
    Ok(())
}

pub async fn save_draft(theme: &Theme, given: &Value) -> ApiResult<()> {
    write(&key(&theme.name, "draft"), Some(&theme.checked(given)?.to_string())).await
}

pub async fn drop_draft(theme: &Theme) -> ApiResult<()> {
    write(&key(&theme.name, "draft"), None).await
}

/// Makes the draft what shoppers see, and this the theme they see it in.
pub async fn publish(theme: &Theme, store: &Store) -> ApiResult<()> {
    let chosen = theme.chosen(store, true).to_string();
    write(&key(&theme.name, "settings"), Some(&chosen)).await?;
    write(SETTING, Some(&theme.name)).await?;
    drop_draft(theme).await
}
