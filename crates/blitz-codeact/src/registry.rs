use crate::{
    CodeActError, CodeActFailure, FailureFields, Language,
    declarations::{one_line, parameter_list, type_of},
    error::did_you_mean,
};
use blitz_protocol::{Error, Sha256Digest, compact_json};
use jsonschema::{Validator, error::ValidationErrorKind, paths::LocationSegment};
use schemars::{JsonSchema, Schema, generate::SchemaSettings};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Number, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    future::Future,
    pin::Pin,
};

/// A boxed handler invocation. Dropping it cancels the call.
pub type MethodFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Value, CodeActError>> + Send>>;
type Handler<C> = Box<dyn Fn(Value, C) -> MethodFuture + Send + Sync>;

/// One SDK function.
///
/// By constructing it, the operator asserts that the handler has no side effects.
/// There is no write variant, so a mutating operation cannot be declared as one.
pub struct ReadMethod<C> {
    summary: String,
    example: String,
    input: Value,
    output: Value,
    validate_input: Validator,
    validate_output: Validator,
    handler: Handler<C>,
}

impl<C: Send + 'static> ReadMethod<C> {
    /// Define a function by its Rust types. Unknown argument fields are refused
    /// unless `I` allows additional properties explicitly.
    ///
    /// `example` is a one-line program that calls the function. The registry
    /// checks it. `C` is trusted application context supplied by the host.
    ///
    /// # Errors
    /// Fails if `I` is not an object or a schema is not usable.
    pub fn new<I, O, F, R>(
        summary: &str,
        example: &str,
        handler: F,
    ) -> std::result::Result<Self, Error>
    where
        I: JsonSchema + DeserializeOwned,
        O: JsonSchema + Serialize,
        F: Fn(I, C) -> R + Send + Sync + 'static,
        R: Future<Output = std::result::Result<O, CodeActError>> + Send + 'static,
    {
        let mut input = schema_of::<I>(false);
        if let Value::Object(schema) = &mut input {
            schema.entry("additionalProperties").or_insert(json!(false));
        }
        Self::from_schemas(
            summary,
            example,
            input,
            schema_of::<O>(true),
            move |args, context| {
                // The schema was checked already; a stricter `Deserialize` may still refuse.
                let call = serde_json::from_value::<I>(args)
                    .map(|input| handler(input, context))
                    .map_err(|_| CodeActError::new("invalid_argument", "Invalid input"));
                Box::pin(async move { Ok(serde_json::to_value(call?.await?)?) })
            },
        )
    }

    /// Define a function by JSON Schemas known only at run time, for example from
    /// another catalog. Schemas are used as they are, without remote references.
    ///
    /// # Errors
    /// Fails if `input` does not describe an object or a schema is not usable.
    pub fn from_schemas(
        summary: &str,
        example: &str,
        input: Value,
        output: Value,
        handler: impl Fn(Value, C) -> MethodFuture + Send + Sync + 'static,
    ) -> std::result::Result<Self, Error> {
        if input["type"] != "object" {
            return Err(Error::new("invalid_schema"));
        }
        Ok(Self {
            summary: summary.into(),
            example: example.into(),
            validate_input: validator(&input)?,
            validate_output: validator(&output)?,
            input,
            output,
            handler: Box::new(handler),
        })
    }

    async fn invoke(
        &self,
        args: Value,
        context: C,
    ) -> std::result::Result<Value, Box<CodeActFailure>> {
        let args = if args.is_null() { json!({}) } else { args };
        if let Some(refused) = argument_failure(&self.validate_input, &self.input, &args) {
            return Err(Box::new(refused));
        }
        let value = (self.handler)(args, context)
            .await
            .map_err(|error| Box::new(error.0))?;
        if self.validate_output.is_valid(&value) {
            return Ok(value);
        }
        Err(Box::new(CodeActFailure::new(
            "invalid_output",
            "The SDK function returned an invalid result",
            FailureFields {
                hint: Some("This is a server defect; do not retry with the same input.".into()),
                ..Default::default()
            },
        )))
    }
}

struct NoFetch;

impl jsonschema::Retrieve for NoFetch {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> std::result::Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external schema retrieval is disabled".into())
    }
}

