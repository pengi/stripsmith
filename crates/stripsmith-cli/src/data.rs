//! Reads data rows from CSV or JSON files and applies `--set` overrides.

use std::path::Path;

use serde_json::{Map, Value};

use crate::error::CliError;

/// One data row: field name to string value.
pub type Row = Map<String, Value>;

/// Reads rows from a `.csv` (header row = field names) or `.json` file
/// (array of objects, or one object).
pub fn read_rows(path: &Path) -> Result<Vec<Row>, CliError> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "csv" => read_csv(path),
        "json" => read_json(path),
        _ => Err(CliError::usage(format!(
            "Unknown data format `{}`, expected `.csv` or `.json`",
            path.display()
        ))),
    }
}

fn read_csv(path: &Path) -> Result<Vec<Row>, CliError> {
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
                .map(|(k, v)| (k.to_owned(), Value::String(v.to_owned())))
                .collect(),
        );
    }
    Ok(rows)
}

fn csv_error(path: &Path, e: csv::Error) -> CliError {
    match e.kind() {
        csv::ErrorKind::Io(_) => match e.into_kind() {
            csv::ErrorKind::Io(io) => CliError::io(path, io),
            _ => unreachable!("kind checked above"),
        },
        _ => CliError::Data(format!("Invalid CSV `{}`: {e}", path.display())),
    }
}

fn read_json(path: &Path) -> Result<Vec<Row>, CliError> {
    let raw = std::fs::read(path).map_err(|e| CliError::io(path, e))?;
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|e| CliError::Data(format!("Invalid JSON `{}`: {e}", path.display())))?;
    let objects = match value {
        Value::Array(items) => items,
        obj @ Value::Object(_) => vec![obj],
        _ => {
            return Err(CliError::Data(format!(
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
                return Err(CliError::Data(format!(
                    "Invalid row {} in `{}`, expected object",
                    i + 1,
                    path.display()
                )));
            };
            let mut row = Row::new();
            for (k, v) in obj {
                let text = match v {
                    Value::Null => continue,
                    Value::String(s) => s,
                    Value::Number(_) | Value::Bool(_) => v.to_string(),
                    Value::Array(_) | Value::Object(_) => {
                        return Err(CliError::Data(format!(
                            "Invalid value for `{k}` in row {}, expected scalar",
                            i + 1
                        )));
                    }
                };
                row.insert(k, Value::String(text));
            }
            Ok(row)
        })
        .collect()
}

/// Parses `FIELD=VALUE` pairs of `--set`.
pub fn parse_sets(sets: &[String]) -> Result<Vec<(String, String)>, CliError> {
    sets.iter()
        .map(|s| {
            s.split_once('=')
                .filter(|(k, _)| !k.is_empty())
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .ok_or_else(|| {
                    CliError::usage(format!("Invalid --set `{s}`, expected FIELD=VALUE"))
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
) -> Result<Vec<(usize, Row)>, CliError> {
    let rows = rows.unwrap_or_else(|| vec![Row::new()]);
    let mut selected: Vec<(usize, Row)> = match row {
        Some(n) => {
            let len = rows.len();
            let item = n
                .checked_sub(1)
                .and_then(|i| rows.into_iter().nth(i))
                .ok_or_else(|| {
                    CliError::usage(format!("Invalid --row {n}, expected 1 to {len}"))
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
