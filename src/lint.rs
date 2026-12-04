use crate::config::Config;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::operator::LogicalOperator;
use std::collections::{BTreeMap, HashSet};

const LONG_LINE: usize = 120;
const SHORT_TEXT_WORDS: usize = 3;
const SHORT_STRING: usize = 22;
/// Argument lists shorter than this aren't worth splitting.
const SHORT_ARGUMENTS: u32 = 40;

pub struct Edit {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

pub struct Diagnostic {
    pub rule: &'static str,
    pub offset: u32,
    pub message: String,
    pub fix: Option<Edit>,
}

pub struct LintResult {
    pub diagnostics: Vec<Diagnostic>,
    pub parse_error: Option<String>,
}

pub fn lint(source: &str, source_type: SourceType, cfg: &Config) -> LintResult {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();

    if let Some(d) = ret.diagnostics.first() {
        return LintResult {
            diagnostics: Vec::new(),
            parse_error: Some(d.to_string()),
        };
    }

    let mut linter = Linter {
        src: source,
        cfg,
        lines: LineIndex::new(source),
        comments: ret.program.comments.iter().map(|c| c.span).collect(),
        diagnostics: Vec::new(),
        skip: Default::default(),
        param_patterns: Default::default(),
        call_args: Default::default(),
        frozen: Vec::new(),
        tall_templates: Vec::new(),
        chained: Default::default(),
        template_depth: 0,
        lists: Default::default(),
        settled_params: Default::default(),
    };

    let mut finder = TemplateFinder {
        found: Vec::new(),
    };

    finder.visit_program(&ret.program);
    linter.tall_templates = finder.found;
    linter.visit_program(&ret.program);
    linter.report_lists();

    LintResult {
        diagnostics: linter.diagnostics,
        parse_error: None,
    }
}

pub fn fix(source: &str, source_type: SourceType, cfg: &Config) -> (String, LintResult) {
    let mut text = source.to_string();

    for _ in 0..50 {
        let result = lint(&text, source_type, cfg);

        if result.parse_error.is_some() {
            return (text, result);
        }

        // Spacing depends on which statements span lines, so it waits for the layout to settle.
        let (spacing, layout): (Vec<_>, Vec<_>) = result
            .diagnostics
            .into_iter()
            .filter(|d| d.fix.is_some())
            .partition(|d| ["blank-before-return", "logical-spacing"].contains(&d.rule));
        let next = if layout.is_empty() { spacing } else { layout };
        let edits: Vec<Edit> = next.into_iter().filter_map(|d| d.fix).collect();

        if edits.is_empty() {
            break;
        }

        apply_edits(&mut text, edits);
    }

    let result = lint(&text, source_type, cfg);

    (text, result)
}

fn apply_edits(text: &mut String, mut edits: Vec<Edit>) {
    edits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));

    let mut accepted: Vec<Edit> = Vec::new();

    for edit in edits {
        if !accepted.last().is_some_and(|prev| edit.start <= prev.end) {
            accepted.push(edit);
        }
    }

    for edit in accepted.iter().rev() {
        text.replace_range(edit.start as usize..edit.end as usize, &edit.text);
    }
}

pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0];

        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }

        Self { starts }
    }

    pub fn line(&self, offset: u32) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    pub fn line_col(&self, offset: u32) -> (usize, usize) {
        let line = self.line(offset);

        (line + 1, (offset - self.starts[line]) as usize + 1)
    }
}

struct Linter<'s, 'c> {
    src: &'s str,
    cfg: &'c Config,
    lines: LineIndex,
    comments: Vec<Span>,
    diagnostics: Vec<Diagnostic>,
    skip: HashSet<u32>,
    param_patterns: HashSet<u32>,
    call_args: HashSet<u32>,
    frozen: Vec<Span>,
    tall_templates: Vec<Span>,
    chained: HashSet<u32>,
    template_depth: usize,
    /// The widest splittable argument or parameter list on each over-long line.
    lists: BTreeMap<usize, (u32, Edit)>,
    /// Parameter lists left whole because the arrow body breaks instead.
    settled_params: Vec<Span>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Category {
    Import,
    Decl,
    Type,
    Expr,
    Control,
    Exit,
    Assert,
    Block,
}

impl<'s, 'c> Linter<'s, 'c> {
    fn report(
        &mut self,
        rule: &'static str,
        offset: u32,
        message: impl Into<String>,
        fix: Option<Edit>,
    ) {
        self.diagnostics.push(Diagnostic {
            rule,
            offset,
            message: message.into(),
            fix,
        });
    }

    fn last_line(&self, span: Span) -> usize {
        self.lines.line(span.end.saturating_sub(1).max(span.start))
    }

    fn is_multiline(&self, span: Span) -> bool {
        self.lines.line(span.start) != self.last_line(span)
    }

    fn nested_indent(&self, base: &str, levels: usize) -> String {
        format!("{base}{}", " ".repeat(self.cfg.options.indent * levels))
    }

    fn line_text(&self, line: usize) -> &'s str {
        let start = self.lines.starts[line] as usize;
        let end = self
            .lines
            .starts
            .get(line + 1)
            .map_or(self.src.len(), |&e| e as usize - 1);

        &self.src[start..end]
    }

    fn indent_of_line(&self, line: usize) -> &'s str {
        let text = self.line_text(line);

