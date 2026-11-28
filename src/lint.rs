use crate::config::Config;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::scope::ScopeFlags;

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
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Category {
    Import,
    Decl,
    Type,
    Expr,
    Control,
    Exit,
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

    fn contains_multiline_function(&self, stmt: &Statement) -> bool {
        let mut finder = FnFinder {
            lines: &self.lines,
            found: false,
        };

        finder.visit_statement(stmt);

        finder.found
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
            _ => Category::Expr,
        };

        let blocky = matches!(base, Category::Control | Category::Type) && multiline;

        if blocky || self.contains_multiline_function(stmt) {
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

    fn check_collection(&mut self, kind: &str, span: Span, items: &[Span], has_hole: bool, last_is_rest: bool) {
        if !self.cfg.rules.multiline_collections || items.len() < 2 {
            return;
        }

        let open_line = self.lines.line(span.start);
        let close_line = self.lines.line(span.end - 1);
        let mut prev_line = open_line;
        let mut ok = true;

        for item in items {
            let start_line = self.lines.line(item.start);

            if start_line == prev_line {
                ok = false;
            }

            prev_line = self.lines.line(item.end.saturating_sub(1).max(item.start));
        }

        if close_line == prev_line {
            ok = false;
        }

        if ok {
            return;
        }

        let fix = if has_hole { None } else { self.build_collection_fix(span, items, last_is_rest) };

        self.report(
            "multiline-collections",
            span.start,
            format!("{kind} with more than one entry should list one entry per line"),
            fix,
        );
    }

    fn build_collection_fix(&self, span: Span, items: &[Span], last_is_rest: bool) -> Option<Edit> {
        let inside_item = |c: &Span| items.iter().any(|i| c.start >= i.start && c.end <= i.end);
        let stray_comment = self
            .comments
            .iter()
            .any(|c| c.start > span.start && c.end < span.end && !inside_item(c));

        if stray_comment {
            return None;
        }

        let open_line = self.lines.line(span.start);
        let base = self.indent_of_line(open_line);
        let inner = format!("{base}{}", " ".repeat(self.cfg.options.indent));
        let open = &self.src[span.start as usize..span.start as usize + 1];
        let close = &self.src[span.end as usize - 1..span.end as usize];
        let mut parts = Vec::with_capacity(items.len());

        for item in items {
            let text = &self.src[item.start as usize..item.end as usize];

            if text.contains('`') && text.contains('\n') {
                return None;
            }

            let item_line = self.lines.line(item.start);
            let starts_line = self.src[self.lines.line_start(item_line) as usize..item.start as usize]
                .trim()
                .is_empty();
            let old_indent = if starts_line { self.indent_of_line(item_line) } else { base };

            parts.push(reindent(text, old_indent.len(), inner.len()));
        }

        let mut out = String::new();

        out.push_str(open);
        out.push('\n');

        for (i, part) in parts.iter().enumerate() {
            out.push_str(&inner);
            out.push_str(part);

            let last = i == parts.len() - 1;

            if !last || (self.cfg.options.trailing_comma && !last_is_rest) {
                out.push(',');
            }

            out.push('\n');
        }

        out.push_str(base);
        out.push_str(close);

        Some(Edit {
            start: span.start,
            end: span.end,
            text: out,
        })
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

    fn visit_ts_any_keyword(&mut self, it: &TSAnyKeyword) {
        if self.cfg.rules.no_any {
            self.report("no-any", it.span.start, "avoid `any`; use a real type or `unknown`", None);
        }
    }

    fn visit_array_expression(&mut self, it: &ArrayExpression<'a>) {
        let has_hole = it.elements.iter().any(|e| matches!(e, ArrayExpressionElement::Elision(_)));
        let items: Vec<Span> = it.elements.iter().map(|e| e.span()).collect();

        self.check_collection("array", it.span, &items, has_hole, false);
        walk::walk_array_expression(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let items: Vec<Span> = it.properties.iter().map(|p| p.span()).collect();

        self.check_collection("object", it.span, &items, false, false);
        walk::walk_object_expression(self, it);
    }

    fn visit_object_pattern(&mut self, it: &ObjectPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let mut items: Vec<Span> = it.properties.iter().map(|p| p.span).collect();

            if let Some(rest) = &it.rest {
                items.push(rest.span);
            }

            self.check_collection("destructured object", it.span, &items, false, it.rest.is_some());
        }

        walk::walk_object_pattern(self, it);
    }

    fn visit_array_pattern(&mut self, it: &ArrayPattern<'a>) {
        if self.cfg.options.include_destructuring {
            let has_hole = it.elements.iter().any(|e| e.is_none());
            let mut items: Vec<Span> = it.elements.iter().flatten().map(|p| p.span()).collect();

            if let Some(rest) = &it.rest {
                items.push(rest.span);
            }

            self.check_collection("destructured array", it.span, &items, has_hole, it.rest.is_some());
        }

        walk::walk_array_pattern(self, it);
    }
}

struct FnFinder<'l> {
    lines: &'l LineIndex,
    found: bool,
}

impl FnFinder<'_> {
    fn check(&mut self, span: Span) {
        if self.lines.line(span.start) != self.lines.line(span.end.saturating_sub(1)) {
            self.found = true;
        }
    }
}

impl<'a> Visit<'a> for FnFinder<'_> {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.check(it.span);
        walk::walk_function(self, it, flags);
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.check(it.span);
        walk::walk_arrow_function_expression(self, it);
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        self.check(it.span);
        walk::walk_class(self, it);
    }
}
