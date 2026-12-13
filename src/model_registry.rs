//! The model registry: one source of truth for the latest concrete model of
//! each model family (`provider:family`, such as `openai:sol`).
//!
//! Topics, profiles, the observer and the arbiter reference a family; the
//! concrete model is resolved here at turn start. A concrete name that belongs
//! to a family's lineage follows the family when the registry holds a newer
//! version, so an old pin cannot keep a conversation on an old model. Write
//! `pin:<model>` to keep one exact model on purpose.
//!
//! The registry shipped with the release is the fallback; the host registry
//! (`$DAIMON_MODEL_REGISTRY`, else `~/.config/daimon-models/registry.toml`)
//! overrides it per family and is kept current by the daily SysOps routine
//! (`scripts/model_registry.py update`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde::Deserialize;

pub const SCHEMA: &str = "daimon.model-registry/v1";
const SHIPPED: &str = include_str!("../deploy/models/registry.toml");
const PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "qwen",
    "minimax",
    "meta",
    "deepseek",
];

#[derive(Deserialize)]
struct RawRegistry {
    schema: String,
    #[serde(default)]
    families: BTreeMap<String, RawFamily>,
}

#[derive(Deserialize)]
struct RawFamily {
    model: String,
    #[serde(rename = "match")]
    pattern: Option<String>,
}

#[derive(Debug, Clone)]
struct Family {
    model: String,
    lineage: Option<Regex>,
}

#[derive(Debug, Clone, Default)]
pub struct Registry {
    families: BTreeMap<String, Family>,
}

/// Whether VALUE names a family (`openai:sol`) rather than a concrete model.
pub fn is_family(value: &str) -> bool {
    value.split_once(':').is_some_and(|(provider, family)| {
        PROVIDERS.contains(&provider)
            && !family.is_empty()
            && family.len() <= 64
            && family
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    })
}

fn concrete(model: &str) -> Result<&str> {
    if model.is_empty()
        || model.len() > 160
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'[' | b']'))
    {
        bail!("Invalid concrete model name in the model registry");
    }
    Ok(model)
}

fn version(lineage: &Regex, model: &str) -> Option<Vec<u64>> {
    let captures = lineage.captures(model)?;
    let text = captures.get(1).map_or("", |m| m.as_str());
    let parts = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<Vec<u64>, _>>()
        .ok()?;
    (!parts.is_empty()).then_some(parts)
}

impl Registry {
    pub fn parse(raw: &str) -> Result<Self> {
        let raw: RawRegistry = toml::from_str(raw).context("Model registry could not be parsed")?;
        if raw.schema != SCHEMA {
            bail!("Unsupported model registry schema");
        }
        let mut families = BTreeMap::new();
        for (name, family) in raw.families {
            if !is_family(&name) {
                bail!("Invalid model family name {name:?}");
            }
            concrete(&family.model)?;
            let lineage = family
                .pattern
                .map(|p| {
                    anyhow::ensure!(
                        p.starts_with('^') && p.ends_with('$') && p.len() <= 200,
                        "Model family {name} needs an anchored lineage pattern"
                    );
                    Regex::new(&p).with_context(|| format!("Invalid lineage pattern for {name}"))
                })
                .transpose()?;
            if let Some(lineage) = &lineage {
                anyhow::ensure!(
                    version(lineage, &family.model).is_some(),
                    "Model family {name} resolves outside its own lineage"
                );
            }
            families.insert(
                name,
                Family {
                    model: family.model,
                    lineage,
                },
            );
        }
        Ok(Self { families })
    }

    /// The shipped registry with the host registry's families on top.
    fn overlay(mut self, host: Registry) -> Self {
        self.families.extend(host.families);
        self
    }

    pub fn family_model(&self, family: &str) -> Option<&str> {
        self.families.get(family).map(|f| f.model.as_str())
    }

    /// The concrete model for VALUE: a family resolves to its registry entry,
    /// `pin:<model>` to that exact model, an older member of a family's
    /// lineage to the family's newer model, and anything else unchanged.
    pub fn resolve(&self, value: &str) -> Result<String> {
        if let Some(exact) = value.strip_prefix("pin:") {
            return Ok(concrete(exact)?.to_owned());
        }
        if is_family(value) {
            return self
                .family_model(value)
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("Model family {value} has no entry in the model registry; no input was submitted"));
        }
        for family in self.families.values() {
            let Some(lineage) = &family.lineage else {
                continue;
            };
            if let (Some(current), Some(latest)) =
                (version(lineage, value), version(lineage, &family.model))
            {
                return Ok(if latest > current {
                    family.model.clone()
                } else {
                    value.to_owned()
                });
            }
        }
        Ok(value.to_owned())
    }

    pub fn resolve_opt(&self, value: Option<&str>) -> Result<Option<String>> {
        value.map(|v| self.resolve(v)).transpose()
    }
}

/// The host registry path, when one is configured or present by convention.
pub fn host_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DAIMON_MODEL_REGISTRY") {
        return Some(PathBuf::from(path));
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("daimon-models/registry.toml"))
}

type Cached = (PathBuf, Option<(SystemTime, u64)>, Registry);
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// The effective registry: shipped, overlaid by the host file (re-read when it
/// changes). An unreadable host file falls back to the shipped families with a
/// warning; the daily routine alerts on it.
pub fn current() -> Registry {
    let shipped = || Registry::parse(SHIPPED).expect("shipped model registry is valid");
    let Some(path) = host_path() else {
        return shipped();
    };
    let stamp = std::fs::metadata(&path)
        .ok()
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((cached_path, cached_stamp, registry)) = cache.as_ref()
        && *cached_path == path
        && *cached_stamp == stamp
    {
        return registry.clone();
    }
    let registry = match stamp {
        None => shipped(),
        Some(_) => match std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| Registry::parse(&raw))
        {
            Ok(host) => shipped().overlay(host),
            Err(error) => {
                tracing::warn!(
                    "Host model registry {} unusable, using the shipped registry: {error:#}",
                    path.display()
                );
                shipped()
            }
        },
    };
    *cache = Some((path, stamp, registry.clone()));
    registry
}