fn validator(schema: &Value) -> std::result::Result<Validator, Error> {
    jsonschema::draft202012::options()
        .with_retriever(NoFetch)
        .build(schema)
        .map_err(|_| Error::new("invalid_schema"))
}

/// Inline schema without details that only describe the Rust type.
fn schema_of<T: JsonSchema>(output: bool) -> Value {
    let settings = SchemaSettings::draft2020_12().with(|settings| {
        settings.inline_subschemas = true;
        settings.meta_schema = None;
    });
    let settings = if output {
        settings.for_serialize()
    } else {
        settings.for_deserialize()
    };
    let mut schema = settings
        .with_transform(schemars::transform::RecursiveTransform(neutral))
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    integral_numbers(&mut schema);
    schema
}

fn neutral(schema: &mut Schema) {
    schema.remove("title");
    let numeric = |kind: &Value| kind == "integer" || kind == "number";
    if schema.get("type").is_some_and(|kind| {
        numeric(kind)
            || kind
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(numeric))
    }) {
        // `uint32` and similar names are not JSON Schema formats.
        schema.remove("format");
    }
}

/// `1.0` becomes `1`, the only spelling that every language gives this number.
fn integral_numbers(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            if let Some(integer) = number
                .as_f64()
                .filter(|float| float.fract() == 0.0 && float.abs() < 1e15)
                .and_then(|float| format!("{float:.0}").parse::<i64>().ok())
            {
                *number = Number::from(integer);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(integral_numbers),
        Value::Object(map) => map.values_mut().for_each(integral_numbers),
        _ => {}
    }
}

fn argument_failure(validator: &Validator, schema: &Value, args: &Value) -> Option<CodeActFailure> {
    let mut first = None;
    for error in validator.iter_errors(args) {
        // A misspelled field also reports the correct one as missing; explain the typo.
        if matches!(
            error.kind(),
            ValidationErrorKind::AdditionalProperties { .. }
        ) {
            first = Some(error);
            break;
        }
        first.get_or_insert(error);
    }
    let error = first?;
    let mut path: Vec<String> = error
        .instance_path()
        .into_iter()
        .map(|segment| match segment {
            LocationSegment::Property(name) => name.into_owned(),
            LocationSegment::Index(index) => index.to_string(),
        })
        .collect();
    let mut options = None;
    match error.kind() {
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            let key = unexpected.first().cloned().unwrap_or_default();
            if path.is_empty() {
                options = schema["properties"]
                    .as_object()
                    .map(|properties| properties.keys().cloned().collect::<Vec<_>>());
            }
            let hint = options
                .as_ref()
                .and_then(|options| did_you_mean(&key, options))
                .unwrap_or_else(|| "Remove the unrecognized field.".into());
            path.push(key);
            return Some(CodeActFailure::new(
                "invalid_argument",
                "Unrecognized input field",
                FailureFields {
                    invalid_field: Some(path.join(".")),
                    valid_options: options,
                    hint: Some(hint),
                    ..Default::default()
                },
            ));
        }
        ValidationErrorKind::Required { property } => {
            path.push(property.as_str().unwrap_or_default().into());
        }
        ValidationErrorKind::Enum {
            options: Value::Array(values),
        } => {
            let text = |value: &Value| value.as_str().map_or_else(|| value.to_string(), Into::into);
            options = Some(values.iter().map(text).collect());
        }
        _ => {}
    }
    Some(CodeActFailure::new(
        "invalid_argument",
        // Without the received value, which may be long or sensitive.
        &error.masked().to_string(),
        FailureFields {
            hint: path
                .is_empty()
                .then(|| "Pass exactly one object argument.".into()),
            invalid_field: (!path.is_empty()).then(|| path.join(".")),
            valid_options: options,
            ..Default::default()
        },
    ))
}

/// A group of SDK functions.
pub struct Namespace<C> {
    description: String,
    methods: BTreeMap<String, ReadMethod<C>>,
}

impl<C> Namespace<C> {
    /// A namespace without functions yet; a registry refuses an empty one.
    #[must_use]
    pub fn new(description: &str) -> Self {
        Self {
            description: one_line(description),
            methods: BTreeMap::new(),
        }
    }

