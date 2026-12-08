//! Small typed accessors over `serde_json::Value` with readable error messages.
//!
//! The `.nam` config schema has grown many optional and legacy fields, so configs are read
//! field by field rather than through a fixed serde struct.

use serde_json::Value;

use crate::error::{invalid, Result};

/// Field `key` of object `v`, treating JSON `null` as absent.
pub(crate) fn opt<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

pub(crate) fn req<'a>(v: &'a Value, key: &str, ctx: &str) -> Result<&'a Value> {
    opt(v, key).ok_or_else(|| invalid(format!("{ctx}: missing field '{key}'")))
}

pub(crate) fn as_usize(v: &Value, what: &str) -> Result<usize> {
    v.as_u64()
        .and_then(|x| usize::try_from(x).ok())
        .ok_or_else(|| invalid(format!("{what}: expected a non-negative integer, got {v}")))
}

pub(crate) fn usize_field(v: &Value, key: &str, ctx: &str) -> Result<usize> {
    as_usize(req(v, key, ctx)?, &format!("{ctx}.{key}"))
}

pub(crate) fn usize_or(v: &Value, key: &str, default: usize, ctx: &str) -> Result<usize> {
    match opt(v, key) {
        Some(x) => as_usize(x, &format!("{ctx}.{key}")),
        None => Ok(default),
    }
}

/// A positive integer field (channel counts, kernel sizes, groups, ...).
pub(crate) fn positive_field(v: &Value, key: &str, ctx: &str) -> Result<usize> {
    let x = usize_field(v, key, ctx)?;
    if x == 0 {
        return Err(invalid(format!("{ctx}.{key} must be >= 1")));
    }
    Ok(x)
}

pub(crate) fn positive_or(v: &Value, key: &str, default: usize, ctx: &str) -> Result<usize> {
    let x = usize_or(v, key, default, ctx)?;
    if x == 0 {
        return Err(invalid(format!("{ctx}.{key} must be >= 1")));
    }
    Ok(x)
}

pub(crate) fn bool_field(v: &Value, key: &str, ctx: &str) -> Result<bool> {
    req(v, key, ctx)?
        .as_bool()
        .ok_or_else(|| invalid(format!("{ctx}.{key}: expected a boolean")))
}

pub(crate) fn bool_or(v: &Value, key: &str, default: bool, ctx: &str) -> Result<bool> {
    match opt(v, key) {
        Some(x) => x.as_bool().ok_or_else(|| invalid(format!("{ctx}.{key}: expected a boolean"))),
        None => Ok(default),
    }
}

pub(crate) fn f64_field(v: &Value, key: &str, ctx: &str) -> Result<f64> {
    req(v, key, ctx)?
        .as_f64()
        .ok_or_else(|| invalid(format!("{ctx}.{key}: expected a number")))
}

pub(crate) fn array_field<'a>(v: &'a Value, key: &str, ctx: &str) -> Result<&'a Vec<Value>> {
    req(v, key, ctx)?
        .as_array()
        .ok_or_else(|| invalid(format!("{ctx}.{key}: expected an array")))
}

pub(crate) fn usize_array(v: &Value, key: &str, ctx: &str) -> Result<Vec<usize>> {
    array_field(v, key, ctx)?
        .iter()
        .map(|x| as_usize(x, &format!("{ctx}.{key}[]")))
        .collect()
}
