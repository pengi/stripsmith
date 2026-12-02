//! Minimal command-line argument parser.

use std::str::FromStr;

use crate::SpikeError;

/// Remaining arguments; each accessor removes what it consumes.
pub struct Args {
    items: Vec<String>,
}

impl Args {
    pub fn new(items: Vec<String>) -> Self {
        Self { items }
    }

    /// Removes `--name` and returns whether it was present.
    pub fn flag(&mut self, name: &str) -> bool {
        let key = format!("--{name}");
        let before = self.items.len();
        self.items.retain(|a| *a != key);
        self.items.len() != before
    }

    /// Removes `--name VALUE` and returns the value.
    pub fn value(&mut self, name: &str) -> Result<Option<String>, SpikeError> {
        let key = format!("--{name}");
        let Some(pos) = self.items.iter().position(|a| *a == key) else {
            return Ok(None);
        };
        if pos + 1 >= self.items.len() {
            return Err(SpikeError::Usage(format!("Missing value for `{key}`")));
        }
        let v = self.items.remove(pos + 1);
        self.items.remove(pos);
        Ok(Some(v))
    }

    /// Removes `--name VALUE` and parses the value.
    pub fn parse<T: FromStr>(&mut self, name: &str) -> Result<Option<T>, SpikeError> {
        match self.value(name)? {
            None => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .map_err(|_| SpikeError::Usage(format!("Invalid value for `--{name}`: `{v}`"))),
        }
    }

    /// Removes and returns the first argument that does not start with `--`.
    pub fn positional(&mut self) -> Option<String> {
        let pos = self.items.iter().position(|a| !a.starts_with("--"))?;
        Some(self.items.remove(pos))
    }

    /// Fails on any argument not consumed.
    pub fn finish(self) -> Result<(), SpikeError> {
        match self.items.first() {
            None => Ok(()),
            Some(a) => Err(SpikeError::Usage(format!("Unknown argument `{a}`"))),
        }
    }
}
