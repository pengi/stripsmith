use std::collections::{BTreeMap, BTreeSet};

use minijinja::syntax::SyntaxConfig;
use minijinja::value::Serde;
use minijinja::{Environment, ErrorKind, UndefinedBehavior};
use serde_json::{Map, Value};

use crate::element::Node;
use crate::error::ModelError;
use crate::template::{Field, Template, WhenMissing};

/// Template with every placeholder string replaced by its rendered value.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundTemplate {
    /// Copy of the template whose template strings hold final text, or
    /// stand-in text for the elements in `incomplete`.
    pub template: Template,
    /// Value of every declared field as used for rendering.
    pub values: Map<String, Value>,
    /// Required fields without a value ([`missing_fields`]), in field
    /// order.
    pub missing: Vec<String>,
    /// Missing fields each element references, by element id and in field
    /// order; elements that reference none are absent.
    pub incomplete: BTreeMap<String, Vec<String>>,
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

impl Field {
    /// Returns whether the field is required and `data` gives it no value:
    /// absent, `null`, or text that is empty or whitespace only.
    pub fn is_missing(&self, data: &Map<String, Value>) -> bool {
        self.when_missing == WhenMissing::Required
            && match data.get(&self.name) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.trim().is_empty(),
                Some(_) => false,
            }
    }

    /// Returns the text shown in place of a missing value: the field's
    /// placeholder, `{{ name }}`.
    pub fn stand_in(&self) -> String {
        format!("{{{{ {} }}}}", self.name)
    }
}

/// Returns the names of the required fields `data` gives no value for
/// ([`Field::is_missing`]), in field order. Such a row renders with
/// stand-ins and does not print.
pub fn missing_fields<'a>(template: &'a Template, data: &Map<String, Value>) -> Vec<&'a str> {
    template
        .fields
        .iter()
        .filter(|f| f.is_missing(data))
        .map(|f| f.name.as_str())
        .collect()
}

/// Returns the value of every declared field: from `data`, else as the
/// field's `when_missing` says, with [`Field::stand_in`] for a missing
/// required value. Keys of `data` that are not fields are ignored; `null`
/// counts as absent.
pub fn resolve_values(template: &Template, data: &Map<String, Value>) -> Map<String, Value> {
    template
        .fields
        .iter()
        .map(|field| {
            let value = match data.get(&field.name) {
                _ if field.is_missing(data) => Value::String(field.stand_in()),
                Some(v) if !v.is_null() => v.clone(),
                _ => Value::String(field.default_value().unwrap_or_default().to_owned()),
            };
            (field.name.clone(), value)
        })
        .collect()
}

/// Renders every placeholder of the template with `data`. Placeholders that
/// name no declared field fail (strict undefined behaviour). Missing
/// required values do not fail: stand-ins take their place, and the result
/// names the fields and the elements.
pub fn bind(template: &Template, data: &Map<String, Value>) -> Result<BoundTemplate, ModelError> {
    let values = resolve_values(template, data);
    let binder = Binder {
        env: environment(),
        ctx: minijinja::Value::from(Serde(&values)),
        fields: template.fields.iter().map(|f| f.name.as_str()).collect(),
        missing: missing_fields(template, data),
    };
    let mut bound = template.clone();
    let mut incomplete = BTreeMap::new();
    let mut result = Ok(());
    bound.for_each_node_mut(|e| {
        if result.is_ok() {
            result = binder.bind_element(e).map(|missing| {
                if !missing.is_empty() {
                    incomplete.insert(e.id.clone(), missing);
                }
            });
        }
    });
    result?;
    let missing = binder.missing.iter().map(|&f| f.to_owned()).collect();
    Ok(BoundTemplate {
        template: bound,
        values,
        missing,
        incomplete,
    })
}

/// Values of one data row, ready to render template strings with.
struct Binder<'a> {
    env: Environment<'static>,
    ctx: minijinja::Value,
    /// Names of the declared fields.
    fields: BTreeSet<&'a str>,
    /// Missing required fields, in field order.
    missing: Vec<&'a str>,
}

impl Binder<'_> {
    /// Renders the placeholders of one element in place and returns the
    /// missing fields they reference, in field order.
    fn bind_element(&self, e: &mut Node) -> Result<Vec<String>, ModelError> {
        let names = if self.missing.is_empty() {
            BTreeSet::new()
        } else {
            element_placeholders(e)?
        };
        let missing: Vec<String> = self
            .missing
            .iter()
            .filter(|f| names.contains(**f))
            .map(|&f| f.to_owned())
            .collect();
        // Undeclared names fail whatever the values are.
        let keep_source =
            !missing.is_empty() && names.iter().all(|n| self.fields.contains(n.as_str()));
        self.render(e, keep_source)?;
        Ok(missing)
    }

    /// Renders the template strings of `e` in place. With `keep_source`,
    /// one that fails on its values keeps its source: a stand-in is text,
    /// and a filter or operator can need another type.
    fn render(&self, e: &mut Node, keep_source: bool) -> Result<(), ModelError> {
        let Self { env, ctx, .. } = self;
        let id = e.id.clone();
        for source in e.kind.template_strings_mut() {
            if !has_markup(source) {
                continue;
            }
            let tmpl =
                env.template_from_str(source)
                    .map_err(|err| ModelError::PlaceholderSyntax {
                        element: id.clone(),
                        reason: err.to_string(),
                    })?;
            match tmpl.render(ctx) {
                Ok(rendered) => *source = rendered,
                Err(err) if keep_source && !is_unknown_name(&err) => {}
                Err(err) => {
                    return Err(ModelError::PlaceholderRender {
                        element: id.clone(),
                        reason: err.to_string(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Returns whether rendering failed on a filter or test that does not
/// exist, which no value changes.
fn is_unknown_name(err: &minijinja::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::UnknownFilter | ErrorKind::UnknownTest
    )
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
