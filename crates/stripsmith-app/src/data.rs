//! Reads data rows from CSV or JSON files, writes them as CSV and applies
//! `--set` overrides.

use std::path::Path;

use serde_json::{Map, Value};

use crate::error::AppError;

/// One data row: field name to string value.
pub type Row = Map<String, Value>;

/// Reads rows from a `.csv` (header row = field names) or `.json` file
/// (array of objects, or one object). Empty cells, empty JSON strings and
/// `null` are left out of the row, so the field's default applies.
pub fn read_rows(path: &Path) -> Result<Vec<Row>, AppError> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "csv" => read_csv(path),
        "json" => read_json(path),
        _ => Err(AppError::usage(format!(
            "Unknown data format `{}`, expected `.csv` or `.json`",
            path.display()
        ))),
    }
}

fn read_csv(path: &Path) -> Result<Vec<Row>, AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(false)
        .from_path(path)
        .map_err(|e| csv_error(path, e))?;
    let headers = reader.headers().map_err(|e| csv_error(path, e))?.clone();
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|e| csv_error(path, e))?;
        rows.push(
            headers
                .iter()
                .zip(record.iter())
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| (k.to_owned(), Value::String(v.to_owned())))
                .collect(),
        );
    }
    Ok(rows)
}

fn csv_error(path: &Path, e: csv::Error) -> AppError {
    match e.kind() {
        csv::ErrorKind::Io(_) => match e.into_kind() {
            csv::ErrorKind::Io(io) => AppError::io(path, io),
            _ => unreachable!("kind checked above"),
        },
        _ => AppError::Data(format!("Invalid CSV `{}`: {e}", path.display())),
    }
}

fn read_json(path: &Path) -> Result<Vec<Row>, AppError> {
    let raw = std::fs::read(path).map_err(|e| AppError::io(path, e))?;
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|e| AppError::Data(format!("Invalid JSON `{}`: {e}", path.display())))?;
    let objects = match value {
        Value::Array(items) => items,
        obj @ Value::Object(_) => vec![obj],
        _ => {
            return Err(AppError::Data(format!(
                "Invalid JSON `{}`, expected array of objects or one object",
                path.display()
            )));
        }
    };
    objects
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            let Value::Object(obj) = item else {
                return Err(AppError::Data(format!(
                    "Invalid row {} in `{}`, expected object",
                    i + 1,
                    path.display()
                )));
            };
            text_row(i + 1, obj)
        })
        .collect()
}

/// Returns whether `v` counts as no value, so the field's default applies.
pub(crate) fn is_empty_value(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}

/// Returns `row`, number `number` of its source, with numbers and booleans
/// as text and without empty values. Fails on arrays and objects.
pub(crate) fn text_row(number: usize, row: Row) -> Result<Row, AppError> {
    row.into_iter()
        .filter(|(_, v)| !is_empty_value(v))
        .map(|(k, v)| match v {
            Value::String(_) => Ok((k, v)),
            Value::Number(_) | Value::Bool(_) => Ok((k, Value::String(v.to_string()))),
            _ => Err(AppError::Data(format!(
                "Invalid value for `{k}` in row {number}, expected scalar"
            ))),
        })
        .collect()
}

/// Returns `rows` as CSV text: a header of `columns`, then one record per
/// row. Values that are not strings are written as JSON; absent values as
/// empty cells. Keys outside `columns` are left out.
pub fn rows_to_csv(columns: &[String], rows: &[Row]) -> Result<String, AppError> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    let invalid = |e: csv::Error| AppError::Data(format!("Cannot write CSV: {e}"));
    writer.write_record(columns).map_err(invalid)?;
    for row in rows {
        let record = columns.iter().map(|c| match row.get(c) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        });
        writer.write_record(record).map_err(invalid)?;
    }
    let bytes = writer
        .into_inner()
        .map_err(|e| AppError::Data(format!("Cannot write CSV: {e}")))?;
    String::from_utf8(bytes).map_err(|e| AppError::Data(format!("Cannot write CSV: {e}")))
}