        &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
    }

    /// The indent that lines hanging off this one build on: past a leading operator, if any.
    fn base_of_line(&self, line: usize) -> String {
        let indent = self.indent_of_line(line);
        let hangs = ["? ", ": ", "&& ", "|| ", "?? "]
            .iter()
            .any(|op| self.line_text(line)[indent.len()..].starts_with(op));

        if hangs {
            self.nested_indent(indent, 1)
        } else {
            indent.to_string()
        }
    }

    fn category(&self, stmt: &Statement) -> Category {
        let base = match stmt {
            Statement::ImportDeclaration(_) => Category::Import,
            Statement::FunctionDeclaration(_)
            | Statement::ClassDeclaration(_)
            | Statement::BlockStatement(_) => Category::Block,
            Statement::IfStatement(_)
            | Statement::ForStatement(_)
            | Statement::ForInStatement(_)
            | Statement::ForOfStatement(_)
            | Statement::WhileStatement(_)
            | Statement::DoWhileStatement(_)
            | Statement::TryStatement(_)
            | Statement::SwitchStatement(_)
            | Statement::LabeledStatement(_) => Category::Control,
            Statement::ReturnStatement(_)
            | Statement::ThrowStatement(_)
            | Statement::BreakStatement(_)
            | Statement::ContinueStatement(_) => Category::Exit,
            Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_)
            | Statement::TSEnumDeclaration(_) => Category::Type,
            Statement::VariableDeclaration(_) | Statement::ExportNamedDeclaration(_) => {
                Category::Decl
            }
            Statement::ExpressionStatement(_) if self.is_assertion(stmt) => Category::Assert,
            _ => Category::Expr,
        };

        if base != Category::Assert && self.is_multiline(stmt.span()) {
            Category::Block
        } else {
            base
        }
    }

    fn is_assertion(&self, stmt: &Statement) -> bool {
        let text = self.src[stmt.span().start as usize..].trim_start_matches("await ");

        ["expect(", "expect.", "assert(", "assert."]
            .iter()
            .any(|p| text.starts_with(p))
    }

    fn spacing_rule(
        &self,
        prev: &Statement,
        cur: &Statement,
    ) -> Option<(&'static str, &'static str)> {
        if matches!(cur, Statement::ReturnStatement(_)) {
            return self
                .cfg
                .rules
                .blank_before_return
                .then_some(("blank-before-return", "expected a blank line before return"));
        }

        if !self.cfg.rules.logical_spacing {
            return None;
        }

        let (a, b) = (self.category(prev), self.category(cur));

        if a != Category::Block && b != Category::Block && a == b {
            return None;
        }

        Some((
            "logical-spacing",
            "expected a blank line between logical steps",
        ))
    }

    fn check_spacing(&mut self, stmts: &[Statement]) {
        for pair in stmts.windows(2) {
            let (prev, cur) = (&pair[0], &pair[1]);
            if matches!(prev, Statement::ImportDeclaration(_))
                && matches!(cur, Statement::ImportDeclaration(_))
            {
                continue;
            }

            let prev_end = prev.span().end;
            let prev_line = self.lines.line(prev_end.saturating_sub(1));
            let cur_line = self.lines.line(cur.span().start);

            if prev_line == cur_line
                || (prev_line + 1..cur_line).any(|l| self.line_text(l).trim().is_empty())
            {
                continue;
            }

            let Some((rule, message)) = self.spacing_rule(prev, cur) else {
                continue;
            };

            let fix = self.src[prev_end as usize..]
                .find('\n')
                .map(|i| prev_end + i as u32)
                .map(|pos| Edit {
                    start: pos,
                    end: pos,
                    text: "\n".into(),
                });

            self.report(rule, cur.span().start, message, fix);
        }
    }

    fn is_guarded(&self, line: usize) -> bool {
        line > 0
            && [
                "// @ts-expect-error",
                "// @ts-ignore",
                "// eslint-disable-next-line",
            ]
            .iter()
            .any(|d| self.line_text(line - 1).trim_start().starts_with(d))
    }

    fn is_frozen(&self, pos: u32) -> bool {
        self.frozen.iter().any(|s| pos >= s.start && pos < s.end)
    }

    fn is_vertical(&self, span: Span, items: &[Option<Span>]) -> bool {
        let mut prev_line = self.lines.line(span.start);

        for item in items.iter().flatten() {
            if self.lines.line(item.start) == prev_line {
                return false;
            }

            prev_line = self.last_line(*item);
        }

        self.lines.line(span.end - 1) != prev_line
    }

    fn check_collection(
        &mut self,
        kind: &str,
        span: Span,
        mut items: Vec<Option<Span>>,
        rest: Option<Span>,
    ) {
        items.extend(rest.map(Some));

        if kind.ends_with("array") && rest.is_none() && self.is_plain_pair(&items) {
            self.check_pair(span, &items);

            return;
        }

        if !self.cfg.rules.multiline_collections
            || self.skip.contains(&span.start)
            || items.iter().flatten().count() < 2
            || self.is_guarded(self.lines.line(span.start))
            || self.is_frozen(span.start)
            || self.is_vertical(span, &items)
        {
            return;
        }

        let trailing = self.cfg.options.trailing_comma && rest.is_none();
        let fix = self.build_split_fix(span, &items, 1, 1, true, trailing);

        self.report(
            "multiline-collections",
            span.start,
            format!("{kind} should list one entry per line"),
            fix,
        );
    }

    fn text(&self, span: Span) -> &'s str {
        &self.src[span.start as usize..span.end as usize]
    }

    fn is_plain_pair(&self, items: &[Option<Span>]) -> bool {
        let plain = |s: &Span| {
            let text = self.text(*s);
            let string = text.len() <= SHORT_STRING
                && text.len() > 1
                && ['\'', '"']
                    .iter()
                    .any(|q| text.starts_with(*q) && text.ends_with(*q));

            string
                || text
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_$.?!".contains(c))
        };

        items.len() == 2 && items.iter().all(|i| i.as_ref().is_some_and(plain))
    }

    /// Rejoins an exploded pair; a type annotation after `]` is left alone.
    fn check_pair(&mut self, span: Span, items: &[Option<Span>]) {
        let [Some(a), Some(b)] = items else { return };
        let Some(close) = self.src[b.end as usize..span.end as usize].find(']') else {
            return;
        };
        let end = b.end + close as u32 + 1;
        let whole = Span::new(span.start, end);

        if !self.cfg.rules.multiline_collections
            || !self.is_multiline(whole)
            || self.is_frozen(span.start)
            || self.is_guarded(self.lines.line(span.start))
            || self
                .comments
                .iter()
                .any(|c| c.start > span.start && c.end < end)
        {
            return;
        }

        let fix = Edit {
            start: span.start,
            end,
            text: format!("[{}, {}]", self.text(*a), self.text(*b)),
        };

        self.report(
            "multiline-collections",
            span.start,
            "a short pair stays on one line",
            Some(fix),
        );
    }

    /// Puts each operator on its own line, one level in. `parts` are the operands.
    fn break_before(
        &mut self,
        rule: &'static str,
        message: &'static str,
        span: Span,
        parts: &[(Span, &str)],
    ) {
        let line = self.lines.line(span.start);
        let base = self.indent_of_line(line);
        let condition = ["if (", "while ("]
            .iter()
            .any(|k| self.src[..span.start as usize].ends_with(k))
            && self.src[span.end as usize..].starts_with(')');
        let inner = if condition {
            base.to_string()
        } else {
            self.nested_indent(base, 1)
        };
        let mut broken = false;
        let mut fixable = !self.has_tall_template(span);
        let mut edits = Vec::new();

        for pair in parts.windows(2) {
            let (prev, (next, op)) = (pair[0].0, pair[1]);
            let gap = &self.src[prev.end as usize..next.start as usize];
            let own_line = gap
                .find(op)
                .is_some_and(|i| gap[..i].contains('\n') && !gap[i..].contains('\n'));

            broken |= !own_line;
            fixable &= gap.trim() == op;
            edits.push((prev.end, next, op));
        }

        if self.is_frozen(span.start) {
            return;
        }

        if !broken {
            for &(next, op) in &parts[1..] {
                if op == "?" || op == ":" {
                    self.check_branch_indent(next);
                }
            }

            return;
        }

        let fix = fixable.then(|| {
            let mut out = self.text(parts[0].0).to_string();

            for (_, next, op) in &edits {
                let next_line = self.lines.line(next.start);
                let starts_line = self.src
                    [self.lines.starts[next_line] as usize..next.start as usize]
                    .trim()
                    .trim_start_matches(['?', ':'])
                    .is_empty();
                let old = if starts_line {
                    self.indent_of_line(next_line)
                } else {
                    base
                };

                let hang = if op.ends_with('.') {
                    0
                } else {
                    self.cfg.options.indent
                };
                let space = if op.ends_with('.') { "" } else { " " };

                out.push_str(&format!(
                    "\n{inner}{op}{space}{}",
                    reindent(self.text(*next), old.len(), inner.len() + hang)
                ));
            }

            if condition {
                out = format!(
                    "\n{}{}\n{base}",
                    self.nested_indent(base, 1),
                    reindent(&out, base.len(), self.nested_indent(base, 1).len())
                );
            }

            Edit {
                start: span.start,
                end: span.end,
                text: out,
            }
        });

        self.report(rule, span.start, message, fix);
    }

    /// A branch on its own line hangs its later lines under the code after `?` or `:`.
    fn check_branch_indent(&mut self, branch: Span) {
        let last = self.last_line(branch);

        if !self.is_multiline(branch) || self.has_tall_template(branch) {
            return;
        }

        let indent = self.indent_of_line(self.lines.line(branch.start));
        let closing = self.indent_of_line(last);

        if closing != indent || !self.line_text(last)[closing.len()..].starts_with(['}', ']', ')']) {
            return;
        }

        let fix = Edit {
            start: branch.start,
            end: branch.end,
            text: reindent(self.text(branch), 0, self.cfg.options.indent),
        };

        self.report(
            "multiline-ternary",
            branch.start,
            "a branch's lines should be indented past its `?` or `:`",
            Some(fix),
        );
    }

    fn check_ternary(&mut self, it: &ConditionalExpression) {
        let mut nested = false;

        for branch in [&it.consequent, &it.alternate] {
            if let Expression::ConditionalExpression(c) = branch.without_parentheses() {
                self.chained.insert(c.span.start);
                nested = true;
            }
        }

        let tall = [&it.consequent, &it.alternate]
            .iter()
            .any(|b| self.is_multiline(b.span()));

        let chain = nested || tall || self.chained.contains(&it.span.start);
        let multiline = self.cfg.rules.multiline_ternary && self.template_depth == 0 && chain;

        if !multiline && !self.is_long(it.span) {
            return;
        }

        self.break_before(
            if multiline {
                "multiline-ternary"
            } else {
                "long-lines"
            },
            "`?` and `:` should each start a line",
            it.span,
            &[
                (it.test.span(), ""),
                (it.consequent.span(), "?"),
                (it.alternate.span(), ":"),
            ],
        );
    }

    fn check_logical(&mut self, it: &LogicalExpression) {
        let op = it.operator.as_str();
        let mut parts = Vec::new();
        let mut left = it;

        loop {
            parts.push((left.right.span(), op));

            match &left.left {
                Expression::LogicalExpression(l) if l.operator == it.operator => {
                    self.chained.insert(l.span.start);
                    left = l;
                }
                first => {
                    parts.push((first.span(), ""));
                    break;
                }
            }
        }

        parts.reverse();

        let coalesce = it.operator == LogicalOperator::Coalesce;
        let chain = coalesce
            && parts.len() > 2
            && self.cfg.rules.multiline_ternary
            && self.template_depth == 0
            && !self.is_multiline(it.span)
            && self.is_over_width(it.span);

        if chain || (!coalesce && self.is_long(it.span)) {
            self.break_before(
                if chain {
                    "multiline-ternary"
                } else {
                    "long-lines"
                },
                "a long chain should list one operand per line",
                it.span,
                &parts,
            );
        }
    }

    fn is_over_width(&self, span: Span) -> bool {
        self.line_text(self.lines.line(span.start)).chars().count() > LONG_LINE
    }

    /// A one-line construct on an over-long line, which `long-lines` may split.
    fn is_long(&self, span: Span) -> bool {
        self.cfg.rules.long_lines
            && self.template_depth == 0
            && !self.is_multiline(span)
            && !self.is_frozen(span.start)
            && !self.is_guarded(self.lines.line(span.start))
            && self.is_over_width(span)
    }

    fn check_method_chain(&mut self, it: &CallExpression) {
        let mut parts = Vec::new();
        let mut call = it;

        let root_end = loop {
            let Expression::StaticMemberExpression(member) = &call.callee else {
                break call.span.end;
            };

            parts.push((Span::new(member.property.span.start, call.span.end), "."));

            match &member.object {
                Expression::CallExpression(inner) => {
                    self.chained.insert(inner.span.start);
                    call = inner;
                }
                root => break root.span().end,
            }
        };

        if parts.len() < 2 || !self.is_long(it.span) {
            return;
        }

        parts.push((Span::new(it.span.start, root_end), ""));
        parts.reverse();

        for part in parts.iter_mut().skip(1) {
            let dot = self.src[..part.0.start as usize].trim_end();

            if dot.ends_with("?.") {
                part.1 = "?.";
            }
        }

        self.break_before(
            "long-lines",
            "a long method chain should list one call per line",
            it.span,
            &parts,
        );
    }

    /// Splits `{ a, b }` in an import or re-export.
    fn check_specifiers(&mut self, statement: Span, specifiers: Vec<Span>) {
        if specifiers.len() < 2 || !self.is_long(statement) {
            return;
        }

        let (first, last) = (specifiers[0], specifiers[specifiers.len() - 1]);
        let open = self.src[statement.start as usize..first.start as usize].rfind('{');
        let close = self.src[last.end as usize..statement.end as usize].find('}');
        let (Some(open), Some(close)) = (open, close) else {
            return;
        };
        let braces = Span::new(statement.start + open as u32, last.end + close as u32 + 1);
        let items: Vec<Option<Span>> = specifiers.into_iter().map(Some).collect();
        let trailing = self.cfg.options.trailing_comma;
        let fix = self.build_split_fix(braces, &items, 1, 1, true, trailing);

        self.report(
            "long-lines",
            braces.start,
            "a long import or export should list one name per line",
            fix,
        );
    }

    /// Offers a one-line `( … )` list for splitting; only the widest one per line is split per pass.
    fn offer_list(&mut self, parens: Span, items: &[Option<Span>], trailing: bool) {
        let width = parens.end - parens.start;

        if width < SHORT_ARGUMENTS || !self.is_long(parens) {
            return;
        }

        let line = self.lines.line(parens.start);

        if self
            .lists
            .get(&line)
            .is_some_and(|(widest, _)| *widest >= width)
        {
            return;
        }

        let trailing = trailing && self.cfg.options.trailing_comma;

        if let Some(fix) = self.build_split_fix(parens, items, 1, 1, true, trailing) {
            self.lists.insert(line, (width, fix));
        }
    }

    fn report_lists(&mut self) {
        for (_, fix) in std::mem::take(&mut self.lists).into_values() {
            self.report(
                "long-lines",
                fix.start,
                "a long argument or parameter list should list one per line",
                Some(fix),
            );
        }
    }

    fn check_arguments(&mut self, callee_end: u32, end: u32, arguments: &[Argument]) {
        let unsplittable = match arguments {
            [] => true,
            [only] => matches!(
                only,
                Argument::StringLiteral(_) | Argument::JSXElement(_) | Argument::JSXFragment(_)
            ),
            _ => false,
        };
        let template = arguments.iter().any(|a| {
            matches!(
                a,
                Argument::TemplateLiteral(_) | Argument::TaggedTemplateExpression(_)
            )
        });
        let Some(open) = self.src[callee_end as usize..end as usize].find('(') else {
            return;
        };

        if unsplittable || template {
            return;
        }

        let items: Vec<Option<Span>> = arguments.iter().map(|a| Some(a.span())).collect();
        let parens = Span::new(callee_end + open as u32, end);
        let tall_jsx = arguments.iter().any(|a| {
            matches!(a, Argument::JSXElement(_) | Argument::JSXFragment(_))
                && self.is_multiline(a.span())
        });

        if tall_jsx && arguments.len() > 1 {
            self.check_jsx_arguments(parens, &items);
        }

        self.offer_list(parens, &items, true);
    }

    /// A call with a multi-line component among its arguments lists each argument on its own line.
    fn check_jsx_arguments(&mut self, parens: Span, items: &[Option<Span>]) {
        let mut previous = parens.start;
        let mut shared = false;

        for item in items.iter().flatten() {
            shared |= self.lines.line(previous) == self.lines.line(item.start);
            previous = item.end - 1;
        }

        if !self.cfg.rules.jsx_props || !shared || self.is_frozen(parens.start) {
            return;
        }

        let trailing = self.cfg.options.trailing_comma;
        let fix = self.build_split_fix(parens, items, 1, 1, true, trailing);

        self.report(
            "jsx-props",
            parens.start,
            "arguments beside a multi-line component should each start a line",
            fix,
        );
    }

    /// A long call used as an `if` / `while` condition goes on its own lines inside the parens.
    fn check_condition(&mut self, test: &Expression) {
        let call = match test {
            Expression::UnaryExpression(u) => &u.argument,
            other => other,
        };
        let span = test.span();

        if !matches!(call, Expression::CallExpression(_))
            || span.end - span.start < SHORT_ARGUMENTS
            || !self.is_long(span)
        {
            return;
        }

        let base = self.indent_of_line(self.lines.line(span.start));
        let inner = self.nested_indent(base, 1);
        let fix = Edit {
            start: span.start,
            end: span.end,
            text: format!("\n{inner}{}\n{base}", self.text(span)),
        };

        self.report(
            "long-lines",
            span.start,
            "a long condition should be on its own line",
            Some(fix),
        );
    }

    /// `const f = (…) => body` on an over-long line breaks after `=>` before anything else.
    fn check_arrow_body(&mut self, arrow: &ArrowFunctionExpression) {
        let Some(body) = arrow.get_expression() else {
            return;
        };
        let span = body.span();
        let head = self.src[..span.start as usize].trim_end();
        let line = self.lines.line(arrow.span.start);
        let signature = &self.src[self.lines.starts[line] as usize..head.len()];

        if !self.cfg.rules.long_lines
            || self.is_frozen(arrow.span.start)
            || self.is_guarded(line)
            || self.has_tall_template(span)
            || self.lines.line(span.start) != line
            || self.line_text(line).chars().count() <= LONG_LINE
            || signature.chars().count() > LONG_LINE
            || !head.ends_with("=>")
            || self.text(span).starts_with(['{', '(', '[', '<'])
        {
            return;
        }

        let base = self.indent_of_line(line);
        let inner = self.nested_indent(base, 1);
        let fix = Edit {
            start: head.len() as u32,
            end: span.end,
            text: format!(
                "\n{inner}{}",
                reindent(self.text(span), base.len(), inner.len())
            ),
        };

        self.settled_params.push(arrow.params.span);
        self.report(
            "long-lines",
            span.start,
            "a long arrow function should break after `=>`",
            Some(fix),
        );
    }

    fn check_type_literal(&mut self, it: &TSTypeLiteral) {
        let settled = self
            .settled_params
            .iter()
            .any(|s| it.span.start >= s.start && it.span.end <= s.end);

        if settled
            || it.members.len() < 2
            || !self.is_long(it.span)
            || self
                .comments
                .iter()
                .any(|c| c.start > it.span.start && c.end < it.span.end)
        {
            return;
        }

        let base = self.indent_of_line(self.lines.line(it.span.start));
        let inner = self.nested_indent(base, 1);
        let semi = if self.src.contains(";\n") { ";" } else { "" };
        let members: String = it
            .members
            .iter()
            .map(|m| {
                let text = self.text(m.span()).trim_end_matches([';', ',']);

                format!("{inner}{text}{semi}\n")
            })
            .collect();
        let fix = Edit {
            start: it.span.start,
            end: it.span.end,
            text: format!("{{\n{members}{base}}}"),
        };

        self.report(
            "long-lines",
            it.span.start,
            "a long object type should list one member per line",
            Some(fix),
        );
    }

    fn check_body(&mut self, stmt: Span, body: &Statement, has_else: bool) {
        let span = body.span();

        if !self.cfg.rules.multiline_body_braces
            || matches!(body, Statement::BlockStatement(_))
            || !self.is_multiline(span)
            || self.is_frozen(stmt.start)
        {
            return;
        }

        let base = self.indent_of_line(self.lines.line(stmt.start));
        let inner = self.nested_indent(base, 1);
        let line = self.lines.line(span.start);
        let head = self.src[..span.start as usize].trim_end();
        let old = if head.len() < self.lines.starts[line] as usize {
            self.indent_of_line(line)
        } else {
            base
        };
        let rest = &self.src[span.end as usize..];
        let gap = if has_else {
            rest.len() - rest.trim_start().len()
        } else {
            0
        };
        let tail = if has_else { " " } else { "" };
        let fixable = !self.has_tall_template(span)
            && !self
                .comments
                .iter()
                .any(|c| c.start >= head.len() as u32 && c.end <= span.start)
            && (!has_else || rest.trim_start().starts_with("else"));
        let fix = fixable.then(|| Edit {
            start: head.len() as u32,
            end: span.end + gap as u32,
            text: format!(
                " {{\n{inner}{}\n{base}}}{tail}",
                reindent(self.text(span), old.len(), inner.len())
            ),
        });

        self.report(
            "multiline-body-braces",
            span.start,
            "a multi-line body needs braces",
            fix,
        );
    }

    /// A destructured object beside other parameters: every parameter gets its own line.
    fn check_parameters(&mut self, it: &FormalParameters) {
        let destructures = it.items.iter().any(|p| {
            matches!(&p.pattern, BindingPattern::ObjectPattern(o)
                if o.properties.len() + usize::from(o.rest.is_some()) > 1)
        });
        let mut items: Vec<Option<Span>> = it.items.iter().map(|p| Some(p.span)).collect();

        items.extend(it.rest.as_ref().map(|r| Some(r.span)));

        if !destructures
            || !self.cfg.rules.multiline_collections
            || !self.cfg.options.include_destructuring
            || self.is_frozen(it.span.start)
            || self.is_guarded(self.lines.line(it.span.start))
            || self.is_vertical(it.span, &items)
        {
            return;
        }

        let fix = self.parameters_fix(it, &items);

        self.report(
            "multiline-collections",
            it.span.start,
            "parameters around a destructured object should be listed one per line",
            fix,
        );
    }

    fn parameters_fix(&self, it: &FormalParameters, items: &[Option<Span>]) -> Option<Edit> {
        if self
            .comments
            .iter()
            .any(|c| c.start > it.span.start && c.end < it.span.end)
        {
            return None;
        }

        let base = self.indent_of_line(self.lines.line(it.span.start));
        let inner = self.nested_indent(base, 1);
        let deeper = self.nested_indent(base, 2);
        let mut out = "(\n".to_string();

        for (i, item) in items.iter().flatten().enumerate() {
            let pattern = it.items.get(i).and_then(|p| match &p.pattern {
                BindingPattern::ObjectPattern(o) => Some(o),
                _ => None,
            });
            let part = match pattern {
                Some(o) if o.properties.len() + usize::from(o.rest.is_some()) > 1 => {
                    let entries: Vec<Span> = o
                        .properties
                        .iter()
                        .map(|p| p.span)
                        .chain(o.rest.as_ref().map(|r| r.span))
                        .collect();
                    let last = entries.last()?.end;
                    let close = last + self.src[last as usize..item.end as usize].find('}')? as u32;
                    let mut part = "{\n".to_string();

                    for (j, entry) in entries.iter().enumerate() {
                        let is_rest = o.rest.is_some() && j == entries.len() - 1;
                        let comma = if is_rest { "" } else { "," };
                        let text = self.moved_item_text(*entry, base, &deeper)?;

                        part.push_str(&format!("{deeper}{text}{comma}\n"));
                    }

                    let tail = self.text(Span::new(close, item.end));

                    part + &inner + &reindent(tail, base.len(), inner.len())
                }
                _ => self.moved_item_text(*item, base, &inner)?,
            };
            let comma = if it.rest.is_some() && i == items.len() - 1 {
                ""
            } else {
                ","
            };

            out.push_str(&format!("{inner}{part}{comma}\n"));
        }

        Some(Edit {
            start: it.span.start,
            end: it.span.end,
            text: format!("{out}{base})"),
        })
    }

    fn build_split_fix(
        &self,
        span: Span,
        items: &[Option<Span>],
        head: u32,
        tail: u32,
        commas: bool,
        trailing: bool,
    ) -> Option<Edit> {
        let inside_item = |c: &Span| {
            items
                .iter()
                .flatten()
                .any(|i| c.start >= i.start && c.end <= i.end)
        };
        let stray_comment = self
            .comments
            .iter()
            .any(|c| c.start > span.start && c.end < span.end && !inside_item(c));

        if stray_comment || items.last().is_some_and(|i| i.is_none()) {
            return None;
        }

        let base = &self.base_of_line(self.lines.line(span.start));
        let levels = if self.param_patterns.contains(&span.start) {
            2
        } else {
            1
        };
        let inner = self.nested_indent(base, levels);
        let mut out = format!(
            "{}\n",
            &self.src[span.start as usize..(span.start + head) as usize]
        );

        for (i, item) in items.iter().enumerate() {
            let part = match item {
                Some(item) => self.moved_item_text(*item, base, &inner)?,
                None => String::new(),
            };
            let last = i == items.len() - 1;
            let comma = if commas && (!last || trailing) {
                ","
            } else {
                ""
            };

            out.push_str(&format!("{inner}{part}{comma}\n"));
        }

        out.push_str(base);
        out.push_str(&self.src[(span.end - tail) as usize..span.end as usize]);

        Some(Edit {
            start: span.start,
            end: span.end,
            text: out,
        })
    }

    fn has_tall_template(&self, span: Span) -> bool {
        self.tall_templates
            .iter()
            .any(|t| t.start >= span.start && t.end <= span.end)
    }

    fn moved_item_text(&self, item: Span, base: &str, inner: &str) -> Option<String> {
        let text = &self.src[item.start as usize..item.end as usize];

        if self.has_tall_template(item) {
            return None;
        }

        let item_line = self.lines.line(item.start);
        let starts_line = self.src[self.lines.starts[item_line] as usize..item.start as usize]
            .trim()
            .is_empty();
        let old_indent = if starts_line {
            self.indent_of_line(item_line)
        } else {
            base
        };

        Some(reindent(text, old_indent.len(), inner.len()))
    }

    fn check_wrap(&mut self, span: Span, splits: bool, open: Option<u32>) {
        let line = self.lines.line(span.start);
        let before = self.src[self.lines.starts[line] as usize..span.start as usize].trim_end();
        let after_assign = ["=", "=>", "return", "&&", "||", "??", "?", ":"]
            .iter()
            .any(|t| before.ends_with(t));
        let in_parens =
            before.ends_with('(') && self.src[span.end as usize..].trim_start().starts_with(')');

        if !self.cfg.rules.jsx_props
            || self.is_frozen(span.start)
            || self.has_tall_template(span)
            || !(after_assign || in_parens)
            || !(splits || self.is_multiline(span))
        {
            return;
        }

        let base = &self.base_of_line(line);
        let inner = self.nested_indent(base, 1);
        let text = reindent(
            &self.src[span.start as usize..span.end as usize],
            base.len(),
            inner.len(),
        );
        let gap =
            self.src[span.end as usize..].len() - self.src[span.end as usize..].trim_start().len();
        let is_arg = self.call_args.contains(&span.start) && self.cfg.options.trailing_comma;
        let comma = if is_arg { "," } else { "" };
        let fix = if in_parens {
            Edit {
                start: span.start,
                end: span.end + gap as u32,
                text: format!("\n{inner}{text}{comma}\n{base}"),
            }
        } else {
            Edit {
                start: span.start,
                end: span.end,
                text: format!("(\n{inner}{text}\n{base})"),
            }
        };

        if let Some(open) = open {
            self.skip.insert(open);
        }

        self.report(
            "jsx-props",
            span.start,
            "multi-line JSX should start on its own line",
            Some(fix),
        );
    }

    fn props_need_split(&self, it: &JSXOpeningElement) -> bool {
        let items: Vec<Option<Span>> = it.attributes.iter().map(|a| Some(a.span())).collect();
        let tall_prop = items.iter().flatten().any(|s| self.is_multiline(*s));

        (items.len() > 1 || tall_prop) && !self.is_vertical(it.span, &items)
    }

    fn check_children_braces(&mut self, children: &[JSXChild]) {
        for child in children {
            if let JSXChild::ExpressionContainer(it) = child {
                self.check_expression_braces(it);
            }
        }
    }

    fn check_expression_braces(&mut self, it: &JSXExpressionContainer) {
        if !matches!(
            it.expression,
            JSXExpression::LogicalExpression(_)
                | JSXExpression::ConditionalExpression(_)
                | JSXExpression::CallExpression(_)
        ) {
            return;
        }

        let inner = &self.src[it.span.start as usize + 1..it.span.end as usize - 1];
        let lead = &inner[..inner.len() - inner.trim_start().len()];
        let trail = &inner[inner.trim_end().len()..];

        if !self.cfg.rules.jsx_props
            || self.is_frozen(it.span.start)
            || self.has_tall_template(it.span)
            || !self.is_multiline(it.span)
            || (lead.contains('\n') && trail.contains('\n'))
        {
            return;
        }

        let line = self.lines.line(it.span.start);
        let base = &self.base_of_line(line);
        let indent = self.nested_indent(base, 1);
        let fix = Edit {
            start: it.span.start,
            end: it.span.end,
            text: format!(
                "{{\n{indent}{}\n{base}}}",
                reindent(inner.trim(), base.len(), indent.len())
            ),
        };

        self.report(
            "jsx-props",
            it.span.start,
            "multi-line JSX expression should put its braces on their own lines",
            Some(fix),
        );
    }

    fn check_props(&mut self, it: &JSXOpeningElement) {
        let items: Vec<Option<Span>> = it.attributes.iter().map(|a| Some(a.span())).collect();

        if !self.cfg.rules.jsx_props
            || self.skip.contains(&it.span.start)
            || self.is_frozen(it.span.start)
            || !self.props_need_split(it)
        {
            return;
        }

        let head = it
            .type_arguments
            .as_ref()
            .map_or(it.name.span().end, |t| t.span.end)
            - it.span.start;
        let tail = if self.src[..it.span.end as usize].ends_with("/>") {
            2
        } else {
            1
        };
        let fix = self.build_split_fix(it.span, &items, head, tail, false, false);

        self.report(
            "jsx-props",
            it.span.start,
            "tag props should be listed one per line",
            fix,
        );
    }

    fn is_short_text(&self, span: Span) -> bool {
        let words = self.text(span).trim();

        self.cfg.rules.jsx_child
            && !words.contains('\n')
            && words.split_whitespace().count() <= SHORT_TEXT_WORDS
    }

    fn check_single_child(
        &mut self,
        start: u32,
        open_end: u32,
        close_start: u32,
        children: &[JSXChild],
    ) {
        let inner = &self.src[open_end as usize..close_start as usize];
        let is_text = |c: &JSXChild| matches!(c, JSXChild::Text(t) if t.value.trim().is_empty());
        let real: Vec<&JSXChild> = children.iter().filter(|c| !is_text(c)).collect();

        if !self.cfg.rules.jsx_child
            || real.len() != 1
            || self.is_frozen(start)
            || self.has_tall_template(Span::new(open_end, close_start))
        {
            return;
        }

        let lead = &inner[..inner.len() - inner.trim_start().len()];
        let trail = &inner[inner.trim_end().len()..];
        let words = inner.trim();
        let short_text = matches!(real[0], JSXChild::Text(_))
            && self.is_short_text(Span::new(open_end, close_start));

        if short_text && !self.is_multiline(Span::new(start, open_end)) {
            if lead.contains('\n') && trail.contains('\n') {
                let fix = Edit {
                    start: open_end,
                    end: close_start,
                    text: words.into(),
                };

                self.report("jsx-child", open_end, "short text stays inline", Some(fix));
            }

            return;
        }

        if lead.contains('\n') && trail.contains('\n') {
            return;
        }

        let base = self.indent_of_line(self.lines.line(start));
        let indent = self.nested_indent(base, 1);
        let child = inner.trim();
        let text_space = matches!(real[0], JSXChild::Text(_))
            && ((!lead.is_empty() && !lead.contains('\n'))
                || (!trail.is_empty() && !trail.contains('\n')));
        let child_line = self.lines.line(open_end + lead.len() as u32);
        let old = if lead.contains('\n') {
            self.indent_of_line(child_line).len()
        } else {
            base.len()
        };
        let fix = (!text_space).then(|| Edit {
            start: open_end,
            end: close_start,
            text: format!("\n{indent}{}\n{base}", reindent(child, old, indent.len())),
        });

        self.report(
            "jsx-child",
            open_end,
            "a single JSX child goes on its own line",
            fix,
        );
    }
}

