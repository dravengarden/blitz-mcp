use crate::{
    CodeActFailure, FailureFields, Registry,
    budget::{Budget, Budgeted},
    declarations::is_space,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex, PoisonError};
use swc_common::{
    FileName, SourceMap, Spanned,
    errors::{DiagnosticBuilder, Emitter, Handler},
    sync::Lrc,
};
use swc_ecma_ast::EsVersion;
use swc_ecma_parser::{EsSyntax, Parser, StringInput, Syntax, TsSyntax, lexer::Lexer};
use swc_ts_fast_strip::{ErrorCode, Options, operate};

/// Larger programs are refused, which also bounds the parser's stack.
pub const MAX_PROGRAM_BYTES: usize = 64 * 1024;

const MAX_NESTING: i32 = 256;
const FUNCTION: &str = "async function program() {\n";
const USE_SDK: &str =
    "Programs can only call the SDK; they have no module, host, network or file access.";
const NO_EVAL: &str = "Dynamic code generation is disabled.";
const NO_TIMERS: &str = "Timers are not available; await SDK calls directly.";
pub(crate) const BODY: &str =
    "Send a function body: statements with top-level await and a final return.";

/// Language of a submitted program.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// TypeScript whose types can be erased.
    #[default]
    Ts,
    /// JavaScript.
    Js,
}

impl<C> Registry<C> {
    /// Erase types and refuse predictable mistakes before a program runs. Returns
    /// the JavaScript body of an async function.
    ///
    /// This is feedback for the model, not a security boundary. It blocks for
    /// milliseconds, or for up to about a second if a program is hostile.
    ///
    /// # Errors
    /// Refuses syntax errors, forbidden names and unknown SDK symbols.
    pub fn prepare(&self, code: &str, language: Language) -> Result<String, Box<CodeActFailure>> {
        if code.len() > MAX_PROGRAM_BYTES {
            return Err(refuse(
                "invalid_request",
                &format!("code exceeds {MAX_PROGRAM_BYTES} bytes"),
                FailureFields {
                    invalid_field: Some("code".into()),
                    ..Default::default()
                },
            ));
        }
        if nested_too_deeply(&mask(code)) {
            return Err(too_complex());
        }
        let source = match language {
            Language::Js => code.into(),
            Language::Ts => match on_large_stack(|| strip(code)) {
                Ok(source) => source,
                Err(invalid) => return Err(forbidden(&mask(code)).unwrap_or(invalid)),
            },
        };
        let masked = mask(&source);
        if let Some(denied) = forbidden(&masked) {
            return Err(denied);
        }
        if let Some(mut invalid) = on_large_stack(|| parse_failure(&source)) {
            // Stripping alone accepts a program that closes its wrapper.
            if language == Language::Js
                && on_large_stack(|| strip(code).is_ok_and(|js| parse_failure(&js).is_none()))
            {
                invalid.hint = Some("This looks like TypeScript; set language to \"ts\".".into());
            }
            return Err(invalid);
        }
        match self.unknown_access(&masked) {
            Some(symbol) => Err(Box::new(self.unknown_symbol(&symbol))),
            None => Ok(source),
        }
    }

    /// The first `root.namespace[.method]` that is not in the SDK.
    fn unknown_access(&self, masked: &[char]) -> Option<String> {
        let mut at = 0;
        while at < masked.len() {
            if !is_word(masked[at]) {
                at += 1;
                continue;
            }
            let start = at;
            at = word_end(masked, at);
            // Not a property of another object, but possibly spread.
            let before = &masked[..start];
            if (before.ends_with(&['.']) && !before.ends_with(&['.', '.', '.']))
                || !masked[start..at].iter().copied().eq(self.root().chars())
            {
                continue;
            }
            let Some((namespace, end)) = member(masked, at) else {
                continue;
            };
            at = end;
            let method = member(masked, at);
            let known = match &method {
                Some((method, _)) => self.has_method(&namespace, method),
                None => self.bindings().contains_key(&namespace),
            };
            if !known {
                let mut symbol = format!("{}.{namespace}", self.root());
                // An unknown namespace is reported with the called function, too.
                if let Some((method, _)) = method {
                    symbol.push('.');
                    symbol.push_str(&method);
                }
                return Some(symbol);
            }
            if let Some((_, end)) = method {
                at = end;
            }
        }
        None
    }
}

