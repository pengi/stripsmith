//! Data rows of an open document: the rows the editor's Data panel shows
//! and the print dialog prints.
//!
//! Rows are session data beside the template: they are not saved with it,
//! set no dirty flag, change no template revision and take no part in
//! undo. [`crate::Workspace::edit_rows`] changes them.

use serde_json::Value;
use stripsmith_model::Field;

use crate::data::{Row, is_empty_value, text_row};
use crate::error::{AppError, Result};

/// Rows of field values, the shown one, and a revision that increases on
/// every change. There is always at least one row, the shown index is
/// always valid, and empty values are absent, so field defaults apply to
/// them.
#[derive(Debug, Clone)]
pub struct DataRows {
    rows: Vec<Row>,
    shown: usize,
    revision: u64,
}

impl Default for DataRows {
    fn default() -> Self {
        Self {
            rows: vec![Row::new()],
            shown: 0,
            revision: 0,
        }
    }
}

/// Returns `row` without empty values.
fn without_empty(mut row: Row) -> Row {
    row.retain(|_, v| !is_empty_value(v));
    row
}

impl DataRows {
    /// Returns the rows; never empty.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Returns the number of rows, at least 1.
    pub fn count(&self) -> usize {
        self.rows.len()
    }

    /// Returns the index of the shown row.
    pub fn shown(&self) -> usize {
        self.shown
    }

    /// Returns the values of the shown row.
    pub fn shown_row(&self) -> &Row {
        &self.rows[self.shown]
    }

    /// Returns the revision of the rows; the shown index counts as part of
    /// them. Independent of the template's revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns whether any row holds a value.
    pub fn has_values(&self) -> bool {
        self.rows.iter().any(|r| !r.is_empty())
    }

    /// Refuses when the rows are not at revision `expected`.
    pub fn check_revision(&self, expected: u64) -> Result<()> {
        if expected == self.revision {
            return Ok(());
        }
        Err(AppError::RowsConflict {
            expected,
            actual: self.revision,
        })
    }

    /// Replaces the rows and shows the first; no rows leave one empty row.
    pub fn replace(&mut self, rows: Vec<Row>) {
        let mut rows: Vec<Row> = rows.into_iter().map(without_empty).collect();
        if rows.is_empty() {
            rows.push(Row::new());
        }
        if rows != self.rows || self.shown != 0 {
            self.rows = rows;
            self.shown = 0;
            self.revision += 1;
        }
    }

    /// Adds rows at the end; the shown row stays. Rows without any value
    /// are placeholders, which the new rows replace.
    pub fn append(&mut self, rows: Vec<Row>) {
        if rows.is_empty() {
            return;
        }
        if !self.has_values() {
            self.replace(rows);
            return;
        }
        self.rows.extend(rows.into_iter().map(without_empty));
        self.revision += 1;
    }

    /// Inserts `row` at index `at`, at most the number of rows, and shows
    /// it.
    pub fn insert(&mut self, at: usize, row: Row) -> Result<()> {
        if at > self.rows.len() {
            return Err(self.unknown(at));
        }
        self.rows.insert(at, without_empty(row));
        self.shown = at;
        self.revision += 1;
        Ok(())
    }

    /// Removes row `at`; the last remaining row stays, emptied. The shown
    /// row stays shown; in place of a removed one the next row shows.
    pub fn remove(&mut self, at: usize) -> Result<()> {
        self.check(at)?;
        if self.rows.len() == 1 {
            self.replace(Vec::new());
            return Ok(());
        }
        self.rows.remove(at);
        if at < self.shown {
            self.shown -= 1;
        }
        self.shown = self.shown.min(self.rows.len() - 1);
        self.revision += 1;
        Ok(())
    }

    /// Sets the value of `field` in row `at`; an empty `value` removes it.
    pub fn set_cell(&mut self, at: usize, field: &str, value: &str) -> Result<()> {
        self.check(at)?;
        let row = &mut self.rows[at];
        let changed = if value.is_empty() {
            row.remove(field).is_some()
        } else {
            let value = Value::String(value.to_owned());
            row.insert(field.to_owned(), value.clone()) != Some(value)
        };
        self.revision += u64::from(changed);
        Ok(())
    }

    /// Moves the values of column `old` to `new`; a row that holds a value
    /// for `new` stays as it is.
    pub fn rename_column(&mut self, old: &str, new: &str) {
        let mut changed = false;
        for row in &mut self.rows {
            if !row.contains_key(new)
                && let Some(v) = row.remove(old)
            {
                row.insert(new.to_owned(), v);
                changed = true;
            }
        }
        self.revision += u64::from(changed);
    }

    /// Shows row `at`.
    pub fn show(&mut self, at: usize) -> Result<()> {
        self.check(at)?;
        if at != self.shown {
            self.shown = at;
            self.revision += 1;
        }
        Ok(())
    }

    fn check(&self, at: usize) -> Result<()> {
        if at < self.rows.len() {
            Ok(())
        } else {
            Err(self.unknown(at))
        }
    }

    fn unknown(&self, at: usize) -> AppError {
        AppError::workspace(format!(
            "Unknown data row {}, expected 1 to {}",
            at + 1,
            self.rows.len()
        ))
    }
}

/// Rows fitted to a template's fields; see [`import_rows`].
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedRows {
    pub rows: Vec<Row>,
    /// Dropped columns, which name no field, in the order they appear.
    pub ignored: Vec<String>,
}