    /// Add a function. A repeated name replaces the earlier function.
    #[must_use]
    pub fn method(mut self, name: &str, method: ReadMethod<C>) -> Self {
        self.methods.insert(name.into(), method);
        self
    }
}

struct Symbol<C> {
    method: ReadMethod<C>,
    signature: String,
    declaration: String,
}

/// Immutable SDK definition. Its help and digest do not depend on definition order.
pub struct Registry<C> {
    root: String,
    digest: Sha256Digest,
    descriptions: BTreeMap<String, String>,
    bindings: BTreeMap<String, BTreeSet<String>>,
    symbols: BTreeMap<String, Symbol<C>>,
}

const RESERVED: &str = " constructor __defineGetter__ __defineSetter__ hasOwnProperty __lookupGetter__ __lookupSetter__ isPrototypeOf propertyIsEnumerable toString valueOf __proto__ toLocaleString prototype then arguments await break case catch class const continue debugger default delete do else enum eval export extends false finally for function if implements import in instanceof interface let new null package private protected public return static super switch this throw true try typeof var void while with yield ";

fn check_name(name: &str) -> std::result::Result<(), Error> {
    if name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !RESERVED.contains(&format!(" {name} "))
    {
        Ok(())
    } else {
        Err(Error::new("invalid_name"))
    }
}

impl<C> Registry<C> {
    /// Build a registry. `root` is the global that programs use, such as `sdk` in
    /// `sdk.notes.search(...)`.
    ///
    /// # Errors
    /// Fails for an invalid name, an empty registry or namespace, or an example
    /// that is not a valid one-line program calling its own function.
    pub fn new<N: Into<String>>(
        root: &str,
        namespaces: impl IntoIterator<Item = (N, Namespace<C>)>,
    ) -> std::result::Result<Self, Error> {
        check_name(root)?;
        let namespaces: BTreeMap<String, Namespace<C>> = namespaces
            .into_iter()
            .map(|(name, namespace)| (name.into(), namespace))
            .collect();
        let mut descriptions = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        let mut symbols = BTreeMap::new();
        for (namespace, definition) in namespaces {
            check_name(&namespace)?;
            if definition.methods.is_empty() {
                return Err(Error::new("empty_namespace"));
            }
            let mut names = BTreeSet::new();
            for (name, method) in definition.methods {
                check_name(&name)?;
                let types = format!(
                    "{}: Promise<{}>",
                    parameter_list(&method.input),
                    type_of(&method.output)
                );
                let symbol = format!("{root}.{namespace}.{name}");
                let entry = Symbol {
                    signature: format!("{symbol}{types}"),
                    declaration: format!(
                        "  /** {} */\n  function {name}{types};\n  // {}",
                        one_line(&method.summary),
                        method.example
                    ),
                    method,
                };
                symbols.insert(symbol, entry);
                names.insert(name);
            }
            descriptions.insert(namespace.clone(), definition.description);
            bindings.insert(namespace, names);
        }
        if bindings.is_empty() {
            return Err(Error::new("empty_registry"));
        }
        let digest = digest(root, &bindings, &descriptions, &symbols)?;
        let registry = Self {
            root: root.into(),
            digest,
            descriptions,
            bindings,
            symbols,
        };
        for (symbol, Symbol { method, .. }) in &registry.symbols {
            let example = &method.example;
            if example.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
                || !example.contains(&format!("{symbol}("))
                || registry.prepare(example, Language::Ts).is_err()
            {
                return Err(Error::new("invalid_example"));
            }
        }
        Ok(registry)
    }

    /// The global identifier of the SDK.
    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Digest of names, descriptions, examples and complete schemas.
    #[must_use]
    pub fn catalog_digest(&self) -> &Sha256Digest {
        &self.digest
    }

    /// Function names by namespace: the complete surface a program can reach.
    #[must_use]
    pub fn bindings(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.bindings
    }

    /// Every symbol with its TypeScript signature, sorted by symbol.
    pub fn signatures(&self) -> impl Iterator<Item = (&str, &str)> {
        self.symbols
            .iter()
            .map(|(symbol, entry)| (symbol.as_str(), entry.signature.as_str()))
    }

