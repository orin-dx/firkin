//! Whether a module runs code at load time that a bundler honoring `"sideEffects": false` could drop.
//!
//! The rule is syntactic and conservative. A top-level statement is side-effect-free only when it is an import with
//! bindings, an export or re-export, a function, class, enum, type or interface declaration, an ambient declaration,
//! or a variable binding whose initializer is a literal, a function or arrow, an object or array of those, or a call
//! annotated `/* @__PURE__ */` with such arguments. A statement that runs code by design (a bare `import "./x"`, an
//! expression statement, control flow, a decorator, a static block, `using`) is a certain effect; an initializer that
//! calls code the syntax cannot see into is a possible one. OXC's own `MayHaveSideEffects` analysis needs a semantic
//! pass to tell globals from locals, which the parse-only facts lack.

use oxc_ast::ast::{
    Argument, ArrayExpressionElement, BindingPattern, Class, ClassElement, Declaration, ExportDefaultDeclarationKind,
    Expression, ObjectPropertyKind, PropertyKey, Statement, TSNamespaceDeclaration, TSNamespaceDeclarationBody,
    UnaryOperator, VariableDeclaration, VariableDeclarationKind,
};

use crate::types::LoadEffect;

const CERTAIN: Option<LoadEffect> = Some(LoadEffect::Certain);
const POSSIBLE: Option<LoadEffect> = Some(LoadEffect::Possible);

/// The strongest load effect among the top-level statements of `body`, or `None` when none may have one.
pub(super) fn top_level_effect(body: &[Statement<'_>]) -> Option<LoadEffect> {
    body.iter().map(statement_effect).max().flatten()
}

fn possible_unless_pure(expr: &Expression<'_>) -> Option<LoadEffect> {
    if is_pure_expression(expr) { None } else { POSSIBLE }
}

fn statement_effect(stmt: &Statement<'_>) -> Option<LoadEffect> {
    match stmt {
        // An import with no bindings exists only to run the imported module.
        Statement::ImportDeclaration(import) => (!import.import_kind.is_type()
            && import.specifiers.as_ref().is_none_or(|specifiers| specifiers.is_empty()))
        .then_some(LoadEffect::Certain),
        Statement::ExportNamedDeclaration(_)
        | Statement::ExportFromDeclaration(_)
        | Statement::ExportAllDeclaration(_)
        | Statement::TSNamespaceExportDeclaration(_)
        | Statement::EmptyStatement(_) => None,
        Statement::ExportDeclaration(export) => declaration_effect(&export.declaration),
        Statement::ExportDefaultDeclaration(export) => match &export.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(_)
            | ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => None,
            ExportDefaultDeclarationKind::ClassDeclaration(class) => class_effect(class),
            other => other.as_expression().map_or(CERTAIN, possible_unless_pure),
        },
        Statement::TSExportAssignment(assign) => possible_unless_pure(&assign.expression),
        other => other.as_declaration().map_or(CERTAIN, declaration_effect),
    }
}

fn declaration_effect(decl: &Declaration<'_>) -> Option<LoadEffect> {
    match decl {
        Declaration::VariableDeclaration(var) => variable_effect(var),
        Declaration::ClassDeclaration(class) => class_effect(class),
        Declaration::TSNamespaceDeclaration(ns) => namespace_effect(ns),
        Declaration::FunctionDeclaration(_)
        | Declaration::TSTypeAliasDeclaration(_)
        | Declaration::TSInterfaceDeclaration(_)
        | Declaration::TSEnumDeclaration(_)
        | Declaration::TSExternalModuleDeclaration(_)
        | Declaration::TSGlobalDeclaration(_)
        | Declaration::TSImportEqualsDeclaration(_) => None,
    }
}

fn variable_effect(var: &VariableDeclaration<'_>) -> Option<LoadEffect> {
    if var.declare {
        return None;
    }
    // `using` declarations run a disposer when the module scope ends.
    if matches!(var.kind, VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing) {
        return CERTAIN;
    }
    var.declarations
        .iter()
        .map(|declarator| {
            // Destructuring reads properties, which may run getters.
            if matches!(declarator.id, BindingPattern::BindingIdentifier(_)) {
                declarator.init.as_ref().and_then(possible_unless_pure)
            } else {
                POSSIBLE
            }
        })
        .max()
        .flatten()
}