/// Writes `rows` to a CSV file; see [`rows_to_csv`].
pub fn write_csv(path: &Path, columns: &[String], rows: &[Row]) -> Result<(), AppError> {
    let text = rows_to_csv(columns, rows)?;
    crate::state::write_atomic(path, text.as_bytes())
}

/// Parses `FIELD=VALUE` pairs of `--set`.
pub fn parse_sets(sets: &[String]) -> Result<Vec<(String, String)>, AppError> {
    sets.iter()
        .map(|s| {
            s.split_once('=')
                .filter(|(k, _)| !k.is_empty())
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .ok_or_else(|| {
                    AppError::usage(format!("Invalid --set `{s}`, expected FIELD=VALUE"))
                })
        })
        .collect()
}

/// Returns the rows to process as (1-based row number, row). Without data
/// there is one empty row, so field defaults apply.
pub fn select_rows(
    rows: Option<Vec<Row>>,
    row: Option<usize>,
    sets: &[(String, String)],
) -> Result<Vec<(usize, Row)>, AppError> {
    let rows = rows.unwrap_or_else(|| vec![Row::new()]);
    let mut selected: Vec<(usize, Row)> = match row {
        Some(n) => {
            let len = rows.len();
            let item = n
                .checked_sub(1)
                .and_then(|i| rows.into_iter().nth(i))
                .ok_or_else(|| {
                    AppError::usage(format!("Invalid --row {n}, expected 1 to {len}"))
                })?;
            vec![(n, item)]
        }
        None => rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| (i + 1, r))
            .collect(),
    };
    for (_, r) in &mut selected {
        for (k, v) in sets {
            r.insert(k.clone(), Value::String(v.clone()));
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_round_trip() {
        let dir = std::env::temp_dir().join(format!("stripsmith-data-{}", std::process::id()));
        let path = dir.join("rows.csv");
        let columns = vec!["name".to_owned(), "note".to_owned()];
        let mut a = Row::new();
        a.insert("name".into(), Value::String("Ada, \"the first\"".into()));
        a.insert("extra".into(), Value::String("dropped".into()));
        let mut b = Row::new();
        b.insert("note".into(), Value::from(42));
        write_csv(&path, &columns, &[a, b]).unwrap();
        let rows = read_rows(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "Ada, \"the first\"");
        assert!(!rows[0].contains_key("note"));
        assert!(!rows[0].contains_key("extra"));
        assert_eq!(rows[1]["note"], "42");
    }

    #[test]
    fn empty_values_are_absent() {
        let dir = std::env::temp_dir().join(format!("stripsmith-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("rows.csv");
        std::fs::write(&csv, "name,dept\n,R&D\nAda,\n").unwrap();
        let json = dir.join("rows.json");
        std::fs::write(&json, r#"[{"name": "", "dept": null, "n": 0}]"#).unwrap();
        let from_csv = read_rows(&csv).unwrap();
        let from_json = read_rows(&json).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!from_csv[0].contains_key("name"));
        assert_eq!(from_csv[0]["dept"], "R&D");
        assert!(!from_csv[1].contains_key("dept"));
        assert_eq!(from_json[0].len(), 1);
        assert_eq!(from_json[0]["n"], "0");
    }

    #[test]
    fn sets_and_rows() {
        let sets = parse_sets(&["name=Ada".to_owned(), "x=a=b".to_owned()]).unwrap();
        assert_eq!(sets[1], ("x".to_owned(), "a=b".to_owned()));
        assert!(parse_sets(&["=v".to_owned()]).is_err());

        let rows = select_rows(None, None, &sets).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1["name"], "Ada");

        let data = vec![Row::new(), Row::new(), Row::new()];
        let rows = select_rows(Some(data.clone()), Some(2), &[]).unwrap();
        assert_eq!(rows[0].0, 2);
        let err = select_rows(Some(data), Some(4), &[]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "[usage error]: Invalid --row 4, expected 1 to 3"
        );
    }
}
