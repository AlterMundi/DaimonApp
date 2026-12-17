//! The concrete model of a family (`openai:sol`, `anthropic:opus`), as the old
//! engine resolves it (`src/model_registry.rs`, #1599): from the registry of the
//! release, with the host's over it (`--option model-registry=FILE`), which is
//! kept current daily. An older member of a family follows it, never back; write
//! `pin:MODEL` for one exact model. Read at each start of a turn (#1613).

use std::collections::BTreeMap;
use std::path::Path;

use regex::Regex;
use serde::Deserialize;

const SCHEMA: &str = "daimon.model-registry/v1";
const SHIPPED: &str = include_str!("../../../deploy/models/registry.toml");
const PROVIDERS: [&str; 7] = [
    "openai",
    "anthropic",
    "google",
    "qwen",
    "minimax",
    "meta",
    "deepseek",
];

#[derive(Deserialize)]
struct File {
    schema: String,
    #[serde(default)]
    families: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    model: String,
    #[serde(rename = "match")]
    lineage: Option<String>,
}

struct Family {
    model: String,
    lineage: Option<Regex>,
}

type Families = BTreeMap<String, Family>;

fn is_family(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-');
    name.split_once(':').is_some_and(|(provider, family)| {
        PROVIDERS.contains(&provider) && !family.is_empty() && family.bytes().all(plain)
    })
}

fn concrete(model: &str) -> Result<String, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'[' | b']');
    if model.is_empty() || model.len() > 160 || !model.bytes().all(plain) {
        return Err(format!("{model:?} is no name of a model"));
    }
    Ok(model.into())
}

fn parse(text: &str) -> Result<Families, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    if file.schema != SCHEMA {
        return Err(format!("not a {SCHEMA}"));
    }
    let family = |(name, entry): (String, Entry)| {
        let wrong = |e: &str| format!("{name}: {e}");
        if !is_family(&name) {
            return Err(wrong("no name of a family"));
        }
        let model = concrete(&entry.model)?;
        let lineage = match entry.lineage {
            Some(p) if p.starts_with('^') && p.ends_with('$') => {
                let lineage = Regex::new(&p).map_err(|e| wrong(&e.to_string()))?;
                version(&lineage, &model).ok_or_else(|| wrong("not of its own lineage"))?;
                Some(lineage)
            }
            Some(_) => return Err(wrong("its lineage is not anchored")),
            None => None,
        };
        Ok((name, Family { model, lineage }))
    };
    file.families.into_iter().map(family).collect()
}

/// The numbers of a member's version.
fn version(lineage: &Regex, model: &str) -> Option<Vec<u64>> {
    let found = lineage.captures(model)?.get(1)?.as_str();
    let numbers = found.split(|c: char| !c.is_ascii_digit());
    let numbers = numbers.filter(|n| !n.is_empty()).map(str::parse);
    let numbers: Vec<u64> = numbers.collect::<Result<_, _>>().ok()?;
    (!numbers.is_empty()).then_some(numbers)
}

fn find(families: &Families, wanted: &str) -> Result<String, String> {
    if let Some(exact) = wanted.strip_prefix("pin:") {
        return concrete(exact);
    }
    if is_family(wanted) {
        let family = families.get(wanted);
        return family
            .map(|f| f.model.clone())
            .ok_or_else(|| format!("the model registry has no family {wanted}"));
    }
    let newer = families.values().find_map(|f| {
        let lineage = f.lineage.as_ref()?;
        let latest = version(lineage, &f.model)?;
        (latest > version(lineage, wanted)?).then(|| f.model.clone())
    });
    Ok(newer.unwrap_or_else(|| wanted.into()))
}

/// The model that `wanted` names now. A host registry that cannot be used is as
/// none: the daily routine that keeps it alerts on it.
pub(crate) fn resolve(host: Option<&str>, wanted: &str) -> Result<String, String> {
    let mut families = parse(SHIPPED)?;
    if let Some(path) = host.map(Path::new).filter(|p| p.exists()) {
        let read = std::fs::read_to_string(path).map_err(|e| e.to_string());
        match read.and_then(|text| parse(&text)) {
            Ok(host) => families.extend(host),
            Err(e) => eprintln!("model registry {}: {e}", path.display()),
        }
    }
    find(&families, wanted)
}

#[cfg(test)]
#[path = "../tests/unit/models.rs"]
mod tests;
