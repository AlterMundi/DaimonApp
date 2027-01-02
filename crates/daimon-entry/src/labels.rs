//! The embodiment label of each harness's body, `<being>.<harness>@<host>`
//! (daimon-matrix `embodiment-labels.md`), from one source: the owner's
//! labels registry (`dm.labels.registry/v1`, `labels_registry`). The being's
//! name is the registry's for the `being_ref` of the body's DMK binding (the
//! `dmk_recall` custody of the harness's MCP list, which the adapter checks
//! against the binding file), the host is its `body_ref`'s
//! (`<harness>:<host>:<name>`), and the harness is the one the session runs.
//! A being the registry does not name has no label, and that is said; a name
//! is never invented. The registry is validated by daimon-matrix's rules
//! (`labels.validate_registry`, as DMK's writers do, #1880). Overrides are
//! keyed by embodiment ID, which a binding does not name: while the registry
//! holds any, no label is derived rather than one that may differ from the
//! owner's. `embodiment_label`, an owner's earlier parts of the label, is no
//! source: only checked against what is derived.
//!
//! A being that chose how it is called (`display_names`, daimon-matrix
//! `docs/runbooks/renaming-a-being.md`) is shown by that name, in its label too.
//! What it writes in its memory is signed with the registry's name as ever.

use std::collections::BTreeMap;
use std::path::Path;

use daimon_core::contract::BodyLabel;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization as _;

use crate::Config;

const SCHEMA: &str = "dm.labels.registry/v1";

/// The labels by harness, and what kept one from being derived.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Derived {
    pub labels: BTreeMap<String, BodyLabel>,
    pub said: Vec<String>,
}

/// Each harness's label, from the registry and its DMK binding.
pub(crate) fn derive(config: &Config) -> Derived {
    let mut d = Derived::default();
    let mut shown = BTreeMap::new();
    let adapters = config.harness_adapters().unwrap_or_default();
    match &config.labels_registry {
        None => d
            .said
            .push("no labels_registry is configured: no body has an embodiment label".into()),
        Some(file) => match registry(file) {
            Err(e) => d.said.push(format!(
                "the labels registry {} gives no label: {e}",
                file.display()
            )),
            Ok((beings, chosen)) => {
                shown = chosen;
                for (harness, adapter) in &adapters {
                    match label(&beings, harness, adapter.mcp_servers.as_deref()) {
                        Ok(label) => {
                            d.labels.insert(harness.clone(), label);
                        }
                        Err(e) => d
                            .said
                            .push(format!("no embodiment label for {harness}: {e}")),
                    }
                }
            }
        },
    }
    if let Some(old) = &config.embodiment_label {
        for harness in adapters.keys() {
            let given = old.of(harness);
            match d.labels.get(harness).map(|l| &l.label) {
                Some(derived) if *derived == given => {}
                Some(derived) => d.said.push(format!(
                    "embodiment_label gives {given} for {harness}, the labels registry {derived}: the registry's serves; remove embodiment_label"
                )),
                None => d.said.push(format!(
                    "embodiment_label ({given} for {harness}) is not a name source: it is not served"
                )),
            }
        }
    }
    for of in d.labels.values_mut() {
        if let (Some(name), Some((_, body))) = (shown.get(&of.being_ref), of.label.split_once('.'))
        {
            of.label = format!("{name}.{body}");
        }
    }
    d
}

/// The owner's names of beings, by their refs, as they are shown. One that the
/// registry does not name has none.
pub(crate) fn names(config: &Config) -> BTreeMap<String, String> {
    let read = config.labels_registry.as_deref().map(registry);
    let (beings, chosen) = read.and_then(Result::ok).unwrap_or_default();
    let shown = |name: &str| {
        let mut rest = name.chars();
        let first = rest.next().map(|c| c.to_uppercase().to_string());
        first.unwrap_or_default() + rest.as_str()
    };
    let shown = beings.into_iter().map(|(r, name)| (r, shown(&name)));
    shown.chain(chosen).collect()
}

/// Names by being ref.
type Names = BTreeMap<String, String>;

/// The registry's beings, and how the ones that chose a name are called, after
/// daimon-matrix's rules.
fn registry(file: &Path) -> Result<(Names, Names), String> {
    let text = crate::identity::owned_file(file)?;
    let value: Value =
        serde_json::from_str(&text).map_err(|_| "labels_registry_invalid".to_string())?;
    validate(&value)?;
    if value["overrides"]
        .as_object()
        .is_some_and(|o| !o.is_empty())
    {
        return Err(
            "labels_override_unresolved: the registry has embodiment overrides and a binding names no embodiment"
                .into(),
        );
    }
    let names = |of: &str| {
        let rows = value.get(of).and_then(Value::as_object).into_iter();
        let rows = rows.flatten();
        rows.filter_map(|(r, n)| Some((r.clone(), n.as_str()?.to_string())))
            .collect()
    };
    Ok((names("beings"), names("display_names")))
}

