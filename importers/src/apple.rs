//! Converts Apple's `device-management` repository: profile payloads under `mdm/profiles` and declarations under `declarative/declarations`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mttx_definitions::{
    Allowance, AppleSupport, Availability, Choice, Definition, DefinitionKind, Scope, Setting,
    ValueType, check_definition,
};
use serde_json::{Map, Value};

type Object = Map<String, Value>;

type Strip = fn(&mut Setting) -> bool;

const REPOSITORY: &str = "https://github.com/apple/device-management";
const PLATFORMS: [&str; 6] = ["ios", "ipados", "macos", "tvos", "visionos", "watchos"];
const PAYLOAD_KEYS: [&str; 7] = [
    "PayloadType",
    "PayloadVersion",
    "PayloadIdentifier",
    "PayloadUUID",
    "PayloadDisplayName",
    "PayloadDescription",
    "PayloadOrganization",
];
const DECLARATION_FOLDERS: [&str; 4] = ["configurations", "assets", "activations", "management"];
const WILDCARD: &str = "ANY";
const STRIPS: [(&str, Strip); 4] = [
    ("defaults", strip_default),
    ("patterns", strip_pattern),
    ("values", strip_values),
    ("ranges", strip_range),
];

/// Converts every profile payload and declaration in the checkout.
///
/// Pieces that upstream data can't express as a valid definition are dropped
/// and counted in the summary printed to stderr.
pub fn import(checkout: &Path) -> Result<Vec<Definition>, String> {
    let revision_text =
        std::fs::read_to_string(checkout.join(".mattrax-rev")).map_err(|error| {
            format!(
                "could not read the revision of {}: {error}",
                checkout.display()
            )
        })?;
    let revision = revision_text.trim();

    let mut sources: Vec<(DefinitionKind, PathBuf)> =
        yaml_files(&checkout.join("mdm/profiles"), false)?
            .into_iter()
            .map(|path| (DefinitionKind::ApplePayload, path))
            .collect();
    for folder in DECLARATION_FOLDERS {
        let dir = checkout.join("declarative/declarations").join(folder);
        sources.extend(
            yaml_files(&dir, true)?
                .into_iter()
                .map(|path| (DefinitionKind::AppleDeclaration, path)),
        );
    }

    let mut drops = Drops::default();
    let mut seen = BTreeSet::new();
    let mut definitions = Vec::new();
    for (kind, path) in sources {
        let Some(definition) = convert(&path, checkout, revision, kind, &mut drops)? else {
            continue;
        };
        if seen.insert(definition.id.clone()) {
            definitions.push(definition);
        } else {
            drops.count("duplicate ids");
        }
    }
    definitions.sort_by_key(|definition| definition.id.clone());
    eprintln!("apple: dropped {}", drops.summary());
    Ok(definitions)
}

