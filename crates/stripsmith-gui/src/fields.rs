//! Fields editor of the template settings, and renaming a field together
//! with the placeholders that use it.

use eframe::egui::{self, Id, Modal, RichText, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value};
use stripsmith_model::{Command, Field, Template, WhenMissing, element_placeholders};

use crate::files;
use crate::inspector::{Form, grid, row_label};
use crate::state::Editor;
use crate::theme;

/// Field rename waiting for the answer whether placeholders follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePrompt {
    pub old: String,
    pub new: String,
    /// Ids of elements whose placeholders use the old name.
    pub elements: Vec<String>,
}

/// Returns ids of elements whose template strings reference `name`.
/// Elements with invalid placeholder syntax count as not using it.
pub fn elements_using(t: &Template, name: &str) -> Vec<String> {
    t.walk()
        .filter(|n| element_placeholders(n.element.node()).is_ok_and(|names| names.contains(name)))
        .map(|n| n.element.id().to_owned())
        .collect()
}

/// Returns the prompt for a field rename command whose old name is in
/// use; `None` for other commands, which apply directly.
pub(crate) fn rename_prompt(cmd: &Command, t: &Template) -> Option<RenamePrompt> {
    let Command::UpdateField { name, properties } = cmd else {
        return None;
    };
    let Some(Value::String(new)) = properties.get("name") else {
        return None;
    };
    if properties.len() != 1 || new == name {
        return None;
    }
    let elements = elements_using(t, name);
    (!elements.is_empty()).then(|| RenamePrompt {
        old: name.clone(),
        new: new.clone(),
        elements,
    })
}

fn field_update(name: &str, key: &str, value: Value) -> Command {
    let mut properties = Map::new();
    properties.insert(key.to_owned(), value);
    Command::UpdateField {
        name: name.to_owned(),
        properties,
    }
}

fn when_missing_value(when_missing: &WhenMissing) -> Value {
    serde_json::to_value(when_missing).expect("when_missing serializes")
}

/// Returns the commands renaming field `old` to `new`; with `placeholders`
/// also the element updates that rewrite `{{ old }}` to `{{ new }}`.
/// Applied together they form one undo step.
pub fn rename_commands(t: &Template, old: &str, new: &str, placeholders: bool) -> Vec<Command> {
    let mut commands = vec![field_update(old, "name", Value::String(new.to_owned()))];
    if !placeholders {
        return commands;
    }
    for e in t.walk().map(|n| n.element) {
        let mut properties = Map::new();
        for (key, source) in e.kind().template_strings() {
            let renamed = rename_placeholder(source, old, new);
            if renamed != source {
                properties.insert(key.to_owned(), Value::String(renamed));
            }
        }
        if !properties.is_empty() {
            commands.push(Command::UpdateElement {
                id: e.id().to_owned(),
                properties,
            });
        }
    }
    commands
}

/// Returns `source` with every variable `old` inside `{{ }}` and `{% %}`
/// renamed to `new`. String literals, attributes (`x.old`) and filter
/// names (`| old`) stay.
pub fn rename_placeholder(source: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    loop {
        let open = [rest.find("{{"), rest.find("{%")]
            .into_iter()
            .flatten()
            .min();
        let Some(i) = open else {
            out.push_str(rest);
            return out;
        };
        let close = if rest[i..].starts_with("{{") {
            "}}"
        } else {
            "%}"
        };
        out.push_str(&rest[..i + 2]);
        let body = &rest[i + 2..];
        let Some(j) = body.find(close) else {
            out.push_str(body);
            return out;
        };
        out.push_str(&rename_in_expression(&body[..j], old, new));
        out.push_str(close);
        rest = &body[j + 2..];
    }
}

fn rename_in_expression(expr: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(expr.len());
    let mut quote: Option<char> = None;
    // Last non-space character outside identifiers.
    let mut prev = ' ';
    let mut chars = expr.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            } else if c == '\\'
                && let Some((_, esc)) = chars.next()
            {
                out.push(esc);
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            prev = c;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if d.is_ascii_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let ident = &expr[i..end];
            if ident == old && prev != '.' && prev != '|' {
                out.push_str(new);
            } else {
                out.push_str(ident);
            }
            prev = 'a';
            continue;
        }
        if c.is_ascii_digit() {
            prev = 'a';
        } else if !c.is_whitespace() {
            prev = c;
        }
        out.push(c);
    }
    out
}

/// Returns a field name `field_<n>` not in use.
fn unused_name(t: &Template) -> String {
    (1..)
        .map(|n| format!("field_{n}"))
        .find(|n| t.field(n).is_none())
        .unwrap_or_default()
}

