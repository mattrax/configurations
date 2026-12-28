//! Converts Chromium's policy templates into Chrome definitions for macOS and Android.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use mttx_definitions::{
    AndroidSupport, AppleSupport, Availability, Choice, Definition, DefinitionKind, Setting,
    ValueType, check_definition,
};
use serde::Deserialize;
use serde_json::{Map, Value};

const DOCUMENTATION: &str = "https://chromeenterprise.google/policies/";
const TITLE: &str = "Google Chrome";

#[derive(Deserialize)]
struct Policy {
    caption: Option<String>,
    desc: Option<String>,
    #[serde(default)]
    deprecated: bool,
    default: Option<Value>,
    schema: Option<Value>,
    #[serde(default)]
    items: Vec<Item>,
    #[serde(default)]
    supported_on: Vec<String>,
}

#[derive(Deserialize)]
struct Item {
    caption: Option<String>,
    #[serde(default)]
    value: Value,
}

struct Spec {
    id: &'static str,
    kind: DefinitionKind,
    target: &'static str,
    platforms: &'static [&'static str],
    availability: Availability,
}

pub fn import(policy_definitions: &Path) -> Result<Vec<Definition>, String> {
    let mut drops = 0;
    let policies = load(policy_definitions, &mut drops)?;
    let specs = [
        Spec {
            id: "apps/chrome/android",
            kind: DefinitionKind::AndroidAppConfig,
            target: "com.android.chrome",
            platforms: &["android"],
            availability: Availability {
                android: Some(AndroidSupport {
                    supported: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
        Spec {
            id: "apps/chrome/macos",
            kind: DefinitionKind::ApplePayload,
            target: "com.google.Chrome",
            platforms: &["chrome.mac", "chrome.*"],
            availability: Availability {
                macos: Some(AppleSupport {
                    supported: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    ];
    let mut definitions = Vec::new();
    for spec in &specs {
        definitions.push(definition(spec, &policies, &mut drops));
    }
    eprintln!("chrome: dropped {drops} settings or defaults that don't fit their definition");
    Ok(definitions)
}

fn load(dir: &Path, drops: &mut usize) -> Result<BTreeMap<String, Policy>, String> {
    let mut files = Vec::new();
    collect_files(dir, &mut files)?;
    files.sort();
    let mut policies = BTreeMap::new();
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|error| format!("could not read {}: {error}", file.display()))?;
        let Ok(policy) = serde_norway::from_str::<Policy>(&text) else {
            *drops += 1;
            continue;
        };
        let key = file
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
            .to_owned();
        match policies.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(policy);
            }
            Entry::Occupied(_) => *drops += 1,
        }
    }
    Ok(policies)
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("could not read {}: {error}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|error| format!("could not read {}: {error}", dir.display()))?
            .path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else if is_policy_file(&path) {
            files.push(path);
        }
    }
    Ok(())
}

fn is_policy_file(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    name.ends_with(".yaml") && !name.starts_with('.') && name != "policy_atomic_groups.yaml"
}

fn definition(spec: &Spec, policies: &BTreeMap<String, Policy>, drops: &mut usize) -> Definition {
    let mut settings = Vec::new();
    for (key, policy) in policies {
        if policy.deprecated || !is_open_ended(&policy.supported_on, spec.platforms) {
            continue;
        }
        let Some(setting) = build_setting(key, policy, drops) else {
            continue;
        };
        if let Some(setting) = fitting(spec, setting, drops) {
            settings.push(setting);
        }
    }
    Definition {
        id: spec.id.to_owned(),
        kind: spec.kind,
        target: spec.target.to_owned(),
        title: TITLE.to_owned(),
        description: None,
        documentation: Some(DOCUMENTATION.to_owned()),
        availability: spec.availability.clone(),
        settings,
    }
}

fn is_open_ended(supported_on: &[String], platforms: &[&str]) -> bool {
    supported_on.iter().any(|entry| {
        let Some((platform, range)) = entry.split_once(':') else {
            return false;
        };
        platforms.contains(&platform.trim())
            && range
                .split_once('-')
                .is_some_and(|(_, end)| end.trim().is_empty())
    })
}

fn build_setting(key: &str, policy: &Policy, drops: &mut usize) -> Option<Setting> {
    let title = plain_text(policy.caption.as_deref().unwrap_or_default());
    if title.is_empty() {
        *drops += 1;
        return None;
    }
    let schema = policy.schema.as_ref().unwrap_or(&Value::Null);
    let mut setting = schema_setting(schema, &policy.items, drops);
    setting.key = key.to_owned();
    setting.title = Some(title);
    setting.description = non_empty(plain_text(policy.desc.as_deref().unwrap_or_default()));
    setting.default = policy.default.clone().filter(|value| !value.is_null());
    Some(setting)
}

fn fitting(spec: &Spec, mut setting: Setting, drops: &mut usize) -> Option<Setting> {
    if fits(spec, &setting) {
        return Some(setting);
    }
    *drops += 1;
    setting.default = None;
    fits(spec, &setting).then_some(setting)
}

fn fits(spec: &Spec, setting: &Setting) -> bool {
    let definition = Definition {
        id: spec.id.to_owned(),
        kind: spec.kind,
        target: spec.target.to_owned(),
        title: TITLE.to_owned(),
        description: None,
        documentation: None,
        availability: spec.availability.clone(),
        settings: vec![setting.clone()],
    };
    check_definition(&definition).is_empty()
}

fn schema_setting(schema: &Value, captions: &[Item], drops: &mut usize) -> Setting {
    let Some(object) = schema.as_object() else {
        return blank(ValueType::Any);
    };
    if object.contains_key("$ref") {
        return blank(ValueType::Any);
    }
    match object.get("type").and_then(Value::as_str) {
        Some("boolean") => blank(ValueType::Bool),
        Some("integer") => {
            let mut setting = blank(ValueType::Int);
            setting.min = object.get("minimum").and_then(Value::as_f64);
            setting.max = object.get("maximum").and_then(Value::as_f64);
            setting.values = choices(object, ValueType::Int, captions, drops);
            setting
        }
        Some("string") => {
            let mut setting = blank(ValueType::String);
            setting.values = choices(object, ValueType::String, captions, drops);
            setting
        }
        Some("array") => {
            let mut setting = blank(ValueType::Array);
            let items = match object.get("items") {
                Some(items) => schema_setting(items, captions, drops),
                None => blank(ValueType::Any),
            };
            setting.items = Some(Box::new(items));
            setting
        }
        Some("object") => {
            let mut setting = blank(ValueType::Dict);
            setting.settings = properties(object, drops);
            setting
        }
        _ => blank(ValueType::Any),
    }
}

fn properties(object: &Map<String, Value>, drops: &mut usize) -> Vec<Setting> {
    let required: Vec<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(properties) = object.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    properties
        .iter()
        .map(|(key, schema)| {
            let mut setting = schema_setting(schema, &[], drops);
            setting.key = key.clone();
            setting.description = schema
                .get("description")
                .and_then(Value::as_str)
                .map(plain_text)
                .and_then(non_empty);
            setting.required = required.contains(&key.as_str());
            setting
        })
        .collect()
}

fn choices(
    object: &Map<String, Value>,
    value_type: ValueType,
    captions: &[Item],
    drops: &mut usize,
) -> Vec<Choice> {
    let Some(values) = object.get("enum").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut choices: Vec<Choice> = Vec::new();
    for value in values {
        if !fits_type(value_type, value) || choices.iter().any(|choice| choice.value == *value) {
            *drops += 1;
            continue;
        }
        choices.push(Choice {
            value: value.clone(),
            title: caption_for(captions, value),
        });
    }
    choices
}

fn fits_type(value_type: ValueType, value: &Value) -> bool {
    match value_type {
        ValueType::Int => value.is_i64() || value.is_u64(),
        ValueType::String => value.is_string(),
        _ => false,
    }
}

fn caption_for(captions: &[Item], value: &Value) -> Option<String> {
    captions
        .iter()
        .find(|item| item.value == *value)
        .and_then(|item| item.caption.as_deref())
        .map(plain_text)
        .and_then(non_empty)
}

fn blank(value_type: ValueType) -> Setting {
    Setting {
        key: String::new(),
        value_type,
        title: None,
        description: None,
        required: false,
        default: None,
        min: None,
        max: None,
        min_length: None,
        max_length: None,
        pattern: None,
        values: Vec::new(),
        items: None,
        settings: Vec::new(),
        windows: None,
        availability: Availability::default(),
    }
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// Removes Chromium's template markup (`<ph>`, `<ex>` and `$1` placeholders)
/// and trims each line.
fn plain_text(text: &str) -> String {
    let stripped = strip_markup(text);
    without_arguments(&stripped)
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn strip_markup(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        stripped.push_str(&rest[..start]);
        let Some(length) = rest[start..].find('>') else {
            rest = &rest[start..];
            break;
        };
        let tag = &rest[start + 1..start + length];
        if !is_placeholder_tag(tag) {
            stripped.push_str(&rest[start..=start + length]);
        }
        rest = &rest[start + length + 1..];
    }
    stripped.push_str(rest);
    stripped
}

fn is_placeholder_tag(tag: &str) -> bool {
    let name = tag
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches('/');
    matches!(name, "ph" | "ex")
}

fn without_arguments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' && chars.peek().is_some_and(|next| next.is_ascii_digit()) {
            while chars.peek().is_some_and(|next| next.is_ascii_digit()) {
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}