/// daimon-matrix `labels.validate_registry`, rule for rule: exactly the keys
/// schema, beings and overrides, and `display_names` where a being chose one;
/// valid being refs and names, no shared name;
/// overrides keyed by embodiment ID with only discriminator, harness and
/// host.
pub(crate) fn validate(value: &Value) -> Result<(), String> {
    let invalid = || "labels_registry_invalid".to_string();
    let top = value.as_object().ok_or_else(invalid)?;
    let mut keys: Vec<&str> = top.keys().map(String::as_str).collect();
    keys.retain(|k| *k != "display_names");
    keys.sort_unstable();
    if keys != ["beings", "overrides", "schema"] || top["schema"] != SCHEMA {
        return Err(invalid());
    }
    let beings = top["beings"].as_object().ok_or_else(invalid)?;
    let overrides = top["overrides"].as_object().ok_or_else(invalid)?;
    let mut names = Vec::new();
    for (r, name) in beings {
        let name = name.as_str().ok_or_else(invalid)?;
        if !being_ref(r) || !being_name(name) {
            return Err(invalid());
        }
        names.push(name);
    }
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    if names.len() != count {
        return Err("labels_being_name_duplicated".into());
    }
    for (key, row) in overrides {
        let row = row.as_object().ok_or_else(invalid)?;
        if !embodiment_id(key) || row.is_empty() {
            return Err(invalid());
        }
        for (field, text) in row {
            let text = text.as_str().ok_or_else(invalid)?;
            let ok = match field.as_str() {
                "discriminator" => discriminator(text),
                "harness" | "host" => label_part(text),
                _ => false,
            };
            if !ok {
                return Err(invalid());
            }
        }
    }
    top.get("display_names")
        .map_or(Ok(()), |v| chosen(v, beings))
}

/// How the beings that chose a name are called: free text in any script, of a
/// being of this registry, and nobody is called as another one is.
fn chosen(value: &Value, beings: &serde_json::Map<String, Value>) -> Result<(), String> {
    let invalid = || "labels_registry_invalid".to_string();
    let rows = value.as_object().ok_or_else(invalid)?;
    for (being, name) in rows {
        if !beings.contains_key(being) || !name.as_str().is_some_and(display_name) {
            return Err(invalid());
        }
    }
    let folded = |v: &Value| v.as_str().map(str::to_lowercase);
    for (being, name) in rows {
        let name = folded(name);
        let others = beings.iter().chain(rows).filter(|(r, _)| *r != being);
        if others.into_iter().any(|(_, other)| folded(other) == name) {
            return Err("labels_display_name_duplicated".into());
        }
    }
    Ok(())
}

/// The label of `harness`'s body: the being and body of its DMK binding.
fn label(
    beings: &BTreeMap<String, String>,
    harness: &str,
    servers: Option<&Path>,
) -> Result<BodyLabel, String> {
    let file = servers.ok_or("its adapter has no MCP list, so no DMK binding")?;
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("its MCP list {} cannot be read ({e})", file.display()))?;
    let list: Value = serde_json::from_str(&text)
        .map_err(|_| format!("its MCP list {} is not JSON", file.display()))?;
    let mut bodies: Vec<(&str, &str)> = list["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| {
            s["harnesses"]
                .as_array()
                .is_none_or(|h| h.iter().any(|h| h == harness))
        })
        .filter(|s| s["custody"]["kind"] == "dmk_recall")
        .filter_map(|s| {
            Some((
                s["custody"]["being_ref"].as_str()?,
                s["custody"]["body_ref"].as_str()?,
            ))
        })
        .collect();
    bodies.sort_unstable();
    bodies.dedup();
    let [(being, body)] = bodies[..] else {
        return Err(if bodies.is_empty() {
            "it has no DMK binding with a being_ref and a body_ref".into()
        } else {
            "its DMK bindings name more than one being or body".into()
        });
    };
    let name = beings.get(being).ok_or_else(|| {
        format!("labels_being_name_missing: the registry names no being for {being}")
    })?;
    let parts: Vec<&str> = body.split(':').collect();
    let [kind, host, _] = parts[..] else {
        return Err(format!(
            "the body_ref {body} is not <harness>:<host>:<name>"
        ));
    };
    if kind != harness {
        return Err(format!("the body_ref {body} is of another harness"));
    }
    if !label_part(host) || !label_part(harness) {
        return Err(format!(
            "the body_ref {body} or the harness does not make a label"
        ));
    }
    let label = format!("{name}.{harness}@{host}");
    if label.len() > 128 {
        return Err(format!("{label} is over 128 bytes"));
    }
    Ok(BodyLabel {
        label,
        being_ref: being.into(),
        body_ref: body.into(),
    })
}

fn lower_digit(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// `[a-z0-9][a-z0-9-]{0,max}`.
fn word(s: &str, max: usize) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(lower_digit)
        && s.len() <= max + 1
        && chars.all(|c| lower_digit(c) || c == '-')
}

fn being_name(s: &str) -> bool {
    word(s, 30)
}

/// Up to 40 letters and digits, with one space, apostrophe or hyphen between two
/// of them, in its composed form.
fn display_name(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let joins = |c: char| matches!(c, ' ' | '\'' | '-');
    let good = |i: usize| {
        let c = chars[i];
        c.is_alphanumeric()
            || (joins(c) && i > 0 && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric()))
    };
    (1..=40).contains(&chars.len()) && (0..chars.len()).all(good) && s.nfc().eq(s.chars())
}

fn label_part(s: &str) -> bool {
    word(s, 62)
}

fn discriminator(s: &str) -> bool {
    (2..=8).contains(&s.len()) && s.chars().all(lower_digit)
}

/// `dm:being:v1:[A-Za-z0-9_-]{43}`.
fn being_ref(s: &str) -> bool {
    s.strip_prefix("dm:being:v1:").is_some_and(|t| {
        t.len() == 43
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// `embodiment:[A-Za-z0-9:._-]{1,180}`.
fn embodiment_id(s: &str) -> bool {
    s.strip_prefix("embodiment:").is_some_and(|t| {
        (1..=180).contains(&t.len())
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
    })
}

#[cfg(test)]
#[path = "../tests/unit/labels.rs"]
mod tests;
