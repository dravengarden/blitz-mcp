use crate::{
    CodeActFailure, FailureFields, Registry,
    declarations::is_space,
    error::{did_you_mean, first_chars},
};
use blitz_protocol::Sha256Digest;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Documentation for the requested topics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HelpDocument {
    /// Changes exactly when the documented SDK changes; reuse cached help while it matches.
    pub catalog_digest: Sha256Digest,
    /// The topics that `text` covers, in order.
    pub topics: Vec<String>,
    /// Compact TypeScript declarations with one example per function.
    pub text: String,
}

impl<C> Registry<C> {
    /// `index`, a namespace, an exact symbol (`notes.search` or
    /// `sdk.notes.search`) or a comma-separated batch; `None` is `index`.
    ///
    /// # Errors
    /// One unknown topic fails the batch, with the nearest names.
    pub fn help(&self, query: Option<&str>) -> Result<HelpDocument, Box<CodeActFailure>> {
        let query = first_chars(query.unwrap_or("index"), 4096);
        let requested: Vec<&str> = query
            .split(',')
            .map(|topic| topic.trim_matches(is_space))
            .filter(|topic| !topic.is_empty())
            .collect();
        let prefix = format!("{}.", self.root());
        // `None` selects the whole namespace.
        let mut selected: BTreeMap<&str, Option<BTreeSet<&str>>> = BTreeMap::new();
        let mut index = requested.is_empty();
        for topic in &requested {
            if *topic == "index" {
                index = true;
                continue;
            }
            let local = topic.strip_prefix(&prefix).unwrap_or(topic);
            if self.bindings().contains_key(local) {
                selected.insert(local, None);
                continue;
            }
            match local.split_once('.') {
                Some((namespace, method)) if self.has_method(namespace, method) => {
                    if let Some(methods) = selected
                        .entry(namespace)
                        .or_insert_with(|| Some(BTreeSet::new()))
                    {
                        methods.insert(method);
                    }
                }
                _ => return Err(Box::new(self.unknown_topic(topic, local))),
            }
        }
        let mut topics = Vec::new();
        let mut parts = Vec::new();
        if index {
            topics.push("index".into());
            parts.push(format!(
                "// {prefix}<namespace>.<function>(input); read-only. Send a function body and return JSON data.\n{}",
                self.index()
            ));
        }
        for (namespace, methods) in selected {
            match &methods {
                None => topics.push(namespace.into()),
                Some(methods) => {
                    topics.extend(methods.iter().map(|name| format!("{namespace}.{name}")));
                }
            }
            parts.push(self.declarations(namespace, methods.as_ref()));
        }
        Ok(HelpDocument {
            catalog_digest: self.catalog_digest().clone(),
            topics,
            text: parts.join("\n"),
        })
    }

    fn unknown_topic(&self, topic: &str, local: &str) -> CodeActFailure {
        let namespace = local.split('.').next().unwrap_or_default();
        let options: Vec<String> = match self.bindings().get(namespace) {
            Some(methods) => methods
                .iter()
                .map(|method| format!("{namespace}.{method}"))
                .collect(),
            None => std::iter::once("index")
                .chain(self.bindings().keys().map(String::as_str))
                .map(Into::into)
                .collect(),
        };
        let hint = did_you_mean(local, &options)
            .unwrap_or_else(|| "Use index to list all namespaces.".into());
        CodeActFailure::new(
            "unknown_topic",
            "Unknown help topic",
            FailureFields {
                invalid_field: Some("help".into()),
                symbol: Some(first_chars(topic, 128)),
                valid_options: Some(options),
                hint: Some(hint),
                ..Default::default()
            },
        )
    }
}
