//! Converts the Mattrax Android agent's setting registry into `android_setting` definitions.

use std::collections::BTreeSet;

use android_dm_policy::registry::{
    self, ManagementMode, Scope as RegistryScope, SettingArea, SettingKind, SettingSpec,
};
use mttx_definitions::{
    AndroidMode, AndroidSupport, Availability, Choice, Definition, DefinitionKind, Scope, Setting,
    ValueType,
};
use serde_json::Value;

const AREAS: &[(SettingArea, &str, &str)] = &[
    (
        SettingArea::DeviceRestrictions,
        "device_restrictions",
        "Device restrictions",
    ),
    (
        SettingArea::PasswordsBiometrics,
        "passwords_biometrics",
        "Passwords and biometrics",
    ),
    (
        SettingArea::EncryptionStorage,
        "encryption_storage",
        "Encryption and storage",
    ),
    (SettingArea::Connectivity, "connectivity", "Connectivity"),
    (SettingArea::WorkProfile, "work_profile", "Work profile"),
    (
        SettingArea::AppRestrictionsPermissions,
        "app_restrictions_permissions",
        "App restrictions and permissions",
    ),
    (SettingArea::Updates, "updates", "Updates"),
    (SettingArea::Kiosk, "kiosk", "Kiosk"),
    (SettingArea::Wifi, "wifi", "Wi-Fi"),
    (SettingArea::VpnProxy, "vpn_proxy", "VPN and proxy"),
    (SettingArea::Certificates, "certificates", "Certificates"),
    (
        SettingArea::DelegatedGrants,
        "delegated_grants",
        "Delegated grants",
    ),
    (SettingArea::Management, "management", "Management"),
];

#[derive(Default)]
struct Dropped {
    settings: usize,
    values: usize,
}

/// Builds one definition per registry area, in id order.
pub fn import() -> Result<Vec<Definition>, String> {
    let specs = registry::registry();
    let unplaced = specs
        .iter()
        .filter(|spec| !AREAS.iter().any(|(area, _, _)| *area == spec.area))
        .count();
    if unplaced > 0 {
        return Err(format!(
            "{unplaced} registry settings belong to an area missing from AREAS in importers/src/android.rs"
        ));
    }

    let mut dropped = Dropped::default();
    let mut definitions: Vec<Definition> = AREAS
        .iter()
        .map(|&(area, name, title)| {
            definition(name, title, area_settings(specs, area, &mut dropped))
        })
        .collect();
    definitions.sort_by(|a, b| a.id.cmp(&b.id));
    eprintln!(
        "android: dropped {} duplicate or empty settings and {} duplicate enum values",
        dropped.settings, dropped.values
    );
    Ok(definitions)
}

fn definition(name: &str, title: &str, settings: Vec<Setting>) -> Definition {
    Definition {
        id: format!("android/{name}"),
        kind: DefinitionKind::AndroidSetting,
        target: name.to_owned(),
        title: title.to_owned(),
        description: None,
        documentation: None,
        availability: Availability {
            android: Some(AndroidSupport {
                supported: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        settings,
    }
}

fn area_settings(specs: &[SettingSpec], area: SettingArea, dropped: &mut Dropped) -> Vec<Setting> {
    let mut keys = BTreeSet::new();
    specs
        .iter()
        .filter(|spec| spec.area == area)
        .filter_map(|spec| {
            if spec.key.is_empty() || !keys.insert(spec.key) {
                dropped.settings += 1;
                return None;
            }
            Some(setting(spec, dropped))
        })
        .collect()
}

fn setting(spec: &SettingSpec, dropped: &mut Dropped) -> Setting {
    let mut setting = blank(spec.key, value_type(spec.kind));
    setting.description = non_empty(spec.description);
    setting.availability = setting_availability(spec);
    match spec.kind {
        SettingKind::Enum => setting.values = enum_choices(spec.values, dropped),
        SettingKind::UInt => {
            setting.min = Some(0.0);
            setting.max = spec.range.map(|(_, max)| max as f64);
        }
        SettingKind::Strings => setting.items = Some(Box::new(blank("", ValueType::String))),
        SettingKind::Bool
        | SettingKind::Map
        | SettingKind::Networks
        | SettingKind::Grants
        | SettingKind::Json => {}
    }
    setting
}

fn blank(key: &str, value_type: ValueType) -> Setting {
    Setting {
        key: key.to_owned(),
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

fn value_type(kind: SettingKind) -> ValueType {
    match kind {
        SettingKind::Bool => ValueType::Bool,
        SettingKind::Enum => ValueType::String,
        SettingKind::UInt => ValueType::Int,
        SettingKind::Strings => ValueType::Array,
        SettingKind::Map => ValueType::Dict,
        SettingKind::Networks | SettingKind::Grants | SettingKind::Json => ValueType::Any,
    }
}

fn enum_choices(values: &[&str], dropped: &mut Dropped) -> Vec<Choice> {
    let mut seen = BTreeSet::new();
    values
        .iter()
        .filter_map(|value| {
            if seen.insert(*value) {
                Some(Choice {
                    value: Value::String((*value).to_owned()),
                    title: None,
                })
            } else {
                dropped.values += 1;
                None
            }
        })
        .collect()
}

fn setting_availability(spec: &SettingSpec) -> Availability {
    Availability {
        android: Some(AndroidSupport {
            supported: true,
            introduced: Some(spec.min_api),
            modes: spec.modes.iter().copied().map(android_mode).collect(),
            scopes: scopes(spec.scope),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn android_mode(mode: ManagementMode) -> AndroidMode {
    match mode {
        ManagementMode::WorkProfile => AndroidMode::WorkProfile,
        ManagementMode::DeviceOwner => AndroidMode::DeviceOwner,
    }
}

fn scopes(scope: RegistryScope) -> Vec<Scope> {
    match scope {
        RegistryScope::Device => vec![Scope::Device],
        RegistryScope::Profile => vec![Scope::User],
        RegistryScope::Both => vec![Scope::Device, Scope::User],
    }
}

fn non_empty(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}
