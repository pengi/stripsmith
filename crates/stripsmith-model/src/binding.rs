use std::collections::{BTreeMap, BTreeSet};

use minijinja::syntax::SyntaxConfig;
use minijinja::value::Serde;
use minijinja::{Environment, UndefinedBehavior};
use serde_json::{Map, Value};

use crate::element::Node;
use crate::error::ModelError;
use crate::template::{Template, WhenMissing};

/// Template with every placeholder string replaced by its rendered value.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundTemplate {
    /// Copy of the template whose template strings hold final text.
    pub template: Template,
    /// Value of every declared field as used for rendering.
    pub values: Map<String, Value>,
}

fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    // Content such as "Line 1\n" must keep its trailing newline; minijinja
    // strips one by default.
    if let Ok(syntax) = SyntaxConfig::builder().keep_trailing_newline(true).build() {
        env.set_syntax(syntax);
    }
    env
}

fn has_markup(source: &str) -> bool {
    source.contains("{{") || source.contains("{%") || source.contains("{#")
}

/// Returns the top-level variable names a template string references,
/// excluding minijinja globals such as `range`.
pub fn placeholders(source: &str) -> Result<BTreeSet<String>, String> {
    if !has_markup(source) {
        return Ok(BTreeSet::new());
    }
    let env = environment();
    let tmpl = env.template_from_str(source).map_err(|e| e.to_string())?;
    let globals: BTreeSet<&str> = env.globals().map(|(name, _)| name).collect();
    Ok(tmpl
        .undeclared_variables(false)
        .into_iter()
        .filter(|name| !globals.contains(name.as_str()))
        .collect())
}

/// Returns the variable names a node's template strings reference.
pub fn element_placeholders(element: &Node) -> Result<BTreeSet<String>, ModelError> {
    let mut out = BTreeSet::new();
    for (_, source) in element.kind.template_strings() {
        let names = placeholders(source).map_err(|reason| ModelError::PlaceholderSyntax {
            element: element.id.clone(),
            reason,
        })?;
        out.extend(names);
    }
    Ok(out)
}

/// Returns the referenced variable names per element id, for elements that
/// reference any.
pub fn template_placeholders(
    template: &Template,
) -> Result<BTreeMap<String, BTreeSet<String>>, ModelError> {
    let mut out = BTreeMap::new();
    for n in template.walk() {
        let names = element_placeholders(n.element.node())?;
        if !names.is_empty() {
            out.insert(n.element.id().to_owned(), names);
        }
    }
    Ok(out)
}

/// Returns the value of every declared field: from `data`, else as the
/// field's `when_missing` says. Keys of `data` that are not fields are
/// ignored; `null` counts as absent.
pub fn resolve_values(
    template: &Template,
    data: &Map<String, Value>,
) -> Result<Map<String, Value>, ModelError> {
    let mut values = Map::new();
    for field in &template.fields {
        let value = match data.get(&field.name) {
            Some(v) if !v.is_null() => v.clone(),
            _ => match &field.when_missing {
                WhenMissing::Default(d) => Value::String(d.clone()),
                WhenMissing::Required => {
                    return Err(ModelError::MissingValue(field.name.clone()));
                }
                WhenMissing::Empty => Value::String(String::new()),
            },
        };
        values.insert(field.name.clone(), value);
    }
    Ok(values)
}

/// Renders every placeholder of the template with `data`. Placeholders that
/// name no declared field fail (strict undefined behaviour).
pub fn bind(template: &Template, data: &Map<String, Value>) -> Result<BoundTemplate, ModelError> {
    let values = resolve_values(template, data)?;
    let env = environment();
    let ctx = minijinja::Value::from(Serde(&values));
    let mut bound = template.clone();
    let mut result = Ok(());
    bound.for_each_node_mut(|e| {
        if result.is_ok() {
            result = bind_element(&env, &ctx, e);
        }
    });
    result?;
    Ok(BoundTemplate {
        template: bound,
        values,
    })
}

/// Renders the placeholders of one element in place.
fn bind_element(
    env: &Environment<'_>,
    ctx: &minijinja::Value,
    e: &mut Node,
) -> Result<(), ModelError> {
    let id = e.id.clone();
    for source in e.kind.template_strings_mut() {
        if !has_markup(source) {
            continue;
        }
        let tmpl = env
            .template_from_str(source)
            .map_err(|err| ModelError::PlaceholderSyntax {
                element: id.clone(),
                reason: err.to_string(),
            })?;
        let rendered = tmpl
            .render(ctx)
            .map_err(|err| ModelError::PlaceholderRender {
                element: id.clone(),
                reason: err.to_string(),
            })?;
        *source = rendered;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_listing() {
        let names =
            placeholders("{{ name }} {{ id | upper }} {% for i in range(2) %}{{ i }}{% endfor %}")
                .unwrap();
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["id", "name"]);
        assert!(placeholders("plain").unwrap().is_empty());
        assert!(placeholders("{{ broken").is_err());
    }
}
