//! Converts Microsoft's DDF v2 files into `windows_csp` definitions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mttx_definitions::{
    Availability, Choice, Definition, DefinitionKind, Scope, Setting, ValueType, WindowsAccess,
    WindowsEdition, WindowsFormat, WindowsNode, WindowsSupport, check_definition,
};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::Value;

const DDF_DIR: &str = "DDFDrop012026";

const PREFIXES: [(&str, Scope); 3] = [
    ("./Device/Vendor/MSFT/", Scope::Device),
    ("./User/Vendor/MSFT/", Scope::User),
    ("./Vendor/MSFT/", Scope::Device),
];

const EDITIONS: [WindowsEdition; 9] = [
    WindowsEdition::Home,
    WindowsEdition::Pro,
    WindowsEdition::ProEducation,
    WindowsEdition::Enterprise,
    WindowsEdition::Education,
    WindowsEdition::IotEnterprise,
    WindowsEdition::Se,
    WindowsEdition::Holographic,
    WindowsEdition::Team,
];

/// Major version of the builds Microsoft lists as not yet released.
const UNRELEASED_MAJOR: u64 = 99;

const POLICY_PREFIX: &str = "Policy/Config/";
const DOCUMENTATION: &str = "https://learn.microsoft.com/en-us/windows/client-management/mdm";

/// Counts of what was skipped, reported once at the end.
#[derive(Default)]
struct Report {
    dropped: BTreeMap<&'static str, usize>,
    dynamic: usize,
    outside: usize,
}

impl Report {
    fn drop(&mut self, reason: &'static str) {
        *self.dropped.entry(reason).or_default() += 1;
    }
}

/// Where a node applies, from its own or its ancestors' applicability.
#[derive(Clone, Default)]
struct Applicable {
    introduced: Option<Vec<u64>>,
    editions: Vec<WindowsEdition>,
}

struct Leaf {
    setting: Setting,
    scopes: Vec<Scope>,
    introduced: Option<Vec<u64>>,
    editions: Vec<WindowsEdition>,
}

/// One CSP path, merged across the device and user trees that share it.
#[derive(Default)]
struct Target {
    scopes: Vec<Scope>,
    leaves: Vec<Leaf>,
}

impl Target {
    fn add(&mut self, scope: Scope, leaf: Leaf) {
        push_scope(&mut self.scopes, scope);
        match self
            .leaves
            .iter_mut()
            .find(|known| known.setting.key == leaf.setting.key)
        {
            Some(known) => push_scope(&mut known.scopes, scope),
            None => self.leaves.push(leaf),
        }
    }
}

pub fn import(extracted: &Path, descriptions: bool) -> Result<Vec<Definition>, String> {
    let mut report = Report::default();
    let mut targets: BTreeMap<String, Target> = BTreeMap::new();
    for file in xml_files(&extracted.join(DDF_DIR))? {
        import_file(&file, descriptions, &mut report, &mut targets)?;
    }
    let definitions: Vec<Definition> = targets
        .into_iter()
        .filter_map(|(target, entry)| build(target, entry, &mut report))
        .collect();
    let total: usize = report.dropped.values().sum();
    let reasons: Vec<String> = report
        .dropped
        .iter()
        .map(|(reason, count)| format!("{reason} {count}"))
        .collect();
    eprintln!(
        "windows: {} definitions; dropped {total} ({}); skipped {} dynamic nodes and {} trees outside Device and User",
        definitions.len(),
        reasons.join(", "),
        report.dynamic,
        report.outside
    );
    Ok(definitions)
}

fn xml_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("could not read {}: {error}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.extension().is_some_and(|extension| extension == "xml") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn import_file(
    path: &Path,
    descriptions: bool,
    report: &mut Report,
    targets: &mut BTreeMap<String, Target>,
) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = Document::parse_with_options(&text, options)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    for root in document.root_element().children().filter(is_node) {
        let Some((scope, target)) = csp_path(root) else {
            report.outside += 1;
            continue;
        };
        let applicable = applicability(root, &Applicable::default(), report);
        let mut leaves = Vec::new();
        collect(
            root,
            "",
            scope,
            descriptions,
            &applicable,
            report,
            &mut leaves,
        );
        let entry = targets.entry(target).or_default();
        for leaf in leaves {
            entry.add(scope, leaf);
        }
    }
    Ok(())
}

