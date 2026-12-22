//! A token source that ends early instead of letting a parser run without bound.
//!
//! The TypeScript parser tries alternatives and goes back. Nested type arguments
//! make that exponential in the length of the program, and a thread cannot be
//! stopped from outside.

use std::{cell::Cell, rc::Rc};
use swc_common::{BytePos, Span};
use swc_ecma_ast::EsVersion;
use swc_ecma_parser::{
    Context, SyntaxFlags,
    error::Error,
    input::Tokens,
    unstable::{Token, TokenAndSpan, TokenFlags, TokenValue},
};

/// Ordinary programs read each token once or twice.
const READS_PER_BYTE: usize = 16;
const MIN_READS: usize = 100_000;
/// Far above the limit for a program, whose brackets are counted more simply.
const MAX_DEPTH: usize = 1024;

#[derive(Clone)]
pub(crate) struct Budget(Rc<Cell<usize>>);

impl Budget {
    pub(crate) fn for_source(source: &str) -> Self {
        let reads = source.len() * READS_PER_BYTE;
        Self(Rc::new(Cell::new(reads.max(MIN_READS))))
    }

    pub(crate) fn is_spent(&self) -> bool {
        self.0.get() == 0
    }

    fn spend(&self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

#[derive(Clone)]
pub(crate) struct Budgeted<I> {
    inner: I,
    budget: Budget,
    depth: Depth,
}

/// Nesting as the parser sees it, unlike in the masked text.
#[derive(Clone, Copy, Default)]
pub(crate) struct Depth {
    brackets: usize,
    /// `<` in the current statement, since each may open type arguments.
    angles: usize,
}

impl<I: Tokens> Budgeted<I> {
    pub(crate) fn new(inner: I, budget: Budget) -> Self {
        Self {
            inner,
            budget,
            depth: Depth::default(),
        }
    }

    fn read(&mut self, read: impl FnOnce(&mut I) -> TokenAndSpan) -> TokenAndSpan {
        self.budget.spend();
        if !self.budget.is_spent() {
            let next = read(&mut self.inner);
            match next.token {
                Token::LParen | Token::LBracket | Token::LBrace | Token::DollarLBrace => {
                    self.depth.brackets += 1;
                }
                Token::RParen | Token::RBracket | Token::RBrace => {
                    self.depth.brackets = self.depth.brackets.saturating_sub(1);
                }
                Token::Lt => self.depth.angles += 1,
                Token::Semi => self.depth.angles = 0,
                _ => {}
            }
            if self.depth.brackets.max(self.depth.angles) <= MAX_DEPTH {
                return next;
            }
            self.budget.0.set(0);
        }
        // Every pending alternative now fails at once.
        let end = self.inner.end_pos();
        TokenAndSpan::new(Token::Eof, Span::new(end, end), false)
    }
}

impl<I: Tokens> Tokens for Budgeted<I> {
    type Checkpoint = (I::Checkpoint, Depth);

    fn checkpoint_save(&self) -> Self::Checkpoint {
        (self.inner.checkpoint_save(), self.depth)
    }
    fn checkpoint_load(&mut self, (inner, depth): Self::Checkpoint) {
        self.inner.checkpoint_load(inner);
        self.depth = depth;
    }
    fn try_load_lookahead(&mut self, (inner, depth): Self::Checkpoint) -> bool {
        let loaded = self.inner.try_load_lookahead(inner);
        if loaded {
            self.depth = depth;
        }
        loaded
    }

    fn first_token(&mut self) -> TokenAndSpan {
        self.read(I::first_token)
    }
    fn next_token(&mut self) -> TokenAndSpan {
        self.read(I::next_token)
    }
    fn scan_jsx_token(&mut self) -> TokenAndSpan {
        self.read(I::scan_jsx_token)
    }
    fn scan_jsx_open_el_terminal_token(&mut self) -> TokenAndSpan {
        self.read(I::scan_jsx_open_el_terminal_token)
    }
    fn rescan_jsx_open_el_terminal_token(&mut self, reset: BytePos) -> TokenAndSpan {
        self.read(|inner| inner.rescan_jsx_open_el_terminal_token(reset))
    }
    fn rescan_jsx_token(&mut self, reset: BytePos) -> TokenAndSpan {
        self.read(|inner| inner.rescan_jsx_token(reset))
    }
    fn rescan_type_gt(&mut self, span: Span) -> TokenAndSpan {
        self.read(|inner| inner.rescan_type_gt(span))
    }
    fn scan_jsx_identifier(&mut self, start: BytePos) -> TokenAndSpan {
        self.read(|inner| inner.scan_jsx_identifier(start))
    }
    fn scan_jsx_attribute_value(&mut self) -> TokenAndSpan {
        self.read(I::scan_jsx_attribute_value)
    }
    fn rescan_template_token(&mut self, start: BytePos, back_tick: bool) -> TokenAndSpan {
        self.read(|inner| inner.rescan_template_token(start, back_tick))
    }

    fn set_ctx(&mut self, ctx: Context) {
        self.inner.set_ctx(ctx);
    }
    fn ctx(&self) -> Context {
        self.inner.ctx()
    }
    fn ctx_mut(&mut self) -> &mut Context {
        self.inner.ctx_mut()
    }
    fn syntax(&self) -> SyntaxFlags {
        self.inner.syntax()
    }
    fn target(&self) -> EsVersion {
        self.inner.target()
    }
    fn read_string(&self, span: Span) -> &str {
        self.inner.read_string(span)
    }
    fn start_pos(&self) -> BytePos {
        self.inner.start_pos()
    }
    fn end_pos(&self) -> BytePos {
        self.inner.end_pos()
    }
    fn set_expr_allowed(&mut self, allow: bool) {
        self.inner.set_expr_allowed(allow);
    }
    fn set_next_regexp(&mut self, start: Option<BytePos>) {
        self.inner.set_next_regexp(start);
    }
    fn add_error(&mut self, error: Error) {
        self.inner.add_error(error);
    }
    fn add_module_mode_error(&mut self, error: Error) {
        self.inner.add_module_mode_error(error);
    }
    fn take_errors(&mut self) -> Vec<Error> {
        self.inner.take_errors()
    }
    fn take_script_module_errors(&mut self) -> Vec<Error> {
        self.inner.take_script_module_errors()
    }
    fn has_errors(&self) -> bool {
        self.inner.has_errors()
    }
    fn diagnostic_checkpoint_save(&self) -> (usize, usize) {
        self.inner.diagnostic_checkpoint_save()
    }
    fn diagnostic_checkpoint_load(&mut self, checkpoint: (usize, usize)) {
        self.inner.diagnostic_checkpoint_load(checkpoint);
    }
    fn set_defer_comments(&mut self, defer: bool) {
        self.inner.set_defer_comments(defer);
    }
    fn swap_defer_comments(&mut self, defer: bool) -> Option<bool> {
        self.inner.swap_defer_comments(defer)
    }
    fn finalize_comments(&mut self) {
        self.inner.finalize_comments();
    }
    fn update_token_flags(&mut self, update: impl FnOnce(&mut TokenFlags)) {
        self.inner.update_token_flags(update);
    }
    fn token_flags(&self) -> TokenFlags {
        self.inner.token_flags()
    }
    fn clone_token_value(&self) -> Option<TokenValue> {
        self.inner.clone_token_value()
    }
    fn take_token_value(&mut self) -> Option<TokenValue> {
        self.inner.take_token_value()
    }
    fn get_token_value(&self) -> Option<&TokenValue> {
        self.inner.get_token_value()
    }
    fn set_token_value(&mut self, value: Option<TokenValue>) {
        self.inner.set_token_value(value);
    }
}