fn refuse(code: &str, message: &str, fields: FailureFields) -> Box<CodeActFailure> {
    Box::new(CodeActFailure::new(code, message, fields))
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn word_end(text: &[char], from: usize) -> usize {
    text[from..]
        .iter()
        .position(|c| !is_word(*c))
        .map_or(text.len(), |length| from + length)
}

fn skip_space(text: &[char], from: usize) -> usize {
    text[from..]
        .iter()
        .position(|c| !is_space(*c))
        .map_or(text.len(), |length| from + length)
}

/// A `.name` or `?.name` access at `from`, with the offset after it.
fn member(text: &[char], from: usize) -> Option<(String, usize)> {
    let mut at = skip_space(text, from);
    if text.get(at) == Some(&'?') {
        at += 1;
    }
    if text.get(at) != Some(&'.') {
        return None;
    }
    at = skip_space(text, at + 1);
    let end = word_end(text, at);
    (end > at && !text[at].is_ascii_digit()).then(|| (text[at..end].iter().collect(), end))
}

/// What precedes a token, as far as it decides whether `/` starts a regular expression.
#[derive(Clone, Copy, PartialEq)]
enum Last {
    /// Start of the program or punctuation after which an expression begins.
    Operator,
    /// The end of an expression.
    Operand,
}

/// Blank the contents of literals and comments, preserving offsets and lines.
fn mask(source: &str) -> Vec<char> {
    let mut mask = Mask {
        out: source.chars().collect(),
        text: source.chars().collect(),
        braces: Vec::new(),
    };
    mask.run();
    mask.out
}

struct Mask {
    text: Vec<char>,
    out: Vec<char>,
    /// Open braces; true for one that belongs to a template literal.
    braces: Vec<bool>,
}

impl Mask {
    fn blank(&mut self, from: usize, to: usize) {
        let to = to.min(self.out.len());
        for c in self.out.get_mut(from..to).into_iter().flatten() {
            if *c != '\n' {
                *c = ' ';
            }
        }
    }

    /// Continue a template literal; returns the next offset and what precedes it.
    fn template(&mut self, from: usize) -> (usize, Last) {
        let mut at = from;
        while at < self.text.len() {
            match self.text[at] {
                '\\' => at += 2,
                '`' => {
                    self.blank(from, at);
                    return (at + 1, Last::Operand);
                }
                '$' if self.text.get(at + 1) == Some(&'{') => {
                    self.blank(from, at);
                    self.braces.push(true);
                    return (at + 2, Last::Operator);
                }
                _ => at += 1,
            }
        }
        self.blank(from, at);
        (at, Last::Operator)
    }

    fn comment_end(&self, from: usize) -> usize {
        let text = &self.text;
        if text[from + 1] == '/' {
            let end = text[from..]
                .iter()
                .position(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
            return end.map_or(text.len(), |length| from + length);
        }
        let body = from + 2;
        text[body..]
            .windows(2)
            .position(|pair| pair == ['*', '/'])
            .map_or(text.len(), |length| body + length + 2)
    }

    /// Offset of the closing delimiter of a string or regular expression.
    fn literal_end(&self, from: usize, quote: char) -> usize {
        let mut at = from + 1;
        let mut in_class = false;
        while let Some(&c) = self.text.get(at) {
            if c == '\n' || (c == quote && !in_class) {
                break;
            }
            if quote == '/' && (c == '[' || c == ']') {
                in_class = c == '[';
            }
            at += if c == '\\' { 2 } else { 1 };
        }
        at
    }

    fn run(&mut self) {
        let mut last = Last::Operator;
        let mut at = 0;
        while let Some(&c) = self.text.get(at) {
            let next = self.text.get(at + 1).copied();
            match c {
                _ if is_space(c) => at += 1,
                '/' if matches!(next, Some('/' | '*')) => {
                    let end = self.comment_end(at);
                    self.blank(at, end);
                    at = end;
                }
                '`' => (at, last) = self.template(at + 1),
                '\'' | '"' => {
                    let end = self.literal_end(at, c);
                    self.blank(at + 1, end);
                    at = end + 1;
                    last = Last::Operand;
                }
                '/' if last == Last::Operator => {
                    let end = self.literal_end(at, c);
                    self.blank(at + 1, end);
                    at = end + 1;
                    last = Last::Operand;
                }
                _ if is_word(c) => {
                    let end = word_end(&self.text, at);
                    let word: String = self.text[at..end].iter().collect();
                    last = match word.as_str() {
                        "return" | "typeof" | "case" | "in" | "of" | "delete" | "void"
                        | "throw" | "new" | "do" | "else" | "await" | "yield" | "instanceof" => {
                            Last::Operator
                        }
                        _ => Last::Operand,
                    };
                    at = end;
                }
                '}' if self.braces.pop() == Some(true) => (at, last) = self.template(at + 1),
                _ => {
                    if c == '{' {
                        self.braces.push(false);
                    }
                    last = if matches!(c, ')' | ']' | '}') {
                        Last::Operand
                    } else {
                        Last::Operator
                    };
                    at += 1;
                }
            }
        }
    }
}

fn denied_global(name: &str) -> Option<&'static str> {
    Some(match name {
        "import" | "require" | "process" | "fetch" | "WebAssembly" => USE_SDK,
        "export" => "Return the result instead of exporting it.",
        "eval" | "Function" => NO_EVAL,
        "globalThis" => "Use local variables and the SDK root object.",
        "console" => "Return the data you need; there is no console.",
        "setTimeout" | "setInterval" => NO_TIMERS,
        _ => return None,
    })
}

fn forbidden(masked: &[char]) -> Option<Box<CodeActFailure>> {
    let report = |at: usize, name: &str, hint: &str| {
        let line = 1 + masked[..at].iter().filter(|c| **c == '\n').count();
        Some(refuse(
            "forbidden_syntax",
            &format!("{name} is not allowed (line {line})"),
            FailureFields {
                symbol: Some(name.into()),
                hint: Some(hint.into()),
                ..Default::default()
            },
        ))
    };
    let mut at = 0;
    while at < masked.len() {
        if masked[at] == '\\' {
            return report(
                at,
                "Escaped identifier",
                "Write identifiers without escapes.",
            );
        }
        if !is_word(masked[at]) || masked[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let start = at;
        at = word_end(masked, at);
        let name: String = masked[start..at].iter().collect();
        if name == "constructor" || name == "__proto__" {
            return report(
                start,
                &name,
                "Prototype and constructor access is disabled.",
            );
        }
        let Some(hint) = denied_global(&name) else {
            continue;
        };
        let end = masked[..start]
            .iter()
            .rposition(|c| !is_space(*c))
            .map_or(0, |last| last + 1);
        let before = &masked[..end];
        let property = before.ends_with(&['.']) && !before.ends_with(&['.', '.', '.']);
        let key = masked.get(skip_space(masked, at)) == Some(&':')
            && matches!(before.last(), Some('{' | ','));
        if !property && !key {
            return report(start, &name, hint);
        }
    }
    None
}

/// Run the recursive parser where deep nesting cannot overflow the caller's stack.
fn on_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("a parser thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}
/// Address space only: pages are committed when a program needs them.
const STACK_BYTES: usize = 512 * 1024 * 1024;

fn syntax_failure(message: &str) -> Box<CodeActFailure> {
    refuse(
        "syntax_error",
        message,
        FailureFields {
            hint: Some(BODY.into()),
            ..Default::default()
        },
    )
}

/// A program that a parser cannot handle in reasonable space or time.
pub(crate) fn too_complex() -> Box<CodeActFailure> {
    refuse(
        "syntax_error",
        "The program is too deeply nested or too complex to parse",
        FailureFields {
            hint: Some("Split it into simpler statements with intermediate variables.".into()),
            ..Default::default()
        },
    )
}

fn nested_too_deeply(masked: &[char]) -> bool {
    let mut depth = 0_i32;
    masked.iter().any(|c| {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        depth > MAX_NESTING
    })
}

/// Parse with a bound on the work, which backtracking can make exponential.
fn parse(source: String, syntax: Syntax) -> Result<(), Box<CodeActFailure>> {
    let map = SourceMap::default();
    let budget = Budget::for_source(&source);
    let file = map.new_source_file(FileName::Anon.into(), source);
    let lexer = Lexer::new(syntax, EsVersion::latest(), StringInput::from(&*file), None);
    let mut parser = Parser::new_from(Budgeted::new(lexer, budget.clone()));
    let parsed = parser.parse_script();
    let error = parser.take_errors().into_iter().next().or(parsed.err());
    if budget.is_spent() {
        return Err(too_complex());
    }
    match error {
        None => Ok(()),
        Some(error) => {
            // The program starts on the second line of its wrapper.
            let line = map.lookup_char_pos(error.span_lo()).line - 1;
            let message = error.kind().msg();
            Err(syntax_failure(&format!("{message} (line {line})")))
        }
    }
}

fn parse_failure(source: &str) -> Option<Box<CodeActFailure>> {
    // Both forms must parse, so a program cannot close the wrapper that holds it.
    [
        format!("(async () => {{\"use strict\";\n{source}\n}})"),
        format!("{FUNCTION}{source}\n}}"),
    ]
    .into_iter()
    .find_map(|wrapped| parse(wrapped, Syntax::Es(EsSyntax::default())).err())
}

/// Keeps the first message; the default emitters print to stderr.
#[derive(Clone, Default)]
struct FirstMessage(Arc<Mutex<Option<String>>>);

impl Emitter for FirstMessage {
    fn emit(&mut self, diagnostic: &mut DiagnosticBuilder<'_>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| diagnostic.message());
    }
}

fn strip(code: &str) -> Result<String, Box<CodeActFailure>> {
    let first = FirstMessage::default();
    let handler = Handler::with_emitter(true, false, Box::new(first.clone()));
    let options = Options {
        module: Some(false),
        ..Default::default()
    };
    let wrapped = format!("{FUNCTION}{code}\n}}");
    // The stripper has no limits of its own, but it parses in the same way.
    parse(
        wrapped.clone(),
        Syntax::Typescript(TsSyntax {
            decorators: true,
            ..Default::default()
        }),
    )?;
    let error = match operate(&Lrc::new(SourceMap::default()), &handler, wrapped, options) {
        Ok(output) => {
            let end = output.code.len() - 2;
            return Ok(output.code[FUNCTION.len()..end].into());
        }
        Err(error) => error,
    };
    let message = first
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .unwrap_or(error.message);
    Err(if matches!(error.code, ErrorCode::UnsupportedSyntax) {
        refuse(
            "unsupported_syntax",
            &message,
            FailureFields {
                hint: Some("Only erasable TypeScript is supported; avoid enum, namespace and parameter properties.".into()),
                ..Default::default()
            },
        )
    } else {
        syntax_failure(&message)
    })
}
