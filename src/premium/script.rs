//! A single player version, scoped to the caller's resolver. Only the two URL
//! parameters enter the interpreter. It has no host bindings.
use oxc_allocator::Allocator;
use oxc_ast::ast::{Argument, AssignmentTarget, CallExpression, Expression, FormalParameters, FunctionBody, MemberExpression, NewExpression, ObjectProperty, Statement};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use rquickjs::{Context, Function, Object, Runtime};
use std::collections::HashMap;

pub(super) struct Script {
    context: Context,
}

impl Script {
    pub fn load(program: &str) -> Option<Self> {
        let runtime = Runtime::new().ok()?;
        runtime.set_memory_limit(32 << 20);
        runtime.set_max_stack_size(256 << 10);
        let context = Context::full(&runtime).ok()?;
        let script = Self { context };
        script.budget();
        script
            .context
            .with(|ctx| -> rquickjs::Result<()> {
                let init: Function = ctx.eval(include_str!("prepare.js"))?;
                let solver: Object = init.call((program,))?;
                ctx.globals().set("solver", solver)
            })
            .ok()?;
        Some(script)
    }

    // QuickJS calls the interrupt handler periodically while executing bytecode.
    fn budget(&self) {
        let mut left = 2000;
        self.context.runtime().set_interrupt_handler(Some(Box::new(move || {
            left -= 1;
            left <= 0
        })));
    }

    pub fn apply(&self, s: &str, n: &str) -> Option<(String, String)> {
        self.budget();
        self.context.with(|ctx| {
            let solver: Object = ctx.globals().get("solver").ok()?;
            let transform: Function = solver.get("transform").ok()?;
            let values: Vec<String> = transform.call((s, n)).ok()?;
            let [sig, token]: [String; 2] = values.try_into().ok()?;
            if !s.is_empty() && (sig.is_empty() || sig == s) {
                return None;
            }
            if !n.is_empty() && (token.is_empty() || token == n || token.starts_with("enhanced_except_")) {
                return None;
            }
            Some((sig, token))
        })
    }

    pub fn prepared(&self) -> Option<String> {
        self.budget();
        self.context.with(|ctx| {
            let solver: Object = ctx.globals().get("solver").ok()?;
            let prepared: Function = solver.get("prepared").ok()?;
            prepared.call(()).ok()
        })
    }
}

/// The player sets the redirect flag on a newly constructed media URL. Its
/// local names, quote style and surrounding statements vary between builds.
#[derive(Default)]
struct Markers<'a> {
    timestamp: Option<u32>,
    signature_key: Option<&'a str>,
    writes_signature: bool,
    redirect: bool,
    constructor: bool,
}

impl<'a> Markers<'a> {
    fn new(params: &FormalParameters<'a>) -> Self {
        // The builder takes the URL, the query field name and the signature.
        let signature_key = match params.items.as_slice() {
            [_, key, _, ..] => key.pattern.get_identifier_name().map(|name| name.as_str()),
            _ => None,
        };
        Self { signature_key, ..Self::default() }
    }
}

