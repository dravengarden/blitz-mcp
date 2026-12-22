use serde::{Deserialize, Serialize};
use std::fmt;

const MAX_TEXT: usize = 500;
const MAX_OPTIONS: usize = 64;

/// Self-correcting error returned to the model. Every key is always serialized,
/// so that the shape is stable; fields that do not apply are null.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeActFailure {
    /// Lower snake case identifier of at most 64 characters.
    pub code: String,
    /// The SDK function, name or topic that was refused.
    pub symbol: Option<String>,
    /// Path of the request or argument field to change.
    pub invalid_field: Option<String>,
    /// One bounded line.
    pub message: String,
    /// Values or names that would be accepted.
    pub valid_options: Option<Vec<String>>,
    /// Signature of the called SDK function.
    pub expected_signature: Option<String>,
    /// What to do next.
    pub hint: Option<String>,
}

/// Optional parts of a [`CodeActFailure`].
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FailureFields {
    /// See [`CodeActFailure::symbol`].
    pub symbol: Option<String>,
    /// See [`CodeActFailure::invalid_field`].
    pub invalid_field: Option<String>,
    /// See [`CodeActFailure::valid_options`].
    pub valid_options: Option<Vec<String>>,
    /// See [`CodeActFailure::expected_signature`].
    pub expected_signature: Option<String>,
    /// See [`CodeActFailure::hint`].
    pub hint: Option<String>,
}

impl CodeActFailure {
    /// Build a failure. Text is cut to one line of 500 characters and the options
    /// to 64; an invalid `code` becomes `handler_error`.
    #[must_use]
    pub fn new(code: &str, message: &str, fields: FailureFields) -> Self {
        let valid = code.len() <= 64
            && code.starts_with(|c: char| c.is_ascii_lowercase())
            && code
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
        Self {
            code: if valid { code } else { "handler_error" }.into(),
            symbol: fields.symbol,
            invalid_field: fields.invalid_field,
            message: bounded_text(message),
            valid_options: fields.valid_options.map(|options| {
                options
                    .iter()
                    .take(MAX_OPTIONS)
                    .map(|option| bounded_text(option))
                    .collect()
            }),
            expected_signature: fields.expected_signature,
            hint: fields.hint.as_deref().map(bounded_text),
        }
    }
}

/// Return this from a handler to give the model an actionable error.
///
/// Every other error converts into a fixed `handler_error` without its text, so
/// that `?` cannot leak internal details. For that conversion to exist, this type
/// does not implement [`std::error::Error`] itself.
#[derive(Clone, Debug)]
pub struct CodeActError(pub(crate) CodeActFailure);

impl CodeActError {
    /// An error whose message the model may read.
    #[must_use]
    pub fn new(code: &str, message: &str) -> Self {
        Self(CodeActFailure::new(code, message, FailureFields::default()))
    }

    /// Add the argument to change, the accepted values or a hint.
    #[must_use]
    pub fn with(mut self, fields: FailureFields) -> Self {
        self.0 = CodeActFailure::new(&self.0.code, &self.0.message, fields);
        self
    }
}

impl fmt::Display for CodeActError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl<E: std::error::Error> From<E> for CodeActError {
    fn from(_: E) -> Self {
        Self::new("handler_error", "The SDK function failed")
    }
}

fn bounded_text(value: &str) -> String {
    let line = value.split(['\r', '\n']).next().unwrap_or_default();
    if line.chars().nth(MAX_TEXT).is_none() {
        return line.into();
    }
    line.chars().take(MAX_TEXT - 1).chain(['…']).collect()
}

pub(crate) fn first_chars(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}

fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let substituted = diagonal + usize::from(left != right);
            diagonal = row[j + 1];
            row[j + 1] = substituted.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// Deterministic nearest-name suggestion, if a typo is plausible.
pub(crate) fn did_you_mean(received: &str, options: &[String]) -> Option<String> {
    let wanted: Vec<char> = first_chars(received, 128).to_lowercase().chars().collect();
    let (score, best) = options
        .iter()
        .map(|option| {
            let name: Vec<char> = option.to_lowercase().chars().collect();
            (distance(&wanted, &name), option)
        })
        .min()?;
    (score <= (wanted.len() / 3).max(2)).then(|| format!("Did you mean `{best}`?"))
}
