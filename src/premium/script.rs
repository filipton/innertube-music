//! A single player version, scoped to the caller's resolver. Only the two URL
//! parameters enter the interpreter. It has no host bindings.
use oxc_allocator::Allocator;
use oxc_ast::ast::{Argument, ArrayExpressionElement, AssignmentTarget, BinaryExpression, BinaryOperator, CallExpression, Expression, FormalParameters, FunctionBody, MemberExpression, NewExpression, ObjectProperty, Statement, VariableDeclarator};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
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

/// Where a string table keeps the names that set the redirect flag. The television builds read every
/// name as `table[local ^ number]`, so only the distances between the three positions are constant.
#[derive(Clone, Copy)]
struct Redirect {
    set: u32,
    alr: u32,
    yes: u32,
}

/// The position within a table: the number, and whether a local value is mixed into it.
fn position(expr: &Expression<'_>) -> Option<(u32, bool)> {
    match expr.without_parentheses() {
        Expression::NumericLiteral(number) => Some((whole(number.value)?, false)),
        Expression::BinaryExpression(mixed) if mixed.operator == BinaryOperator::BitwiseXOR => match (&mixed.left, &mixed.right) {
            (Expression::Identifier(_), Expression::NumericLiteral(number)) | (Expression::NumericLiteral(number), Expression::Identifier(_)) => {
                Some((whole(number.value)?, true))
            }
            _ => None,
        },
        _ => None,
    }
}

fn whole(number: f64) -> Option<u32> {
    let value = number as u32;
    (f64::from(value) == number).then_some(value)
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
    names: Option<Redirect>,
    /// The local value its names are read with, when the redirect flag is written through a table.
    key: Option<u32>,
    /// The shared slot that local value is taken from (`slot % modulus`).
    slot: Option<(Span, u32)>,
}

impl<'a> Markers<'a> {
    fn new(params: &FormalParameters<'a>, names: Option<Redirect>) -> Self {
        // The builder takes the URL, the query field name and the signature.
        let signature_key = match params.items.as_slice() {
            [_, key, _, ..] => key.pattern.get_identifier_name().map(|name| name.as_str()),
            _ => None,
        };
        Self { signature_key, names, ..Self::default() }
    }
}

impl Markers<'_> {
    /// `url[table[k ^ set]](table[k ^ alr], table[k ^ yes])`
    fn redirects(&mut self, call: &CallExpression<'_>) {
        let (Some(names), [Argument::ComputedMemberExpression(first), Argument::ComputedMemberExpression(second)]) = (self.names, call.arguments.as_slice()) else { return };
        let Expression::ComputedMemberExpression(method) = &call.callee else { return };
        let Expression::ComputedMemberExpression(method) = &method.expression else { return };
        let [Some(set), Some(alr), Some(yes)] = [&method.expression, &first.expression, &second.expression].map(position) else { return };
        let key = set.0 ^ names.set;
        if key == alr.0 ^ names.alr && key == yes.0 ^ names.yes && [set.1, alr.1, yes.1] == [key != 0; 3] {
            self.redirect = true;
            self.key = (key != 0).then_some(key);
        }
    }

    /// What has to run before every call of the builder, or None when it can never be called.
    fn prime(&self, source: &str) -> Option<String> {
        let Some(key) = self.key else { return Some(String::new()) };
        let (slot, modulus) = self.slot?;
        (key < modulus).then(|| format!("()=>{{{}={key}}}", slot.source_text(source)))
    }
}

impl<'a> Visit<'a> for Markers<'a> {
    fn visit_variable_declarator(&mut self, var: &VariableDeclarator<'a>) {
        if self.slot.is_none() {
            if let Some(Expression::BinaryExpression(value)) = &var.init {
                self.slot = slot(value);
            }
        }
        walk::walk_variable_declarator(self, var);
    }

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
        self.redirects(call);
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

fn slot(value: &BinaryExpression<'_>) -> Option<(Span, u32)> {
    let Expression::NumericLiteral(modulus) = &value.right else { return None };
    (value.operator == BinaryOperator::Remainder && value.left.is_member_expression()).then_some((value.left.span(), whole(modulus.value)?))
}

fn string_table(expr: &Expression<'_>) -> Option<Vec<String>> {
    if let Expression::ArrayExpression(list) = expr {
        let text = |e: &ArrayExpressionElement<'_>| if let ArrayExpressionElement::StringLiteral(s) = e { Some(s.value.to_string()) } else { None };
        return list.elements.iter().map(text).collect::<Option<Vec<_>>>().filter(|names| !names.is_empty());
    }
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
    names: Option<Redirect>,
    /// The URL builder, and what has to run before each of its calls.
    entry: Option<(String, String)>,
    timestamp: Option<u32>,
}

impl<'a> Index<'a> {
    fn property<'b>(&'b self, member: &'b MemberExpression<'_>) -> Option<&'b str> {
        if let Some(name) = member.static_property_name() {
            return Some(name);
        }
        let MemberExpression::ComputedMemberExpression(field) = member else { return None };
        let Expression::ComputedMemberExpression(key) = &field.expression else { return None };
        let table = match &key.object {
            Expression::Identifier(id) => id.name.to_string(),
            table => self.member_path(table.as_member_expression()?)?,
        };
        let Expression::NumericLiteral(index) = &key.expression else { return None };
        self.tables.get(&table)?.get(whole(index.value)? as usize).map(String::as_str)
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
            if let Some(prime) = markers.prime(self.source) {
                self.entry = Some((name.clone(), prime));
            }
        }
        self.definitions.insert(name, (source, Vec::new()));
    }

    fn expression(&mut self, name: String, expr: &Expression<'_>) {
        let expr = expr.without_parentheses();
        if let Some(table) = string_table(expr) {
            let find = |name: &str| table.iter().position(|n| n == name).and_then(|i| u32::try_from(i).ok());
            if let (Some(set), Some(alr), Some(yes)) = (find("set"), find("alr"), find("yes")) {
                self.names = Some(Redirect { set, alr, yes });
            }
            self.tables.insert(name.clone(), table);
        }
        if let Some(path) = expr.get_member_expr().and_then(|m| self.member_path(m)) {
            if let Some(ty) = path.strip_suffix(".prototype") {
                self.aliases.insert(name, ty.to_owned());
                return;
            }
        }
        let mut markers = match expr {
            Expression::FunctionExpression(f) => Markers::new(&f.params, self.names),
            Expression::ArrowFunctionExpression(f) => Markers::new(&f.params, self.names),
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
                        let mut markers = Markers::new(&f.params, index.names);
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
        if let (Some(timestamp), Some((entry, prime))) = (index.timestamp, index.entry) {
            return Some((timestamp, serde_json::to_string(&(namespace.as_str(), entry, index.definitions, prime)).ok()?));
        }
    }
    None
}