/// Resolve VALUE against the effective registry.
pub fn resolve(value: &str) -> Result<String> {
    current().resolve(value)
}

/// Resolve an optional model selection against the effective registry.
pub fn resolve_opt(value: Option<&str>) -> Result<Option<String>> {
    current().resolve_opt(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Registry {
        Registry::parse(
            r#"
schema = "daimon.model-registry/v1"
[families."openai:sol"]
model = "gpt-6.3-sol"
match = '^gpt-(\d+(?:\.\d+)*)-sol$'
[families."openai:astra"]
model = "gpt-6.3-astra"
match = '^gpt-(\d+(?:\.\d+)*)-astra$'
[families."anthropic:fable"]
model = "claude-fable-5-2"
match = '^claude-fable-(\d+(?:-\d+)*)$'
[families."qwen:max"]
model = "qwen4-max"
"#,
        )
        .unwrap()
    }

    #[test]
    fn families_resolve_to_their_registry_entry() {
        let registry = fixture();
        assert_eq!(registry.resolve("openai:sol").unwrap(), "gpt-6.3-sol");
        assert_eq!(registry.resolve("openai:astra").unwrap(), "gpt-6.3-astra");
        assert_eq!(registry.resolve("qwen:max").unwrap(), "qwen4-max");
        let missing = registry.resolve("openai:terra").unwrap_err().to_string();
        assert!(missing.contains("openai:terra"), "{missing}");
    }

    #[test]
    fn older_lineage_pins_follow_the_family_but_never_downgrade() {
        let registry = fixture();
        assert_eq!(registry.resolve("gpt-6.2-sol").unwrap(), "gpt-6.3-sol");
        assert_eq!(registry.resolve("gpt-6-sol").unwrap(), "gpt-6.3-sol");
        assert_eq!(registry.resolve("gpt-5.6-sol").unwrap(), "gpt-6.3-sol");
        assert_eq!(registry.resolve("gpt-6.2-astra").unwrap(), "gpt-6.3-astra");
        assert_eq!(registry.resolve("gpt-6.10-sol").unwrap(), "gpt-6.10-sol");
        assert_eq!(registry.resolve("gpt-6.3-sol").unwrap(), "gpt-6.3-sol");
        assert_eq!(
            registry.resolve("claude-fable-5-1").unwrap(),
            "claude-fable-5-2"
        );
        assert_eq!(
            registry.resolve("claude-fable-5-2").unwrap(),
            "claude-fable-5-2"
        );
    }

    #[test]
    fn exact_pins_aliases_and_unknown_models_pass_through() {
        let registry = fixture();
        assert_eq!(registry.resolve("pin:gpt-6.1-sol").unwrap(), "gpt-6.1-sol");
        assert_eq!(registry.resolve("opus").unwrap(), "opus");
        assert_eq!(registry.resolve("gpt-6.1-terra").unwrap(), "gpt-6.1-terra");
        assert_eq!(registry.resolve("fixture-model").unwrap(), "fixture-model");
        assert_eq!(registry.resolve("qwen3:32b").unwrap(), "qwen3:32b");
        assert!(registry.resolve("pin:bad model").is_err());
        assert_eq!(registry.resolve_opt(None).unwrap(), None);
    }

    #[test]
    fn invalid_registries_are_refused() {
        for raw in [
            "schema = \"other/v1\"",
            "schema = \"daimon.model-registry/v1\"\n[families.\"sol\"]\nmodel = \"gpt-6.2-sol\"",
            "schema = \"daimon.model-registry/v1\"\n[families.\"openai:sol\"]\nmodel = \"gpt 6\"",
            "schema = \"daimon.model-registry/v1\"\n[families.\"openai:sol\"]\nmodel = \"gpt-6.2-astra\"\nmatch = '^gpt-(\\d+)-sol$'",
            "schema = \"daimon.model-registry/v1\"\n[families.\"openai:sol\"]\nmodel = \"gpt-6.2-sol\"\nmatch = 'gpt-(\\d+)-sol'",
        ] {
            assert!(Registry::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn host_registry_overrides_the_shipped_fallback_per_family() {
        let shipped = Registry::parse(SHIPPED).unwrap();
        assert!(shipped.family_model("openai:sol").is_some());
        assert!(shipped.family_model("anthropic:opus").is_some());
        let host = Registry::parse(
            "schema = \"daimon.model-registry/v1\"\n[families.\"openai:sol\"]\nmodel = \"gpt-6.9-sol\"\nmatch = '^gpt-(\\d+(?:\\.\\d+)*)-sol$'",
        )
        .unwrap();
        let effective = shipped.clone().overlay(host);
        assert_eq!(effective.resolve("openai:sol").unwrap(), "gpt-6.9-sol");
        assert_eq!(
            effective.resolve("openai:astra").unwrap(),
            shipped.resolve("openai:astra").unwrap()
        );
    }

    #[test]
    fn family_syntax_is_closed() {
        assert!(is_family("openai:sol"));
        assert!(is_family("anthropic:opus"));
        assert!(!is_family("gpt-6.2-sol"));
        assert!(!is_family("qwen3:32b"));
        assert!(!is_family("openai:Sol"));
        assert!(!is_family("openai:"));
    }
}