    /// One line per namespace.
    #[must_use]
    pub fn index(&self) -> String {
        let mut text = String::new();
        for (name, methods) in &self.bindings {
            let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
            let separator = if text.is_empty() { "" } else { "\n" };
            let _ = write!(
                text,
                "{separator}{name}({}): {}",
                methods.join(","),
                self.descriptions[name]
            );
        }
        text
    }

    pub(crate) fn has_method(&self, namespace: &str, method: &str) -> bool {
        self.bindings
            .get(namespace)
            .is_some_and(|methods| methods.contains(method))
    }

    pub(crate) fn declarations(&self, namespace: &str, only: Option<&BTreeSet<&str>>) -> String {
        let body: Vec<&str> = self.bindings[namespace]
            .iter()
            .filter(|name| only.is_none_or(|only| only.contains(name.as_str())))
            .map(|name| {
                self.symbols[&format!("{}.{namespace}.{name}", self.root)]
                    .declaration
                    .as_str()
            })
            .collect();
        format!(
            "declare namespace {}.{namespace} {{\n{}\n}}",
            self.root,
            body.join("\n")
        )
    }

    /// The error for a symbol that does not exist, with the nearest names.
    #[must_use]
    pub fn unknown_symbol(&self, symbol: &str) -> CodeActFailure {
        let namespace = symbol.split('.').nth(1).unwrap_or_default();
        let prefix = format!("{}.{namespace}", self.root);
        let (options, wanted): (Vec<String>, &str) = match self.bindings.get(namespace) {
            Some(methods) => (
                methods
                    .iter()
                    .map(|name| format!("{prefix}.{name}"))
                    .collect(),
                symbol,
            ),
            None => (
                self.bindings
                    .keys()
                    .map(|name| format!("{}.{name}", self.root))
                    .collect(),
                &prefix,
            ),
        };
        let hint = did_you_mean(wanted, &options)
            .unwrap_or_else(|| "Request help for a namespace to see its functions.".into());
        CodeActFailure::new(
            "unknown_symbol",
            &format!("{symbol} is not part of this read-only SDK"),
            FailureFields {
                symbol: Some(symbol.into()),
                valid_options: Some(options),
                hint: Some(hint),
                ..Default::default()
            },
        )
    }
}

impl<C: Send + 'static> Registry<C> {
    /// Validate and dispatch one call; `null` arguments mean none.
    ///
    /// # Errors
    /// Returns a failure for the model. Unexpected handler errors have a fixed message.
    pub async fn invoke(
        &self,
        symbol: &str,
        args: Value,
        context: C,
    ) -> std::result::Result<Value, Box<CodeActFailure>> {
        let Some(entry) = self.symbols.get(symbol) else {
            return Err(Box::new(self.unknown_symbol(symbol)));
        };
        entry.method.invoke(args, context).await.map_err(|error| {
            Box::new(CodeActFailure {
                symbol: Some(symbol.into()),
                expected_signature: Some(entry.signature.clone()),
                hint: error
                    .hint
                    .or_else(|| Some(format!("Example: {}", entry.method.example))),
                ..*error
            })
        })
    }
}

fn digest<C>(
    root: &str,
    bindings: &BTreeMap<String, BTreeSet<String>>,
    descriptions: &BTreeMap<String, String>,
    symbols: &BTreeMap<String, Symbol<C>>,
) -> std::result::Result<Sha256Digest, Error> {
    let namespaces: Vec<Value> = bindings
        .keys()
        .map(|name| json!({"name": name, "description": descriptions[name]}))
        .collect();
    let symbols: Vec<Value> = symbols
        .iter()
        .map(
            |(
                symbol,
                Symbol {
                    method, signature, ..
                },
            )| {
                json!({
                    "symbol": symbol,
                    "signature": signature,
                    "summary": method.summary,
                    "example": method.example,
                    "input": method.input,
                    "output": method.output,
                })
            },
        )
        .collect();
    let mut catalog = Map::new();
    catalog.insert("version".into(), json!(1));
    catalog.insert("root".into(), json!(root));
    catalog.insert("namespaces".into(), Value::Array(namespaces));
    catalog.insert("symbols".into(), Value::Array(symbols));
    Ok(Sha256Digest::of(&compact_json(&Value::Object(catalog))?))
}
