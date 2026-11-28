use crate::config::Config;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};

#[derive(Debug, Clone)]
pub struct Edit {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

#[derive(Debug, Clone)]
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

    if !ret.diagnostics.is_empty() {
        let msg = ret
            .diagnostics
            .first()
            .map(|d| d.to_string())
            .unwrap_or_else(|| "parse failed".into());

        return LintResult {
            diagnostics: Vec::new(),
            parse_error: Some(msg),
        };
    }

    let mut linter = Linter {
        src: source,
        cfg,
        lines: LineIndex::new(source),
        comments: ret.program.comments.iter().map(|c| c.span).collect(),
        diagnostics: Vec::new(),
        jsx_broken: Vec::new(),
        jsx_suppress: 0,
        skip: Default::default(),
    };

    linter.visit_program(&ret.program);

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

        let mut edits: Vec<Edit> = result.diagnostics.into_iter().filter_map(|d| d.fix).collect();

        if edits.is_empty() {
            break;
        }

        edits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));

        let mut accepted: Vec<Edit> = Vec::new();

        for edit in edits {
            let overlaps = accepted.last().is_some_and(|prev| edit.start <= prev.end);

            if !overlaps {
                accepted.push(edit);
            }
        }

        for edit in accepted.iter().rev() {
            text.replace_range(edit.start as usize..edit.end as usize, &edit.text);
        }
    }

    let result = lint(&text, source_type, cfg);

    (text, result)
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

    fn line_start(&self, line: usize) -> u32 {
        self.starts[line]
    }
}

struct Linter<'s, 'c> {
    src: &'s str,
    cfg: &'c Config,
    lines: LineIndex,
    comments: Vec<Span>,
    diagnostics: Vec<Diagnostic>,
    jsx_broken: Vec<bool>,
    jsx_suppress: u32,
    skip: std::collections::HashSet<u32>,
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
    fn report(&mut self, rule: &'static str, offset: u32, message: impl Into<String>, fix: Option<Edit>) {
        self.diagnostics.push(Diagnostic {
            rule,
            offset,
            message: message.into(),
            fix,
        });
    }

    fn is_multiline(&self, span: Span) -> bool {
        self.lines.line(span.start) != self.lines.line(span.end.saturating_sub(1).max(span.start))
    }

    fn indent_of_line(&self, line: usize) -> &'s str {
        let start = self.lines.line_start(line) as usize;
        let rest = &self.src[start..];
        let len = rest.len() - rest.trim_start_matches([' ', '\t']).len();