fn reindent(text: &str, old: usize, new: usize) -> String {
    let mut lines = text.split('\n');
    let mut out = lines.next().unwrap_or("").to_string();

    for line in lines {
        out.push('\n');

        if line.trim().is_empty() {
            continue;
        }

        let leading = line.len() - line.trim_start_matches(' ').len();
        let target = (leading + new).saturating_sub(old);

        out.push_str(&" ".repeat(target));
        out.push_str(&line[leading..]);
    }

    out
}

impl<'a> Visit<'a> for Linter<'_, '_> {
    fn visit_statements(&mut self, it: &oxc_allocator::Vec<'a, Statement<'a>>) {
        for stmt in it {
            if self.is_guarded(self.lines.line(stmt.span().start)) {
                self.frozen.push(stmt.span());
            }
        }

        self.check_spacing(it);
        walk::walk_statements(self, it);
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let named = it
            .specifiers
            .iter()
            .flatten()
            .filter(|s| matches!(s, ImportDeclarationSpecifier::ImportSpecifier(_)))
            .map(|s| s.span())
            .collect();

        self.check_specifiers(it.span, named);
        walk::walk_import_declaration(self, it);
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        let named = it.specifiers.iter().map(|s| s.span).collect();

        self.check_specifiers(it.span, named);
        walk::walk_export_named_declaration(self, it);
    }