/// Shows the fields editor of the template settings.
pub(crate) fn section(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        theme::section_heading(ui, "Fields");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button(format!("{}  Add field", icon::PLUS))
                .clicked()
            {
                form.immediate.push(Command::AddField {
                    field: Field {
                        when_missing: WhenMissing::Empty,
                        ..Field::new(unused_name(t))
                    },
                    index: None,
                });
            }
        });
    });
    if t.fields.is_empty() {
        ui.label(
            RichText::new(
                "No fields. Placeholders such as {{ name }} take their values from fields.",
            )
            .color(p.text_weak)
            .small(),
        );
    }
    for (i, f) in t.fields.iter().enumerate() {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(egui::CornerRadius::same(theme::RADIUS))
            .inner_margin(egui::Margin::same(8))
            .outer_margin(egui::Margin::symmetric(0, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                field_card(ui, form, t, i, f);
            });
    }
}

fn field_card(ui: &mut Ui, form: &mut Form<'_>, t: &Template, i: usize, f: &Field) {
    let p = theme::current(ui);
    let uses = elements_using(t, &f.name).len();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{{{{ {} }}}}", f.name))
                .monospace()
                .color(p.accent),
        );
        let used = match uses {
            0 => "unused".to_owned(),
            1 => "1 element".to_owned(),
            n => format!("{n} elements"),
        };
        ui.label(RichText::new(used).small().color(p.text_weak));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tip = format!("Remove field `{}`", f.name);
            if ui.add(theme::IconButton::new(icon::TRASH, &tip)).clicked() {
                form.immediate.push(Command::RemoveField {
                    name: f.name.clone(),
                });
            }
        });
    });
    let name = f.name.as_str();
    grid(&format!("field-grid-{i}")).show(ui, |ui| {
        let label = row_label(ui, "Name");
        form.text(ui, ("field-name", i), name, false, |s| {
            field_update(name, "name", Value::String(s.trim().to_owned()))
        })
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Label");
        form.text(ui, ("field-label", i), &f.label, false, |s| {
            field_update(name, "label", Value::String(s))
        })
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Description");
        form.text(ui, ("field-description", i), &f.description, false, |s| {
            field_update(name, "description", Value::String(s))
        })
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Default");
        form.text(
            ui,
            ("field-default", i),
            f.default_value().unwrap_or(""),
            false,
            |s| {
                let when_missing = if s.is_empty() {
                    WhenMissing::Empty
                } else {
                    WhenMissing::Default(s)
                };
                field_update(name, "when_missing", when_missing_value(&when_missing))
            },
        )
        .labelled_by(label)
        .on_hover_text("Empty means no default");
        ui.end_row();
        row_label(ui, "");
        // A default fills every missing value, so a field with one cannot
        // also be required.
        let mut required = f.when_missing == WhenMissing::Required;
        let has_default = f.default_value().is_some();
        let hover = if has_default {
            "The default fills missing values"
        } else {
            "Printing fails without a value or default"
        };
        if ui
            .add_enabled(!has_default, egui::Checkbox::new(&mut required, "Required"))
            .on_hover_text(hover)
            .on_disabled_hover_text(hover)
            .changed()
        {
            let when_missing = if required {
                WhenMissing::Required
            } else {
                WhenMissing::Empty
            };
            form.immediate.push(field_update(
                name,
                "when_missing",
                when_missing_value(&when_missing),
            ));
        }
        ui.end_row();
    });
}

/// Shows the placeholder question of a pending field rename.
pub fn show_rename_prompt(ctx: &egui::Context, editor: &mut Editor) {
    let Some(prompt) = editor.inspector.rename.clone() else {
        return;
    };
    let mut choice = None;
    let modal = Modal::new(Id::unique("rename-field-prompt"))
        .frame(files::dialog_frame(ctx))
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(format!("Rename field “{}”", prompt.old));
            ui.add_space(6.0);
            let n = prompt.elements.len();
            ui.label(format!(
                "{n} element{} use{} {{{{ {} }}}}. Update {} to {{{{ {} }}}}?",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" },
                prompt.old,
                if n == 1 { "it" } else { "them" },
                prompt.new,
            ));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if files::primary_button(ui, "Update placeholders").clicked() {
                    choice = Some(true);
                }
                if files::secondary_button(ui, "Rename only").clicked() {
                    choice = Some(false);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if files::secondary_button(ui, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        });
    match choice {
        Some(update) => {
            editor.inspector.rename = None;
            let commands = rename_commands(editor.template(), &prompt.old, &prompt.new, update);
            editor.apply(commands);
        }
        None if modal.should_close() => editor.inspector.rename = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renames_variables_only() {
        let r = |s: &str| rename_placeholder(s, "name", "person");
        assert_eq!(r("{{ name }}"), "{{ person }}");
        assert_eq!(r("Hi {{name|upper}}!"), "Hi {{person|upper}}!");
        assert_eq!(r("{{ x.name }} {{ 'name' }}"), "{{ x.name }} {{ 'name' }}");
        assert_eq!(
            r("{{ names }} {{ a | name }}"),
            "{{ names }} {{ a | name }}"
        );
        assert_eq!(
            r("{% if name %}{{ name ~ \"name\" }}{% endif %} name"),
            "{% if person %}{{ person ~ \"name\" }}{% endif %} name"
        );
        assert_eq!(r("{{ default(name) }}"), "{{ default(person) }}");
        assert_eq!(r("plain {{ broken"), "plain {{ broken");
    }
}