fn csp_path(root: Node) -> Option<(Scope, String)> {
    let path = text(child(root, "Path"))
        .unwrap_or_default()
        .trim_end_matches('/');
    let name = text(child(root, "NodeName"))?;
    let full = if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}/{name}")
    };
    PREFIXES.iter().find_map(|(prefix, scope)| {
        full.strip_prefix(prefix)
            .map(|rest| (*scope, rest.to_owned()))
    })
}

fn collect(
    node: Node,
    key: &str,
    scope: Scope,
    descriptions: bool,
    inherited: &Applicable,
    report: &mut Report,
    leaves: &mut Vec<Leaf>,
) {
    for child_node in node.children().filter(is_node) {
        if is_dynamic(child_node) {
            report.dynamic += 1;
            continue;
        }
        let name = text(child(child_node, "NodeName")).unwrap_or_default();
        let applicable = applicability(child_node, inherited, report);
        let child_key = if key.is_empty() {
            name.to_owned()
        } else {
            format!("{key}/{name}")
        };
        let format = child(child_node, "DFProperties")
            .and_then(|props| child(props, "DFFormat"))
            .and_then(first_element);
        if let Some(format) = format.filter(|format| *format != "node")
            && let Some(mut leaf) = leaf(
                child_node,
                child_key.clone(),
                format,
                descriptions,
                &applicable,
                report,
            )
        {
            leaf.scopes = vec![scope];
            leaves.push(leaf);
        }
        collect(
            child_node,
            &child_key,
            scope,
            descriptions,
            &applicable,
            report,
            leaves,
        );
    }
}

fn is_dynamic(node: Node) -> bool {
    text(child(node, "NodeName")).is_none()
        || child(node, "DFProperties").is_some_and(|props| {
            props.children().any(|property| {
                matches!(property.tag_name().name(), "DynamicNodeNaming" | "DFTitle")
            })
        })
}

fn applicability(node: Node, inherited: &Applicable, report: &mut Report) -> Applicable {
    let applicable_node =
        child(node, "DFProperties").and_then(|props| child(props, "Applicability"));
    let build = applicable_node.and_then(|app| text(child(app, "OsBuildVersion")));
    let own_introduced = match build.map(lowest_version) {
        Some(Ok(version)) => version,
        Some(Err(())) => {
            report.drop("version");
            None
        }
        None => None,
    };
    let own_editions = applicable_node
        .and_then(|app| text(child(app, "EditionAllowList")))
        .map(editions_of)
        .unwrap_or_default();
    Applicable {
        introduced: own_introduced.or_else(|| inherited.introduced.clone()),
        editions: if own_editions.is_empty() {
            inherited.editions.clone()
        } else {
            own_editions
        },
    }
}

fn leaf(
    node: Node,
    key: String,
    format_name: &str,
    descriptions: bool,
    applicable: &Applicable,
    report: &mut Report,
) -> Option<Leaf> {
    let props = child(node, "DFProperties")?;
    let Some((value_type, format)) = windows_type(format_name) else {
        report.drop("unsupported format");
        return None;
    };
    let access = child(props, "AccessType")
        .map(access_list)
        .unwrap_or_default();
    let mut setting = new_setting(key, value_type, format, access);
    if descriptions {
        setting.title = text(child(props, "DFTitle")).map(str::to_owned);
        setting.description = text(child(props, "Description")).map(str::to_owned);
    }
    if let Some(allowed) = child(props, "AllowedValues") {
        constrain(&mut setting, allowed, descriptions, report);
    }
    setting.default = default_value(props, &setting, report);
    Some(Leaf {
        setting,
        scopes: Vec::new(),
        introduced: applicable.introduced.clone(),
        editions: applicable.editions.clone(),
    })
}