#[derive(Default)]
struct Drops(BTreeMap<&'static str, usize>);

impl Drops {
    fn count(&mut self, what: &'static str) {
        self.add(what, 1);
    }

    fn add(&mut self, what: &'static str, amount: usize) {
        if amount > 0 {
            *self.0.entry(what).or_default() += amount;
        }
    }

    fn summary(&self) -> String {
        if self.0.is_empty() {
            return "nothing".to_owned();
        }
        self.0
            .iter()
            .map(|(what, count)| format!("{count} {what}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What a setting is checked against: its definition, without its settings.
struct Ctx {
    id: String,
    kind: DefinitionKind,
    target: String,
    availability: Availability,
    platforms: Vec<&'static str>,
    payload_os: Object,
}

impl Ctx {
    fn accepts(&self, setting: &Setting) -> bool {
        check_definition(&Definition {
            id: self.id.clone(),
            kind: self.kind,
            target: self.target.clone(),
            title: "check".to_owned(),
            description: None,
            documentation: None,
            availability: self.availability.clone(),
            settings: vec![probe(setting)],
        })
        .is_empty()
    }
}

/// A setting as checked on its own: array items have no key, so they are
/// checked as the items of an array.
fn probe(setting: &Setting) -> Setting {
    if !setting.key.is_empty() {
        return setting.clone();
    }
    Setting {
        key: "probe".to_owned(),
        value_type: ValueType::Array,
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
        items: Some(Box::new(setting.clone())),
        settings: Vec::new(),
        windows: None,
        availability: Availability::default(),
    }
}

fn yaml_files(dir: &Path, recursive: bool) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("could not read {}: {error}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("could not read {}: {error}", dir.display()))?
            .path();
        if path.is_dir() {
            if recursive {
                files.extend(yaml_files(&path, true)?);
            }
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("yaml") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_yaml(path: &Path, drops: &mut Drops) -> Result<Value, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let (source, recursive) = break_cycles(&source);
    drops.add("recursive references", recursive);
    serde_norway::from_str(&source).map_err(|error| format!("{}: {error}", path.display()))
}

/// Replaces aliases that refer back into the node they are part of. The
/// format can't express such recursion, so those lists are left empty and
/// the setting holding them is dropped.
fn break_cycles(source: &str) -> (String, usize) {
    let lines: Vec<&str> = source.lines().collect();
    let mut anchors: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        let Some(name) = line
            .split_once(": &")
            .and_then(|(_, rest)| rest.split_whitespace().next())
        else {
            continue;
        };
        let level = indentation(line);
        let end = lines[index + 1..]
            .iter()
            .position(|next| {
                let trimmed = next.trim_start();
                !trimmed.is_empty()
                    && (indentation(next) < level
                        || (indentation(next) == level && !trimmed.starts_with('-')))
            })
            .map_or(lines.len(), |offset| index + 1 + offset);
        anchors.insert(name, (index, end));
    }

    let mut replaced = 0;
    let rewritten: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let alias = line.split_once(": *");
            let inside = alias.and_then(|(_, name)| anchors.get(name.trim()));
            match (alias, inside) {
                (Some((prefix, _)), Some(&(start, end))) if start < index && index < end => {
                    replaced += 1;
                    format!("{prefix}: []")
                }
                _ => (*line).to_owned(),
            }
        })
        .collect();
    (rewritten.join("\n"), replaced)
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn convert(
    path: &Path,
    checkout: &Path,
    revision: &str,
    kind: DefinitionKind,
    drops: &mut Drops,
) -> Result<Option<Definition>, String> {
    let root = read_yaml(path, drops)?;
    let Some(root) = root.as_object() else {
        return Ok(None);
    };
    let Some(payload) = root.get("payload").and_then(Value::as_object) else {
        return Ok(None);
    };
    let (folder, type_key) = match kind {
        DefinitionKind::ApplePayload => ("profiles", "payloadtype"),
        _ => ("declarations", "declarationtype"),
    };
    let Some(target) = text(payload, type_key) else {
        return Ok(None);
    };
    let slug = identifier(&target);
    if slug.is_empty() {
        return Ok(None);
    }

    let payload_os = object(payload, "supportedOS");
    let entries = keep_valid(
        kind,
        availability_entries(&PLATFORMS, &payload_os, None),
        drops,
    );
    let ctx = Ctx {
        id: format!("apple/{folder}/{slug}"),
        kind,
        target: target.clone(),
        availability: availability(&entries),
        platforms: entries.iter().map(|(platform, _)| *platform).collect(),
        payload_os,
    };
    let settings = settings_list(list(root, "payloadkeys"), &ctx, drops, true);
    let relative = path.strip_prefix(checkout).unwrap_or(path).display();

    Ok(Some(Definition {
        id: ctx.id,
        kind,
        title: text(root, "title").unwrap_or_else(|| target.clone()),
        target,
        description: text(root, "description"),
        documentation: Some(format!("{REPOSITORY}/blob/{revision}/{relative}")),
        availability: ctx.availability,
        settings,
    }))
}

fn settings_list(nodes: &[Value], ctx: &Ctx, drops: &mut Drops, top: bool) -> Vec<Setting> {
    let mut keys = BTreeSet::new();
    let mut settings = Vec::new();
    for node in nodes {
        let Some(node) = node.as_object() else {
            continue;
        };
        let Some(key) = text(node, "key") else {
            continue;
        };
        if key == WILDCARD || (top && PAYLOAD_KEYS.contains(&key.as_str())) {
            continue;
        }
        if !keys.insert(key.clone()) {
            drops.count("duplicate keys");
            continue;
        }
        match setting_from(&key, node, ctx, drops).and_then(|setting| fit(setting, ctx, drops)) {
            Some(setting) => settings.push(setting),
            None => drops.count("settings"),
        }
    }
    settings
}

fn setting_from(key: &str, node: &Object, ctx: &Ctx, drops: &mut Drops) -> Option<Setting> {
    let value_type = value_type(&text(node, "type")?)?;
    let mut setting = Setting {
        key: key.to_owned(),
        value_type,
        title: text(node, "title"),
        description: text(node, "content"),
        required: text(node, "presence").as_deref() == Some("required"),
        default: node
            .get("default")
            .filter(|value| !value.is_null())
            .cloned(),
        min: range(node, "min"),
        max: range(node, "max"),
        min_length: None,
        max_length: None,
        pattern: text(node, "format"),
        values: choices(list(node, "rangelist")),
        items: None,
        settings: Vec::new(),
        windows: None,
        availability: Availability::default(),
    };

    match value_type {
        ValueType::Array => {
            let [item] = list(node, "subkeys") else {
                return None;
            };
            let item = fit(setting_from("", item.as_object()?, ctx, drops)?, ctx, drops)?;
            setting.items = Some(Box::new(item));
        }
        ValueType::Dict => {
            let subkeys = list(node, "subkeys");
            if !subkeys.iter().any(is_wildcard) {
                setting.settings = settings_list(subkeys, ctx, drops, false);
            }
        }
        _ => {}
    }

    if let Some(os) = node.get("supportedOS").and_then(Value::as_object) {
        let entries = keep_valid(
            ctx.kind,
            availability_entries(&ctx.platforms, &ctx.payload_os, Some(os)),
            drops,
        );
        setting.availability = availability(&entries);
    }
    Some(setting)
}

/// Keeps the setting as written, or without the parts that don't fit its type.
fn fit(mut setting: Setting, ctx: &Ctx, drops: &mut Drops) -> Option<Setting> {
    if ctx.accepts(&setting) {
        return Some(setting);
    }
    for (name, strip) in STRIPS {
        let mut candidate = setting.clone();
        if strip(&mut candidate) && ctx.accepts(&candidate) {
            drops.count(name);
            return Some(candidate);
        }
    }
    let mut stripped = Vec::new();
    for (name, strip) in STRIPS {
        if strip(&mut setting) {
            stripped.push(name);
        }
    }
    if !ctx.accepts(&setting) {
        return None;
    }
    for name in stripped {
        drops.count(name);
    }
    Some(setting)
}

fn strip_default(setting: &mut Setting) -> bool {
    setting.default.take().is_some()
}

fn strip_pattern(setting: &mut Setting) -> bool {
    setting.pattern.take().is_some()
}

fn strip_values(setting: &mut Setting) -> bool {
    !std::mem::take(&mut setting.values).is_empty()
}

fn strip_range(setting: &mut Setting) -> bool {
    let present = setting.min.is_some() || setting.max.is_some();
    setting.min = None;
    setting.max = None;
    present
}

fn keep_valid(
    kind: DefinitionKind,
    entries: Vec<(&'static str, AppleSupport)>,
    drops: &mut Drops,
) -> Vec<(&'static str, AppleSupport)> {
    let mut kept = Vec::new();
    for (platform, support) in entries {
        let definition = Definition {
            id: "apple/check".to_owned(),
            kind,
            target: "check".to_owned(),
            title: "check".to_owned(),
            description: None,
            documentation: None,
            availability: availability(&[(platform, support.clone())]),
            settings: Vec::new(),
        };
        if check_definition(&definition).is_empty() {
            kept.push((platform, support));
        } else {
            drops.count("availability entries");
        }
    }
    kept
}

/// Support per platform. Each platform's entry is the payload's entry, with the
/// key's own entry layered over it.
fn availability_entries(
    platforms: &[&'static str],
    payload: &Object,
    key: Option<&Object>,
) -> Vec<(&'static str, AppleSupport)> {
    platforms
        .iter()
        .filter_map(|platform| {
            let os = os_name(platform);
            let base = payload.get(os).and_then(Value::as_object);
            let overlay = key.and_then(|key| key.get(os)).and_then(Value::as_object);
            let merged = match (base, overlay) {
                (None, None) => return None,
                (Some(base), None) => base.clone(),
                (None, Some(overlay)) => overlay.clone(),
                (Some(base), Some(overlay)) => {
                    let mut merged = base.clone();
                    merged.extend(overlay.clone());
                    merged
                }
            };
            Some((*platform, support(platform, &merged)))
        })
        .collect()
}

fn availability(entries: &[(&'static str, AppleSupport)]) -> Availability {
    let mut availability = Availability::default();
    for (platform, support) in entries {
        let support = Some(support.clone());
        match *platform {
            "ios" => availability.ios = support,
            "ipados" => availability.ipados = support,
            "macos" => availability.macos = support,
            "tvos" => availability.tvos = support,
            "visionos" => availability.visionos = support,
            "watchos" => availability.watchos = support,
            _ => {}
        }
    }
    availability
}

fn os_name(platform: &str) -> &'static str {
    match platform {
        "ios" | "ipados" => "iOS",
        "macos" => "macOS",
        "tvos" => "tvOS",
        "visionos" => "visionOS",
        "watchos" => "watchOS",
        _ => "",
    }
}

fn support(platform: &str, os: &Object) -> AppleSupport {
    if text(os, "introduced").as_deref() == Some("n/a") {
        return AppleSupport {
            supported: false,
            ..AppleSupport::default()
        };
    }
    AppleSupport {
        supported: true,
        introduced: version(os, "introduced"),
        deprecated: version(os, "deprecated"),
        removed: version(os, "removed"),
        supervised: flag(os, "supervised"),
        automated_enrollment: flag(os, "requiresdep"),
        user_approved: flag(os, "userapprovedmdm"),
        scopes: scopes(os),
        user_enrollment: allowance(os.get("userenrollment")),
        shared_ipad: if platform == "ipados" {
            allowance(os.get("sharedipad"))
        } else {
            None
        },
    }
}

fn version(os: &Object, key: &str) -> Option<String> {
    match os.get(key)? {
        Value::String(version) => Some(version.trim())
            .filter(|version| !version.is_empty() && *version != "n/a")
            .map(str::to_owned),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn flag(os: &Object, key: &str) -> bool {
    os.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn scopes(os: &Object) -> Vec<Scope> {
    let mut scopes = Vec::new();
    if flag(os, "devicechannel") {
        scopes.push(Scope::Device);
    }
    if flag(os, "userchannel") {
        scopes.push(Scope::User);
    }
    scopes
}

fn allowance(value: Option<&Value>) -> Option<Allowance> {
    match value?.as_object()?.get("mode")?.as_str()? {
        "allowed" => Some(Allowance::Allowed),
        "forbidden" => Some(Allowance::Forbidden),
        "required" => Some(Allowance::Required),
        _ => None,
    }
}

fn value_type(name: &str) -> Option<ValueType> {
    Some(match name {
        "<string>" => ValueType::String,
        "<integer>" => ValueType::Int,
        "<real>" => ValueType::Real,
        "<boolean>" => ValueType::Bool,
        "<data>" => ValueType::Data,
        "<date>" => ValueType::Date,
        "<array>" => ValueType::Array,
        "<dictionary>" => ValueType::Dict,
        "<any>" => ValueType::Any,
        _ => return None,
    })
}

fn choices(nodes: &[Value]) -> Vec<Choice> {
    nodes
        .iter()
        .filter(|value| !value.is_null())
        .map(|value| Choice {
            value: value.clone(),
            title: None,
        })
        .collect()
}

fn range(node: &Object, field: &str) -> Option<f64> {
    node.get("range")?.as_object()?.get(field)?.as_f64()
}

fn is_wildcard(node: &Value) -> bool {
    node.get("key").and_then(Value::as_str) == Some(WILDCARD)
}

fn identifier(target: &str) -> String {
    target
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn text(object: &Object, key: &str) -> Option<String> {
    object
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn object(parent: &Object, key: &str) -> Object {
    parent
        .get(key)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn list<'a>(parent: &'a Object, key: &str) -> &'a [Value] {
    match parent.get(key).and_then(Value::as_array) {
        Some(list) => list.as_slice(),
        None => &[],
    }
}
