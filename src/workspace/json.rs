//! Tolerant field access on `serde_json::Value` with warnings that name the field.

use std::path::Path;

use serde_json::{Map, Value};

use super::model::LoadWarning;

/// Reads fields of one JSON object and collects a warning for every field that
/// is missing (when required) or has the wrong type. `prefix` is the location
/// of the object inside the file, for example `findings[2]`.
pub(crate) struct Fields<'a> {
    obj: &'a Map<String, Value>,
    prefix: String,
    path: &'a Path,
    warnings: &'a mut Vec<LoadWarning>,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(
        obj: &'a Map<String, Value>,
        prefix: String,
        path: &'a Path,
        warnings: &'a mut Vec<LoadWarning>,
    ) -> Self {
        Fields {
            obj,
            prefix,
            path,
            warnings,
        }
    }

    fn name(&self, key: &str) -> String {
        if key.is_empty() {
            self.prefix.clone()
        } else if self.prefix.is_empty() {
            key.to_string()
        } else {
            format!("{}.{key}", self.prefix)
        }
    }

    pub(crate) fn warn(&mut self, key: &str, problem: &str) {
        let message = format!("{}: {problem}", self.name(key));
        self.warnings.push(LoadWarning {
            path: self.path.to_path_buf(),
            message,
        });
    }

    /// The raw value; `null` counts as absent (deepsec writes `undefined`
    /// fields by omitting them, so `null` only appears in hand-edited files).
    pub(crate) fn raw(&self, key: &str) -> Option<&'a Value> {
        self.obj.get(key).filter(|v| !v.is_null())
    }

    fn missing(&mut self, key: &str, required: bool) {
        if required {
            self.warn(key, "missing required field");
        }
    }

    pub(crate) fn string(&mut self, key: &str, required: bool) -> Option<String> {
        match self.raw(key) {
            None => {
                self.missing(key, required);
                None
            }
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                self.warn(key, "expected a string");
                None
            }
        }
    }

    pub(crate) fn number(&mut self, key: &str, required: bool) -> Option<f64> {
        match self.raw(key) {
            None => {
                self.missing(key, required);
                None
            }
            Some(Value::Number(n)) => n.as_f64(),
            Some(_) => {
                self.warn(key, "expected a number");
                None
            }
        }
    }

    pub(crate) fn integer(&mut self, key: &str, required: bool) -> Option<i64> {
        let n = self.number(key, required)?;
        if n.fract() == 0.0 && n.abs() < 9.0e15 {
            Some(n as i64)
        } else {
            self.warn(key, "expected a whole number");
            None
        }
    }

    pub(crate) fn object(&mut self, key: &str, required: bool) -> Option<&'a Map<String, Value>> {
        match self.raw(key) {
            None => {
                self.missing(key, required);
                None
            }
            Some(Value::Object(o)) => Some(o),
            Some(_) => {
                self.warn(key, "expected an object");
                None
            }
        }
    }

    pub(crate) fn array(&mut self, key: &str, required: bool) -> Option<&'a Vec<Value>> {
        match self.raw(key) {
            None => {
                self.missing(key, required);
                None
            }
            Some(Value::Array(a)) => Some(a),
            Some(_) => {
                self.warn(key, "expected an array");
                None
            }
        }
    }

    /// An array of strings; non-string elements are skipped with a warning.
    pub(crate) fn strings(&mut self, key: &str, required: bool) -> Vec<String> {
        let Some(items) = self.array(key, required) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(items.len());
        let mut bad = false;
        for item in items {
            match item {
                Value::String(s) => out.push(s.clone()),
                _ => bad = true,
            }
        }
        if bad {
            self.warn(key, "skipped elements that are not strings");
        }
        out
    }

    /// An array of non-negative whole numbers (line numbers).
    pub(crate) fn line_numbers(&mut self, key: &str, required: bool) -> Vec<u64> {
        let Some(items) = self.array(key, required) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(items.len());
        let mut bad = false;
        for item in items {
            match item.as_u64() {
                Some(n) => out.push(n),
                None => bad = true,
            }
        }
        if bad {
            self.warn(key, "skipped elements that are not line numbers");
        }
        out
    }

    /// Location prefix for a nested object of this one.
    pub(crate) fn child_prefix(&self, key: &str) -> String {
        self.name(key)
    }

    pub(crate) fn path(&self) -> &'a Path {
        self.path
    }

    pub(crate) fn warnings(&mut self) -> &mut Vec<LoadWarning> {
        self.warnings
    }
}