        &rest[..len]
    }

    fn has_blank_line_between(&self, from_line: usize, to_line: usize) -> bool {
        (from_line + 1..to_line).any(|l| {
            let start = self.lines.line_start(l) as usize;
            let end = self
                .lines
                .starts
                .get(l + 1)
                .map(|&e| e as usize)
                .unwrap_or(self.src.len());

            self.src[start..end].trim().is_empty()
        })
    }

    fn category(&self, stmt: &Statement) -> Category {
        let multiline = self.is_multiline(stmt.span());

        let base = match stmt {
            Statement::ImportDeclaration(_) => Category::Import,
            Statement::FunctionDeclaration(_) | Statement::ClassDeclaration(_) | Statement::BlockStatement(_) => {
                return Category::Block;
            }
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
            Statement::VariableDeclaration(_) | Statement::ExportNamedDeclaration(_) => Category::Decl,
            Statement::ExpressionStatement(_) => {
                let text = self.src[stmt.span().start as usize..].trim_start_matches("await ");
                let assert = ["expect(", "expect.", "assert(", "assert."].iter().any(|p| text.starts_with(p));

                if assert { Category::Assert } else { Category::Expr }
            }
            _ => Category::Expr,
        };

        if multiline {
            Category::Block
        } else {
            base
        }
    }

    fn check_spacing(&mut self, stmts: &[Statement]) {
        for pair in stmts.windows(2) {
            let (prev, cur) = (&pair[0], &pair[1]);
            let prev_end = prev.span().end;
            let prev_line = self.lines.line(prev_end.saturating_sub(1));
            let cur_line = self.lines.line(cur.span().start);

            if prev_line == cur_line || self.has_blank_line_between(prev_line, cur_line) {
                continue;
            }

            let is_return = matches!(cur, Statement::ReturnStatement(_));

            let rule = if is_return {
                if !self.cfg.rules.blank_before_return {
                    continue;
                }

                "blank-before-return"
            } else {
                if !self.cfg.rules.logical_spacing {
                    continue;
                }

                let (a, b) = (self.category(prev), self.category(cur));

                if a != Category::Block && b != Category::Block && a == b {
                    continue;
                }

                "logical-spacing"
            };

            let nl = self.src[prev_end as usize..]
                .find('\n')
                .map(|i| prev_end + i as u32);

            let message = if is_return {
                "expected a blank line before return"
            } else {
                "expected a blank line between logical steps"
            };

            let fix = nl.map(|pos| Edit {
                start: pos,
                end: pos,
                text: "\n".into(),
            });

            self.report(rule, cur.span().start, message, fix);
        }
    }

    fn line_text(&self, line: usize) -> &'s str {
        let start = self.lines.line_start(line) as usize;
        let end = self.lines.starts.get(line + 1).map(|&e| e as usize - 1).unwrap_or(self.src.len());

        &self.src[start..end]
    }

    fn is_guarded(&self, line: usize) -> bool {
        line > 0
            && ["// @ts-expect-error", "// @ts-ignore", "// eslint-disable-next-line"]
                .iter()
                .any(|d| self.line_text(line - 1).trim_start().starts_with(d))
    }

    fn needs_split(&self, span: Span, items: &[Option<Span>], simple: bool) -> bool {
        let open_line = self.lines.line(span.start);

        if !self.cfg.rules.multiline_collections
            || self.jsx_suppress > 0
            || self.skip.contains(&span.start)
            || items.iter().flatten().count() < 2
            || self.is_guarded(open_line)
        {
            return false;
        }

        if !self.is_multiline(span) {
            let width = self.line_text(open_line).trim_end().chars().count();

            return !simple || width > self.cfg.options.print_width;
        }

        let mut prev_line = open_line;

        for item in items.iter().flatten() {
            if self.lines.line(item.start) == prev_line {
                return true;
            }

            prev_line = self.lines.line(item.end.saturating_sub(1).max(item.start));
        }

        self.lines.line(span.end - 1) == prev_line
    }

    fn check_collection(&mut self, kind: &str, span: Span, items: &[Option<Span>], simple: bool, last_is_rest: bool) {
        if !self.needs_split(span, items, simple) {
            return;
        }

        let fix = self.build_split_fix(span, items, last_is_rest);

        self.report(
            "multiline-collections",
            span.start,
            format!("{kind} should list one entry per line"),
            fix,
        );
    }

    fn build_split_fix(&self, span: Span, items: &[Option<Span>], last_is_rest: bool) -> Option<Edit> {
        let inside_item = |c: &Span| items.iter().flatten().any(|i| c.start >= i.start && c.end <= i.end);
        let stray_comment = self
            .comments
            .iter()
            .any(|c| c.start > span.start && c.end < span.end && !inside_item(c));

        if stray_comment || items.last().is_some_and(|i| i.is_none()) {
            return None;
        }

        let base = self.indent_of_line(self.lines.line(span.start));
        let inner = format!("{base}{}", " ".repeat(self.cfg.options.indent));
        let mut out = format!("{}\n", &self.src[span.start as usize..span.start as usize + 1]);

        for (i, item) in items.iter().enumerate() {
            let part = match item {
                Some(item) => {
                    let text = &self.src[item.start as usize..item.end as usize];

                    if text.contains('`') && text.contains('\n') {
                        return None;
                    }

                    let item_line = self.lines.line(item.start);
                    let starts_line = self.src[self.lines.line_start(item_line) as usize..item.start as usize]
                        .trim()
                        .is_empty();
                    let old_indent = if starts_line { self.indent_of_line(item_line) } else { base };

                    reindent(text, old_indent.len(), inner.len())
                }
                None => String::new(),
            };
            let last = i == items.len() - 1;
            let comma = if !last || (self.cfg.options.trailing_comma && !last_is_rest) { "," } else { "" };

            out.push_str(&format!("{inner}{part}{comma}\n"));
        }

        out.push_str(base);
        out.push_str(&self.src[span.end as usize - 1..span.end as usize]);

        Some(Edit {
            start: span.start,
            end: span.end,
            text: out,
        })
    }

    fn jsx_tag_is_broken(&self, el: &JSXElement) -> bool {
        let open = &el.opening_element;
        let mut prev_line = self.lines.line(open.span.start);

        for attr in &open.attributes {
            let line = self.lines.line(attr.span().start);

            if line <= prev_line {
                return false;
            }

            prev_line = line;
        }

        let Some(close) = &el.closing_element else {
            return true;
        };

        let inner = &self.src[open.span.end as usize..close.span.start as usize];

        inner.trim().is_empty()
            || (inner[..inner.len() - inner.trim_start().len()].contains('\n')
                && inner[inner.trim_end().len()..].contains('\n'))
    }
}

fn simple_expr(e: &Expression) -> bool {
    match e {
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::Identifier(_)
        | Expression::ThisExpression(_) => true,
        Expression::TemplateLiteral(t) => t.expressions.iter().all(simple_expr),
        Expression::StaticMemberExpression(m) => simple_expr(&m.object),
        Expression::ComputedMemberExpression(m) => simple_expr(&m.object) && simple_expr(&m.expression),
        Expression::PrivateFieldExpression(m) => simple_expr(&m.object),
        Expression::UnaryExpression(u) => simple_expr(&u.argument),
        Expression::TSAsExpression(x) => simple_expr(&x.expression),
        Expression::TSNonNullExpression(x) => simple_expr(&x.expression),
        Expression::ParenthesizedExpression(x) => simple_expr(&x.expression),
        Expression::CallExpression(c) => simple_expr(&c.callee) && c.arguments.iter().all(simple_arg),
        Expression::NewExpression(c) => simple_expr(&c.callee) && c.arguments.iter().all(simple_arg),
        _ => false,
    }
}