impl<'a> Visit<'a> for Markers<'a> {
    fn visit_object_property(&mut self, field: &ObjectProperty<'a>) {
        if self.timestamp.is_none() && field.key.is_specific_static_name("signatureTimestamp") {
            if let Expression::NumericLiteral(number) = field.value.without_parentheses() {
                let days = number.value as u32;
                if days != 0 && f64::from(days) == number.value {
                    self.timestamp = Some(days);
                }
            }
        }
        walk::walk_object_property(self, field);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let [Argument::StringLiteral(name), Argument::StringLiteral(value)] = call.arguments.as_slice() {
            self.redirect |= name.value == "alr" && value.value == "yes" && call.callee.is_member_expression();
        }
        if let [Argument::Identifier(key), _] = call.arguments.as_slice() {
            self.writes_signature |= Some(key.name.as_str()) == self.signature_key && call.callee.is_member_expression();
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_new_expression(&mut self, expr: &NewExpression<'a>) {
        self.constructor = true;
        walk::walk_new_expression(self, expr);
    }
}

fn string_table(expr: &Expression<'_>) -> Option<Vec<String>> {
    let Expression::CallExpression(call) = expr else { return None };
    let member = call.callee.get_member_expr()?;
    let Expression::StringLiteral(values) = member.object() else { return None };
    let [Argument::StringLiteral(separator)] = call.arguments.as_slice() else { return None };
    if member.static_property_name()? != "split" || separator.value.is_empty() {
        return None;
    }
    Some(values.value.split(separator.value.as_str()).map(str::to_owned).collect())
}

type Definition<'a> = (&'a str, Vec<(String, &'a str)>);

/// The outer function assigns the player's helpers and their prototype methods.
/// Some builds use a shared alias for successive prototypes.
#[derive(Default)]
struct Index<'a> {
    source: &'a str,
    namespace: &'a str,
    definitions: HashMap<String, Definition<'a>>,
    aliases: HashMap<String, String>,
    tables: HashMap<String, Vec<String>>,
    entry: Option<String>,
    timestamp: Option<u32>,
}

impl<'a> Index<'a> {
    fn property<'b>(&'b self, member: &'b MemberExpression<'_>) -> Option<&'b str> {
        if let Some(name) = member.static_property_name() {
            return Some(name);
        }
        let MemberExpression::ComputedMemberExpression(field) = member else { return None };
        let Expression::ComputedMemberExpression(key) = &field.expression else { return None };
        let table = key.object.get_identifier_reference()?;
        let Expression::NumericLiteral(index) = &key.expression else { return None };
        let slot = index.value as u32;
        if f64::from(slot) != index.value {
            return None;
        }
        self.tables.get(table.name.as_str())?.get(slot as usize).map(String::as_str)
    }

    fn member_path(&self, member: &MemberExpression<'_>) -> Option<String> {
        let mut name = match member.object().without_parentheses() {
            Expression::Identifier(id) => id.name.to_string(),
            expr => self.member_path(expr.as_member_expression()?)?,
        };
        let property = self.property(member)?;
        if property.contains('.') {
            return None;
        }
        name.push('.');
        name.push_str(property);
        Some(name)
    }

    fn add(&mut self, name: String, source: &'a str, markers: Markers<'_>) {
        self.timestamp = self.timestamp.or(markers.timestamp);
        if let Some((base, method)) = name.rsplit_once('.') {
            if let Some(ty) = base.strip_suffix(".prototype").or_else(|| self.aliases.get(base).map(String::as_str)) {
                if let Some((_, methods)) = self.definitions.get_mut(ty) {
                    methods.push((method.to_owned(), source));
                }
                return;
            }
            if base != self.namespace {
                return;
            }
        }
        if markers.writes_signature && markers.constructor && markers.redirect {
            self.entry = Some(name.clone());
        }
        self.definitions.insert(name, (source, Vec::new()));
    }

    fn expression(&mut self, name: String, expr: &Expression<'_>) {
        let expr = expr.without_parentheses();
        if let Some(table) = string_table(expr) {
            self.tables.insert(name.clone(), table);
        }
        if let Some(path) = expr.get_member_expr().and_then(|m| self.member_path(m)) {
            if let Some(ty) = path.strip_suffix(".prototype") {
                self.aliases.insert(name, ty.to_owned());
                return;
            }
        }
        let mut markers = match expr {
            Expression::FunctionExpression(f) => Markers::new(&f.params),
            Expression::ArrowFunctionExpression(f) => Markers::new(&f.params),
            _ => Markers::default(),
        };
        markers.visit_expression(expr);
        self.add(name, expr.span().source_text(self.source), markers);
    }

    fn assignment(&mut self, expr: &Expression<'_>) {
        match expr.without_parentheses() {
            Expression::SequenceExpression(sequence) => {
                for part in &sequence.expressions {
                    self.assignment(part);
                }
            }
            Expression::AssignmentExpression(assignment) if assignment.operator.is_assign() => {
                let name = match &assignment.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.to_string()),
                    target => target.as_member_expression().and_then(|m| self.member_path(m)),
                };
                if let Some(name) = name {
                    self.expression(name, &assignment.right);
                }
            }
            _ => {}
        }
    }

    fn read(body: &FunctionBody<'_>, source: &'a str, namespace: &'a str) -> Self {
        let mut index = Self { source, namespace, ..Self::default() };
        for stmt in &body.statements {
            match stmt {
                Statement::ExpressionStatement(stmt) => index.assignment(&stmt.expression),
                Statement::VariableDeclaration(vars) => {
                    for var in &vars.declarations {
                        if let (Some(name), Some(init)) = (var.id.get_identifier_name(), &var.init) {
                            index.expression(name.to_string(), init);
                        }
                    }
                }
                Statement::FunctionDeclaration(f) => {
                    if let (Some(name), Some(body)) = (&f.id, &f.body) {
                        let mut markers = Markers::new(&f.params);
                        markers.visit_function_body(body);
                        index.add(name.name.to_string(), f.span.source_text(source), markers);
                    }
                }
                _ => {}
            }
        }
        index
    }
}

pub(super) fn program(source: &str) -> Option<(u32, String)> {
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, SourceType::cjs()).parse();
    if !parsed.errors.is_empty() {
        return None;
    }
    for statement in &parsed.program.body {
        let Statement::ExpressionStatement(stmt) = statement else { continue };
        let expr = match stmt.expression.without_parentheses() {
            Expression::UnaryExpression(unary) => unary.argument.without_parentheses(),
            expr => expr,
        };
        let Expression::CallExpression(call) = expr else { continue };
        let callee = match call.callee.get_member_expr() {
            Some(m) if m.static_property_name() == Some("call") => m.object(),
            _ => &call.callee,
        };
        let (params, body) = match callee.without_parentheses() {
            Expression::FunctionExpression(f) => (&f.params, f.body.as_deref()),
            Expression::ArrowFunctionExpression(f) => (&f.params, Some(f.body.as_ref())),
            _ => continue,
        };
        let (Some(namespace), Some(body)) = (params.items.first().and_then(|param| param.pattern.get_identifier_name()), body) else { continue };
        let index = Index::read(body, source, namespace.as_str());
        if let (Some(timestamp), Some(entry)) = (index.timestamp, index.entry) {
            return Some((timestamp, serde_json::to_string(&(namespace.as_str(), entry, index.definitions)).ok()?));
        }
    }
    None
}