/// Fits `rows` from a file or a client to `fields`: drops columns that
/// name no field and empty values, and turns numbers and booleans into
/// text. Fails on arrays and objects as values.
pub fn import_rows(fields: &[Field], rows: Vec<Row>) -> Result<ImportedRows> {
    let mut ignored: Vec<String> = Vec::new();
    let rows = rows
        .into_iter()
        .enumerate()
        .map(|(i, mut row)| {
            row.retain(|k, _| {
                let known = fields.iter().any(|f| f.name == *k);
                if !known && !ignored.contains(k) {
                    ignored.push(k.clone());
                }
                known
            });
            text_row(i + 1, row)
        })
        .collect::<Result<_>>()?;
    Ok(ImportedRows { rows, ignored })
}

/// Returns the fields renamed between two versions of a template: same
/// position, a name that left and a name that is new. Renames by commands,
/// undo and redo all show this way.
pub fn field_renames(before: &[Field], after: &[Field]) -> Vec<(String, String)> {
    if before.len() != after.len() {
        return Vec::new();
    }
    let has = |fields: &[Field], n: &str| fields.iter().any(|f| f.name == n);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| a.name != b.name && !has(after, &a.name) && !has(before, &b.name))
        .map(|(a, b)| (a.name.clone(), b.name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(v: Value) -> Row {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn one_row_stays_and_the_shown_index_is_valid() {
        let mut d = DataRows::default();
        assert_eq!((d.count(), d.shown(), d.revision()), (1, 0, 0));
        d.remove(0).unwrap();
        d.replace(Vec::new());
        assert_eq!((d.count(), d.revision()), (1, 0), "nothing changed");

        d.replace(vec![
            row(json!({"a": "1"})),
            row(json!({"a": "2", "b": ""})),
        ]);
        assert_eq!(d.rows()[1], row(json!({"a": "2"})), "empty value is absent");
        d.insert(2, Row::new()).unwrap();
        assert_eq!((d.count(), d.shown()), (3, 2));
        d.remove(0).unwrap();
        assert_eq!((d.count(), d.shown()), (2, 1), "shown row stays shown");
        d.remove(1).unwrap();
        assert_eq!((d.count(), d.shown()), (1, 0));
        d.remove(0).unwrap();
        assert_eq!(d.rows(), [Row::new()]);

        let before = d.revision();
        for e in [
            d.show(1).unwrap_err(),
            d.remove(1).unwrap_err(),
            d.set_cell(1, "a", "x").unwrap_err(),
        ] {
            assert_eq!(
                e.to_string(),
                "[workspace error]: Unknown data row 2, expected 1 to 1"
            );
        }
        assert!(d.insert(2, Row::new()).is_err());
        assert_eq!(d.revision(), before);
    }

    #[test]
    fn revision_increases_only_on_change() {
        let mut d = DataRows::default();
        let rows = vec![row(json!({"a": "1"})), row(json!({"a": "2"}))];
        d.replace(rows.clone());
        assert_eq!(d.revision(), 1);
        d.replace(rows);
        d.append(Vec::new());
        d.show(0).unwrap();
        d.set_cell(0, "a", "1").unwrap();
        d.set_cell(0, "b", "").unwrap();
        d.rename_column("x", "y");
        assert_eq!(d.revision(), 1);

        d.show(1).unwrap();
        d.set_cell(1, "a", "3").unwrap();
        d.set_cell(1, "a", "").unwrap();
        d.rename_column("a", "c");
        assert_eq!(d.revision(), 5);
        assert_eq!(d.rows(), [row(json!({"c": "1"})), Row::new()]);
        d.check_revision(5).unwrap();
        assert_eq!(
            d.check_revision(4).unwrap_err().to_string(),
            "[conflict error]: Expected data rows revision 4, actual 5: read data rows first"
        );
    }

    #[test]
    fn append_replaces_placeholder_rows_only() {
        let mut d = DataRows::default();
        d.append(vec![row(json!({"a": "1"}))]);
        assert_eq!(d.rows(), [row(json!({"a": "1"}))]);
        d.append(vec![row(json!({"a": "2"})), Row::new()]);
        assert_eq!((d.count(), d.shown()), (3, 0));
    }

    #[test]
    fn rename_keeps_values_of_an_existing_column() {
        let mut d = DataRows::default();
        d.replace(vec![
            row(json!({"a": "1", "b": "2"})),
            row(json!({"a": "3"})),
        ]);
        d.rename_column("a", "b");
        assert_eq!(
            d.rows(),
            [row(json!({"a": "1", "b": "2"})), row(json!({"b": "3"}))]
        );
    }

    #[test]
    fn import_fits_rows_to_fields() {
        let fields = [Field::new("name"), Field::new("n")];
        let rows = vec![
            row(json!({"name": "Ada", "x": [1], "n": 4})),
            row(json!({"name": "", "y": "1", "x": "2", "n": null})),
        ];
        let got = import_rows(&fields, rows).unwrap();
        assert_eq!(got.ignored, ["x", "y"]);
        assert_eq!(
            got.rows,
            [row(json!({"name": "Ada", "n": "4"})), Row::new()]
        );
        assert_eq!(
            import_rows(&fields, vec![Row::new(), row(json!({"n": {}}))])
                .unwrap_err()
                .to_string(),
            "[data error]: Invalid value for `n` in row 2, expected scalar"
        );
    }
}
