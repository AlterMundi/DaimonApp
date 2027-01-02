//! The published JSON Schema of the API, generated from [`crate::v1`].

use schemars::{JsonSchema, SchemaGenerator, generate::SchemaSettings};
use serde_json::{Value, json};

use crate::{delivery, live, v1};

/// The JSON Schema of every document of the API, under `$defs`.
///
/// It says what the Gateway sends, so a field that is always sent is required
/// also when it may be null. The types read more than it allows: a client
/// passes over a field or a word that a later Gateway adds.
pub fn schema() -> Value {
    let mut settings = SchemaSettings::draft2020_12().for_serialize();
    settings.meta_schema = None;
    let mut generator = settings.into_generator();
    root::<v1::Descriptor>(&mut generator);
    root::<v1::HistoryPage>(&mut generator);
    root::<v1::StreamPage>(&mut generator);
    root::<v1::StreamInstructions>(&mut generator);
    root::<v1::EventText>(&mut generator);
    root::<v1::Alerts>(&mut generator);
    root::<v1::Voices>(&mut generator);
    root::<live::Write>(&mut generator);
    root::<live::Live>(&mut generator);
    root::<v1::OriginalSubmit>(&mut generator);
    root::<v1::OriginalSubmitted>(&mut generator);
    root::<v1::OriginalReceipt>(&mut generator);
    root::<v1::OriginalPage>(&mut generator);
    root::<v1::OriginalUpdates>(&mut generator);
    root::<v1::Failure>(&mut generator);
    root::<v1::HomeToolInput>(&mut generator);
    root::<v1::HomeResult>(&mut generator);
    root::<v1::Refusal>(&mut generator);
    root::<delivery::Open>(&mut generator);
    root::<delivery::Next>(&mut generator);
    root::<delivery::Item>(&mut generator);
    root::<delivery::Receipt>(&mut generator);
    root::<delivery::Close>(&mut generator);
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://github.com/AlterMundi/DaimonApp/dashboard/contracts/gateway-client-v1.json",
        "title": "Gateway client API v1",
        "description": "One schema for web Conversation, Holodeck and TeleDaimon clients and for the scoped Home publisher. Paths are versioned under /api/gateway/v1. Generated from crates/daimon-client/src/v1.rs.",
        "$defs": generator.take_definitions(true),
    })
}

fn root<T: JsonSchema>(generator: &mut SchemaGenerator) {
    generator.subschema_for::<T>();
}
