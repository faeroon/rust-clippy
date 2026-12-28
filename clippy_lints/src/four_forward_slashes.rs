use clippy_utils::diagnostics::span_lint_and_then;
use clippy_utils::source::{HasSourceMap as _, SpanExt as _};
use itertools::Itertools as _;
use rustc_ast::AttrStyle;
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_errors::Applicability;
use rustc_hir::Item;
use rustc_lint::{LateContext, LateLintPass, LintContext as _};
use rustc_lint_defs::impl_lint_pass;
use rustc_span::{BytePos, SourceFileAndLine, Span};
use std::borrow::Cow;
use std::ops::Range;

declare_clippy_lint! {
    /// ### What it does
    /// Checks for outer doc comments written with 4 forward slashes (`////`).
    ///
    /// ### Why is this bad?
    /// This is (probably) a typo, and results in it not being a doc comment; just a regular
    /// comment.
    ///
    /// ### Example
    /// ```no_run
    /// //// My amazing data structure
    /// pub struct Foo {
    ///     // ...
    /// }
    /// ```
    ///
    /// Use instead:
    /// ```no_run
    /// /// My amazing data structure
    /// pub struct Foo {
    ///     // ...
    /// }
    /// ```
    #[clippy::version = "1.73.0"]
    pub FOUR_FORWARD_SLASHES,
    suspicious,
    "comments with 4 forward slashes (`////`) likely intended to be doc comments (`///`)"
}

impl_lint_pass!(FourForwardSlashes => [FOUR_FORWARD_SLASHES]);

#[derive(Default)]
pub struct FourForwardSlashes {
    last_checked_line: Option<Range<BytePos>>,
}

struct BadDocComment<'a> {
    original: Cow<'a, str>,
    span: Span,
    sugg_range: Range<usize>,
}

impl BadDocComment<'_> {
    fn suggestion(&self) -> &str {
        &self.original[self.sugg_range.clone()]
    }
}

impl<'tcx> LateLintPass<'tcx> for FourForwardSlashes {
    fn check_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx Item<'tcx>) {
        if item.span.from_expansion()
            || self
                .last_checked_line
                .as_ref()
                .is_some_and(|line| line.contains(&item.span.lo()))
        {
            return;
        }
        let sm = cx.sess().source_map();
        let Ok(SourceFileAndLine {
            sf: file,
            line: end_line,
        }) = sm.lookup_line(item.span.lo())
        else {
            return;
        };
        self.last_checked_line = Some(file.line_bounds(end_line));
        let mut span = cx
            .tcx
            .hir_attrs(item.hir_id())
            .iter()
            // Only fold in OUTER doc comments. An inner doc (`//!`) inside the item's
            // body lowers onto the item with `AttrStyle::Inner`; folding its span drags
            // `end_line` down into the body, so the upward `////` scan then flags a
            // regular comment there (see #16168).
            .filter_map(|attr| {
                if let Attribute::Parsed(AttributeKind::DocComment {
                    style: AttrStyle::Outer,
                    span,
                    ..
                }) = attr
                {
                    Some(*span)
                } else {
                    None
                }
            })
            .fold(item.span.shrink_to_lo(), |span, doc_comment_span| {
                span.to(doc_comment_span)
            });
        let mut bad_comments = vec![];
        for line in (0..end_line).rev() {
            let Some(raw_contents) = file.get_line(line) else {
                return;
            };

            let trim_start_idx = raw_contents.len() - raw_contents.trim_start().len();
            let trim_end_idx = raw_contents.trim_end().len().max(trim_start_idx);

            let contents = &raw_contents[trim_start_idx..trim_end_idx];

            // Keep searching until we find the next item
            if !contents.is_empty() && !contents.starts_with("//") && !contents.starts_with("#[") {
                break;
            }

            if contents.starts_with("////") && !matches!(contents.chars().nth(4), Some('/' | '!')) {
                let bounds = file.line_bounds(line);
                let line_span = Span::with_root_ctxt(bounds.start, bounds.end);
                span = line_span.to(span);
                bad_comments.push(BadDocComment {
                    original: raw_contents,
                    span: line_span,
                    sugg_range: trim_start_idx + 1..trim_end_idx,
                });
            }
        }

        if !bad_comments.is_empty() {
            span_lint_and_then(
                cx,
                FOUR_FORWARD_SLASHES,
                span,
                "this item has comments with 4 forward slashes (`////`). These look like doc comments, but they aren't",
                |diag| {
                    let msg = if bad_comments.len() == 1 {
                        "make this a doc comment by removing one `/`"
                    } else {
                        "turn these into doc comments by removing one `/`"
                    };

                    // If the comment contains a bare CR (not followed by a LF), do not propose an auto-fix
                    // as bare CR are not allowed in doc comments.
                    if span.check_text(cx, contains_bare_cr) {
                        diag.help(msg)
                            .note("bare CR characters are not allowed in doc comments");
                        return;
                    }

                    diag.multipart_suggestion(
                        msg,
                        bad_comments
                            .into_iter()
                            // It's a little unfortunate but the span includes the `\n` yet the contents
                            // do not, so we must add it back. If some codebase uses `\r\n` instead they
                            // will need normalization but it should be fine
                            .map(|c| (c.span, format!("{}\n", c.suggestion())))
                            .collect(),
                        Applicability::MachineApplicable,
                    );
                },
            );
        }
    }
}

/// Checks if `text` contains any CR not followed by a LF
fn contains_bare_cr(text: &str) -> bool {
    text.bytes().tuple_windows().any(|(a, b)| a == b'\r' && b != b'\n')
}