fn constrain(setting: &mut Setting, allowed: Node, descriptions: bool, report: &mut Report) {
    match allowed.attribute("ValueType") {
        Some("Range") if setting.value_type == ValueType::Int => {
            if let Some((min, max)) = text(child(allowed, "Value")).and_then(parse_range) {
                setting.min = Some(min);
                setting.max = Some(max);
            }
        }
        Some("ENUM") => {
            setting.values = enum_values(allowed, setting, descriptions, report);
        }
        _ => {}
    }
}

fn enum_values(
    allowed: Node,
    setting: &Setting,
    descriptions: bool,
    report: &mut Report,
) -> Vec<Choice> {
    if !matches!(
        setting.value_type,
        ValueType::Int | ValueType::Real | ValueType::String
    ) {
        return Vec::new();
    }
    let mut values: Vec<Choice> = Vec::new();
    for entry in allowed
        .children()
        .filter(|entry| entry.is_element() && entry.tag_name().name() == "Enum")
    {
        let value = text(child(entry, "Value"))
            .and_then(|raw| convert(setting.value_type, raw))
            .filter(|value| in_range(value, setting.min, setting.max));
        let Some(value) = value else {
            report.drop("enum value");
            continue;
        };
        if values.iter().any(|choice| choice.value == value) {
            report.drop("enum value");
            continue;
        }
        let title = if descriptions {
            text(child(entry, "ValueDescription")).map(str::to_owned)
        } else {
            None
        };
        values.push(Choice { value, title });
    }
    values
}

fn default_value(props: Node, setting: &Setting, report: &mut Report) -> Option<Value> {
    let raw = text(child(props, "DefaultValue"))?;
    let value = convert(setting.value_type, raw).filter(|value| {
        in_range(value, setting.min, setting.max)
            && (setting.values.is_empty()
                || setting.values.iter().any(|choice| choice.value == *value))
    });
    if value.is_none() {
        report.drop("default");
    }
    value
}

fn build(target: String, entry: Target, report: &mut Report) -> Option<Definition> {
    let scopes = canonical_scopes(&entry.scopes);
    let introduced = if entry.leaves.iter().all(|leaf| leaf.introduced.is_some()) {
        entry
            .leaves
            .iter()
            .filter_map(|leaf| leaf.introduced.clone())
            .min()
    } else {
        None
    };
    let found: Vec<WindowsEdition> = entry
        .leaves
        .iter()
        .flat_map(|leaf| leaf.editions.iter().copied())
        .collect();
    let editions = if entry.leaves.iter().all(|leaf| !leaf.editions.is_empty()) {
        canonical_editions(&found)
    } else {
        Vec::new()
    };
    let support = WindowsSupport {
        supported: true,
        introduced: introduced.as_deref().map(format_version),
        deprecated: None,
        removed: None,
        editions: editions.clone(),
        scopes: scopes.clone(),
    };
    let settings = entry
        .leaves
        .into_iter()
        .map(|leaf| with_availability(leaf, introduced.as_ref(), &editions, &scopes))
        .collect();
    let definition = Definition {
        id: format!("windows/{target}"),
        kind: DefinitionKind::WindowsCsp,
        title: humanize(target.rsplit('/').next().unwrap_or_default()),
        description: None,
        documentation: Some(documentation(&target)),
        availability: Availability {
            windows: Some(support),
            ..Default::default()
        },
        settings,
        target,
    };
    prune(definition, report)
}

fn with_availability(
    leaf: Leaf,
    introduced: Option<&Vec<u64>>,
    editions: &[WindowsEdition],
    scopes: &[Scope],
) -> Setting {
    let own_introduced = match (leaf.introduced.as_ref(), introduced) {
        (Some(own), Some(floor)) if own > floor => Some(format_version(own)),
        (Some(own), None) => Some(format_version(own)),
        _ => None,
    };
    let own_editions = if leaf.editions == editions {
        Vec::new()
    } else {
        leaf.editions.clone()
    };
    let own_scopes = if leaf.scopes.len() == scopes.len() {
        Vec::new()
    } else {
        canonical_scopes(&leaf.scopes)
    };
    let windows = (own_introduced.is_some() || !own_editions.is_empty() || !own_scopes.is_empty())
        .then_some(WindowsSupport {
            supported: true,
            introduced: own_introduced,
            deprecated: None,
            removed: None,
            editions: own_editions,
            scopes: own_scopes,
        });
    let mut setting = leaf.setting;
    setting.availability = Availability {
        windows,
        ..Default::default()
    };
    setting
}