/// A class runs code by design through decorators and static blocks, and may through a static field initializer or
/// its `extends` expression.
fn class_effect(class: &Class<'_>) -> Option<LoadEffect> {
    if class.declare {
        return None;
    }
    if !class.decorators.is_empty() {
        return CERTAIN;
    }
    let heritage = class.heritage.as_ref().and_then(|heritage| possible_unless_pure(&heritage.expression));
    let members = class.body.body.iter().map(|element| match element {
        ClassElement::StaticBlock(_) => CERTAIN,
        ClassElement::MethodDefinition(method) => (!method.decorators.is_empty()).then_some(LoadEffect::Certain),
        ClassElement::PropertyDefinition(prop) if !prop.decorators.is_empty() => CERTAIN,
        ClassElement::AccessorProperty(prop) if !prop.decorators.is_empty() => CERTAIN,
        ClassElement::PropertyDefinition(prop) => {
            if prop.r#static {
                prop.value.as_ref().and_then(possible_unless_pure)
            } else {
                None
            }
        }
        ClassElement::AccessorProperty(prop) => {
            if prop.r#static {
                prop.value.as_ref().and_then(possible_unless_pure)
            } else {
                None
            }
        }
        ClassElement::TSIndexSignature(_) => None,
    });
    members.chain(std::iter::once(heritage)).max().flatten()
}

fn namespace_effect(ns: &TSNamespaceDeclaration<'_>) -> Option<LoadEffect> {
    if ns.declare {
        return None;
    }
    match &ns.body {
        TSNamespaceDeclarationBody::TSNamespaceDeclaration(inner) => namespace_effect(inner),
        TSNamespaceDeclarationBody::TSModuleBlock(block) => top_level_effect(&block.body),
    }
}

/// Whether evaluating `expr` cannot have an effect: literals, identifiers, functions, pure-annotated calls, and
/// objects, arrays, templates and unary operations built from those.
pub(super) fn is_pure_expression(expr: &Expression<'_>) -> bool {
    match expr {
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::Identifier(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_) => true,
        Expression::TemplateLiteral(template) => template.expressions.iter().all(is_pure_expression),
        Expression::ClassExpression(class) => class_effect(class).is_none(),
        Expression::CallExpression(call) => call.pure && call.arguments.iter().all(is_pure_argument),
        Expression::NewExpression(new) => new.pure && new.arguments.iter().all(is_pure_argument),
        Expression::UnaryExpression(unary) => {
            unary.operator != UnaryOperator::Delete && is_pure_expression(&unary.argument)
        }
        Expression::ArrayExpression(array) => array.elements.iter().all(|element| match element {
            ArrayExpressionElement::SpreadElement(_) => false,
            ArrayExpressionElement::Elision(_) => true,
            other => other.as_expression().is_some_and(is_pure_expression),
        }),
        Expression::ObjectExpression(object) => object.properties.iter().all(|property| match property {
            ObjectPropertyKind::ObjectProperty(prop) => is_pure_key(&prop.key) && is_pure_expression(&prop.value),
            ObjectPropertyKind::MethodProperty(method) => is_pure_key(&method.key),
            ObjectPropertyKind::SpreadProperty(_) => false,
        }),
        Expression::ParenthesizedExpression(inner) => is_pure_expression(&inner.expression),
        Expression::TSAsExpression(inner) => is_pure_expression(&inner.expression),
        Expression::TSSatisfiesExpression(inner) => is_pure_expression(&inner.expression),
        Expression::TSNonNullExpression(inner) => is_pure_expression(&inner.expression),
        Expression::TSTypeAssertion(inner) => is_pure_expression(&inner.expression),
        Expression::TSInstantiationExpression(inner) => is_pure_expression(&inner.expression),
        _ => false,
    }
}

fn is_pure_argument(arg: &Argument<'_>) -> bool {
    arg.as_expression().is_some_and(is_pure_expression)
}

fn is_pure_key(key: &PropertyKey<'_>) -> bool {
    key.as_expression().is_none_or(is_pure_expression)
}

#[cfg(test)]
mod tests;
