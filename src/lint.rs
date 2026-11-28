use crate::config::Config;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use std::collections::HashSet;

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
    };

    let mut finder = TemplateFinder {
        lines: &linter.lines,
        found: Vec::new(),
    };

    finder.visit_program(&ret.program);
    linter.tall_templates = finder.found;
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

        let edits: Vec<Edit> = result
            .diagnostics
            .into_iter()
            .filter_map(|d| d.fix)
            .collect();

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

        let base = self.indent_of_line(self.lines.line(span.start));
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

        let base = self.indent_of_line(line);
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
        let base = self.indent_of_line(line);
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

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let [arg] = it.arguments.as_slice()
            && matches!(arg, Argument::JSXElement(_) | Argument::JSXFragment(_))
        {
            self.call_args.insert(arg.span().start);
        }

        walk::walk_call_expression(self, it);
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let open = &it.opening_element;
        let splits = self.props_need_split(open);

        self.check_wrap(it.span, splits, Some(open.span.start));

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

    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if let BindingPattern::ObjectPattern(op) = &it.pattern {
            self.param_patterns.insert(op.span.start);
        }

        walk::walk_formal_parameter(self, it);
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

struct TemplateFinder<'l> {
    lines: &'l LineIndex,
    found: Vec<Span>,
}

impl<'a> Visit<'a> for TemplateFinder<'_> {
    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        if self.lines.line(it.span.start) != self.lines.line(it.span.end - 1) {
            self.found.push(it.span);
        }

        walk::walk_template_literal(self, it);
    }
}