fn prune(mut definition: Definition, report: &mut Report) -> Option<Definition> {
    loop {
        if definition.settings.is_empty() {
            return None;
        }
        let problems = check_definition(&definition);
        if problems.is_empty() {
            return Some(definition);
        }
        let indices: BTreeSet<usize> = problems
            .iter()
            .filter_map(|problem| setting_index(&problem.pointer))
            .collect();
        if indices.is_empty() {
            report.drop("definition");
            return None;
        }
        for index in indices.iter().rev() {
            definition.settings.remove(*index);
            report.drop("setting");
        }
    }
}

fn setting_index(pointer: &str) -> Option<usize> {
    pointer
        .strip_prefix("/settings/")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

fn windows_type(name: &str) -> Option<(ValueType, WindowsFormat)> {
    match name {
        "int" => Some((ValueType::Int, WindowsFormat::Int)),
        "chr" | "date" | "time" => Some((ValueType::String, WindowsFormat::Chr)),
        "bool" => Some((ValueType::Bool, WindowsFormat::Bool)),
        "b64" => Some((ValueType::Data, WindowsFormat::B64)),
        "xml" => Some((ValueType::String, WindowsFormat::Xml)),
        "float" => Some((ValueType::Real, WindowsFormat::Float)),
        "null" => Some((ValueType::Any, WindowsFormat::Null)),
        _ => None,
    }
}

fn new_setting(
    key: String,
    value_type: ValueType,
    format: WindowsFormat,
    access: Vec<WindowsAccess>,
) -> Setting {
    Setting {
        key,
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
        windows: Some(WindowsNode { format, access }),
        availability: Availability::default(),
    }
}

fn access_list(node: Node) -> Vec<WindowsAccess> {
    node.children()
        .filter(|access| access.is_element())
        .filter_map(|access| match access.tag_name().name() {
            "Add" => Some(WindowsAccess::Add),
            "Get" => Some(WindowsAccess::Get),
            "Replace" => Some(WindowsAccess::Replace),
            "Delete" => Some(WindowsAccess::Delete),
            "Exec" => Some(WindowsAccess::Exec),
            _ => None,
        })
        .collect()
}

fn convert(value_type: ValueType, raw: &str) -> Option<Value> {
    match value_type {
        ValueType::Int => parse_int(raw).map(Value::from),
        ValueType::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => None,
        },
        ValueType::Real => raw
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        ValueType::String | ValueType::Data | ValueType::Date => {
            Some(Value::String(raw.to_owned()))
        }
        ValueType::Array | ValueType::Dict | ValueType::Any => None,
    }
}

fn parse_int(raw: &str) -> Option<i64> {
    match raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16).ok(),
        None => raw.parse().ok(),
    }
}

fn in_range(value: &Value, min: Option<f64>, max: Option<f64>) -> bool {
    let Some(number) = value.as_f64() else {
        return true;
    };
    min.is_none_or(|min| number >= min) && max.is_none_or(|max| number <= max)
}

/// Parses \`[4-16]\` or \`[0]\`. Lists such as \`[6,17]\` have no single range.
fn parse_range(raw: &str) -> Option<(f64, f64)> {
    let inner = raw.strip_prefix('[')?.strip_suffix(']')?;
    match inner.split_once('-') {
        Some((min, max)) if !min.is_empty() => Some((min.parse().ok()?, max.parse().ok()?)),
        Some(_) => None,
        None => {
            let value: f64 = inner.parse().ok()?;
            Some((value, value))
        }
    }
}