fn simple_arg(a: &Argument) -> bool {
    match a {
        Argument::SpreadElement(s) => simple_expr(&s.argument),
        _ => a.as_expression().is_some_and(simple_expr),
    }
}

fn simple_binding(p: &BindingPattern) -> bool {
    match p {
        BindingPattern::BindingIdentifier(_) => true,
        BindingPattern::AssignmentPattern(a) => simple_binding(&a.left) && simple_expr(&a.right),
        _ => false,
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
        self.check_spacing(it);
        walk::walk_statements(self, it);
    }

    fn visit_function_body(&mut self, it: &FunctionBody<'a>) {
        let saved = std::mem::take(&mut self.jsx_suppress);

        walk::walk_function_body(self, it);
        self.jsx_suppress = saved;
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let broken = self.jsx_tag_is_broken(it);

        self.jsx_broken.push(broken);
        walk::walk_jsx_element(self, it);
        self.jsx_broken.pop();
    }

    fn visit_jsx_attribute(&mut self, it: &JSXAttribute<'a>) {
        let suppress = !self.jsx_broken.last().copied().unwrap_or(true) as u32;

        self.jsx_suppress += suppress;
        walk::walk_jsx_attribute(self, it);
        self.jsx_suppress -= suppress;
    }

    fn visit_formal_parameters(&mut self, it: &FormalParameters<'a>) {
        let typed_pattern = it.items.iter().find_map(|p| match &p.pattern {
            BindingPattern::ObjectPattern(op) if p.type_annotation.is_some() => Some(op),
            _ => None,
        });
        let wrapped = self.src[it.span.start as usize..].starts_with('(');

        if let Some(op) = typed_pattern {
            let mut items: Vec<Option<Span>> = op.properties.iter().map(|p| Some(p.span)).collect();
            let simple = op.properties.iter().all(|p| simple_binding(&p.value));

            items.extend(op.rest.as_ref().map(|r| Some(r.span)));

            if wrapped && !self.is_multiline(it.span) && self.needs_split(op.span, &items, simple) {
                let mut params: Vec<Option<Span>> = it.items.iter().map(|p| Some(p.span)).collect();

                params.extend(it.rest.as_ref().map(|r| Some(r.span)));

                let fix = self.build_split_fix(it.span, &params, it.rest.is_some());

                self.skip.insert(op.span.start);
                self.report("multiline-collections", it.span.start, "typed destructured parameter should sit on its own line", fix);
            }
        }

        walk::walk_formal_parameters(self, it);
    }

    fn visit_array_expression(&mut self, it: &ArrayExpression<'a>) {
        let items: Vec<Option<Span>> = it
            .elements
            .iter()
            .map(|e| (!matches!(e, ArrayExpressionElement::Elision(_))).then(|| e.span()))
            .collect();
        let simple = it.elements.iter().all(|e| match e {
            ArrayExpressionElement::SpreadElement(s) => simple_expr(&s.argument),
            ArrayExpressionElement::Elision(_) => true,
            _ => e.as_expression().is_some_and(simple_expr),
        });

        self.check_collection("array", it.span, &items, simple, false);
        walk::walk_array_expression(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let items: Vec<Option<Span>> = it.properties.iter().map(|p| Some(p.span())).collect();
        let simple = it.properties.iter().all(|p| match p {
            ObjectPropertyKind::ObjectProperty(p) => !p.method && p.kind == PropertyKind::Init && simple_expr(&p.value),
            ObjectPropertyKind::SpreadProperty(s) => simple_expr(&s.argument),
        });

        self.check_collection("object", it.span, &items, simple, false);
        walk::walk_object_expression(self, it);
    }

    fn visit_object_pattern(&mut self, it: &ObjectPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let mut items: Vec<Option<Span>> = it.properties.iter().map(|p| Some(p.span)).collect();
            let simple = it.properties.iter().all(|p| simple_binding(&p.value));

            items.extend(it.rest.as_ref().map(|r| Some(r.span)));
            self.check_collection("destructured object", it.span, &items, simple, it.rest.is_some());
        }

        walk::walk_object_pattern(self, it);
    }

    fn visit_array_pattern(&mut self, it: &ArrayPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let mut items: Vec<Option<Span>> = it.elements.iter().map(|e| e.as_ref().map(|p| p.span())).collect();
            let simple = it.elements.iter().flatten().all(simple_binding);

            items.extend(it.rest.as_ref().map(|r| Some(r.span)));
            self.check_collection("destructured array", it.span, &items, simple, it.rest.is_some());
        }

        walk::walk_array_pattern(self, it);
    }
}