    fn visit_ts_type_literal(&mut self, it: &TSTypeLiteral<'a>) {
        self.check_type_literal(it);
        walk::walk_ts_type_literal(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let Some(Expression::ArrowFunctionExpression(arrow)) = &it.init {
            self.check_arrow_body(arrow);
        }

        walk::walk_variable_declarator(self, it);
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        self.check_ternary(it);
        walk::walk_conditional_expression(self, it);
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        if !self.chained.contains(&it.span.start) {
            self.check_logical(it);
        }

        walk::walk_logical_expression(self, it);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        self.template_depth += 1;
        walk::walk_template_literal(self, it);
        self.template_depth -= 1;
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        self.check_condition(&it.test);
        self.check_body(it.span, &it.consequent, it.alternate.is_some());

        if let Some(alternate) = &it.alternate
            && !matches!(alternate, Statement::IfStatement(_))
        {
            self.check_body(it.span, alternate, false);
        }

        walk::walk_if_statement(self, it);
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        self.check_body(it.span, &it.body, false);
        walk::walk_for_statement(self, it);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.check_body(it.span, &it.body, false);
        walk::walk_for_of_statement(self, it);
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.check_body(it.span, &it.body, false);
        walk::walk_for_in_statement(self, it);
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.check_condition(&it.test);
        self.check_body(it.span, &it.body, false);
        walk::walk_while_statement(self, it);
    }

    fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
        let after = it
            .type_arguments
            .as_ref()
            .map_or(it.callee.span().end, |t| t.span.end);

        self.check_arguments(after, it.span.end, &it.arguments);
        walk::walk_new_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let after = it
            .type_arguments
            .as_ref()
            .map_or(it.callee.span().end, |t| t.span.end);

        self.check_arguments(after, it.span.end, &it.arguments);

        if let [arg] = it.arguments.as_slice()
            && matches!(arg, Argument::JSXElement(_) | Argument::JSXFragment(_))
        {
            self.call_args.insert(arg.span().start);
        }

        if !self.chained.contains(&it.span.start) {
            self.check_method_chain(it);
        }

        walk::walk_call_expression(self, it);
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let open = &it.opening_element;
        let splits = self.props_need_split(open);

        let collapses = !splits
            && !self.is_multiline(open.span)
            && matches!(it.children.as_slice(), [JSXChild::Text(t)] if self.is_short_text(t.span));

        if !collapses {
            self.check_wrap(it.span, splits, Some(open.span.start));
        }

        if let Some(close) = &it.closing_element {
            self.check_single_child(it.span.start, open.span.end, close.span.start, &it.children);
        }

        self.check_children_braces(&it.children);
        walk::walk_jsx_element(self, it);
    }

    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        self.check_wrap(it.span, false, None);
        self.check_single_child(
            it.span.start,
            it.opening_fragment.span.end,
            it.closing_fragment.span.start,
            &it.children,
        );
        self.check_children_braces(&it.children);
        walk::walk_jsx_fragment(self, it);
    }

    fn visit_jsx_attribute(&mut self, it: &JSXAttribute<'a>) {
        if let Some(JSXAttributeValue::ExpressionContainer(c)) = &it.value {
            self.check_expression_braces(c);
        }

        walk::walk_jsx_attribute(self, it);
    }

    fn visit_jsx_opening_element(&mut self, it: &JSXOpeningElement<'a>) {
        self.check_props(it);
        walk::walk_jsx_opening_element(self, it);
    }

    fn visit_formal_parameters(&mut self, it: &FormalParameters<'a>) {
        if it.items.len() + usize::from(it.rest.is_some()) > 1 {
            self.check_parameters(it);

            let items: Vec<Option<Span>> = it
                .items
                .iter()
                .map(|p| Some(p.span))
                .chain(it.rest.as_ref().map(|r| Some(r.span)))
                .collect();

            if !self.settled_params.contains(&it.span) {
                self.offer_list(it.span, &items, it.rest.is_none());
            }
        } else if let Some(BindingPattern::ObjectPattern(op)) = it.items.first().map(|p| &p.pattern)
        {
            self.param_patterns.insert(op.span.start);
        }

        walk::walk_formal_parameters(self, it);
    }

    fn visit_array_expression(&mut self, it: &ArrayExpression<'a>) {
        let items = it
            .elements
            .iter()
            .map(|e| (!matches!(e, ArrayExpressionElement::Elision(_))).then(|| e.span()))
            .collect();

        self.check_collection("array", it.span, items, None);
        walk::walk_array_expression(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let items = it.properties.iter().map(|p| Some(p.span())).collect();

        self.check_collection("object", it.span, items, None);
        walk::walk_object_expression(self, it);
    }

    fn visit_ts_type_parameter_declaration(&mut self, it: &TSTypeParameterDeclaration<'a>) {
        let items = it.params.iter().map(|p| Some(p.span)).collect();

        self.check_collection("type parameter list", it.span, items, None);
        walk::walk_ts_type_parameter_declaration(self, it);
    }

    fn visit_object_pattern(&mut self, it: &ObjectPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let items = it.properties.iter().map(|p| Some(p.span)).collect();

            self.check_collection(
                "destructured object",
                it.span,
                items,
                it.rest.as_ref().map(|r| r.span),
            );
        }

        walk::walk_object_pattern(self, it);
    }

    fn visit_array_pattern(&mut self, it: &ArrayPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let items = it
                .elements
                .iter()
                .map(|e| e.as_ref().map(|p| p.span()))
                .collect();

            self.check_collection(
                "destructured array",
                it.span,
                items,
                it.rest.as_ref().map(|r| r.span),
            );
        }

        walk::walk_array_pattern(self, it);
    }
}

struct TemplateFinder {
    found: Vec<Span>,
}

impl<'a> Visit<'a> for TemplateFinder {
    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        if it.quasis.iter().any(|q| q.value.raw.contains('\n')) {
            self.found.push(it.span);
        }

        walk::walk_template_literal(self, it);
    }
}