/// The lowest build in a comma-separated list, or \`None\` when every build is unreleased.
fn lowest_version(raw: &str) -> Result<Option<Vec<u64>>, ()> {
    let mut lowest: Option<Vec<u64>> = None;
    for part in raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let version = parse_version(part).ok_or(())?;
        if version.first() == Some(&UNRELEASED_MAJOR) {
            continue;
        }
        if lowest.as_ref().is_none_or(|known| version < *known) {
            lowest = Some(version);
        }
    }
    Ok(lowest)
}

fn parse_version(text: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = text
        .split('.')
        .map(|part| {
            part.parse::<u64>()
                .ok()
                .filter(|_| part.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .collect();
    parts.filter(|parts| parts.len() <= 4)
}

fn format_version(version: &[u64]) -> String {
    version
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

fn editions_of(raw: &str) -> Vec<WindowsEdition> {
    let found: Vec<WindowsEdition> = raw
        .split(';')
        .filter_map(|id| edition(id.trim().trim_end_matches('*')))
        .collect();
    canonical_editions(&found)
}

/// Maps a \`PRODUCT_*\` id from GetProductInfo. Unknown ids are ignored.
fn edition(id: &str) -> Option<WindowsEdition> {
    let value = u32::from_str_radix(id.strip_prefix("0x")?, 16).ok()?;
    Some(match value {
        0x04 | 0x1B | 0x48 | 0x54 | 0x7D | 0x7E | 0x81 | 0x82 => WindowsEdition::Enterprise,
        0x30 | 0x31 | 0xA1 | 0xA2 => WindowsEdition::Pro,
        0x62..=0x65 => WindowsEdition::Home,
        0x79 | 0x7A => WindowsEdition::Education,
        0xA4 | 0xA5 => WindowsEdition::ProEducation,
        0xBC | 0xBF => WindowsEdition::IotEnterprise,
        0x87 | 0x88 => WindowsEdition::Holographic,
        _ => return None,
    })
}

fn canonical_editions(found: &[WindowsEdition]) -> Vec<WindowsEdition> {
    EDITIONS
        .into_iter()
        .filter(|edition| found.contains(edition))
        .collect()
}

fn canonical_scopes(found: &[Scope]) -> Vec<Scope> {
    [Scope::Device, Scope::User]
        .into_iter()
        .filter(|scope| found.contains(scope))
        .collect()
}

fn push_scope(scopes: &mut Vec<Scope>, scope: Scope) {
    if !scopes.contains(&scope) {
        scopes.push(scope);
    }
}

fn documentation(target: &str) -> String {
    match target.strip_prefix(POLICY_PREFIX) {
        Some(area) => format!(
            "{DOCUMENTATION}/policy-csp-{}",
            area.to_lowercase().replace('_', "-")
        ),
        None => format!(
            "{DOCUMENTATION}/{}-csp",
            target.split('/').next().unwrap_or_default().to_lowercase()
        ),
    }
}

/// Splits CamelCase and underscores into words: \`DeviceLock\` becomes \`Device Lock\`.
fn humanize(name: &str) -> String {
    let chars: Vec<char> = name.replace('_', " ").chars().collect();
    let mut out = String::new();
    for (index, c) in chars.iter().enumerate() {
        if index > 0 && c.is_uppercase() && out.chars().last().is_some_and(|prev| prev != ' ') {
            let prev = chars[index - 1];
            let next_lower = chars.get(index + 1).is_some_and(|next| next.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push(' ');
            }
        }
        out.push(*c);
    }
    out
}

fn text<'a>(node: Option<Node<'a, '_>>) -> Option<&'a str> {
    node?.text().map(str::trim).filter(|text| !text.is_empty())
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn first_element<'i>(node: Node<'_, 'i>) -> Option<&'i str> {
    node.children()
        .find(|child| child.is_element())
        .map(|child| child.tag_name().name())
}

fn is_node(node: &Node) -> bool {
    node.is_element() && node.tag_name().name() == "Node"
}
