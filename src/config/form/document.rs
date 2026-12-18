use crate::settings::{Field, FieldError, Kind};
use toml_edit::{Array, Decor, DocumentMut, Item, RawString, TableLike, Value};

/// The table and key of `field` in the document
fn location(field: Field) -> (Option<&'static str>, &'static str) {
    match field.key().split_once('.') {
        Some((table, key)) => (Some(table), key),
        None => (None, field.key()),
    }
}

pub(super) fn lookup(document: &DocumentMut, field: Field) -> Option<&Item> {
    match location(field) {
        (None, key) => document.get(key),
        (Some(table), key) => document.get(table)?.as_table_like()?.get(key),
    }
}

/// A TOML value as form text: lists joined with commas, other values as
/// written
pub(super) fn show(value: &Value) -> String {
    match value {
        Value::String(text) => text.value().clone(),
        Value::Integer(number) => number.value().to_string(),
        Value::Boolean(flag) => flag.value().to_string(),
        Value::Array(items) => items.iter().map(show).collect::<Vec<_>>().join(", "),
        other => {
            // Without its comments, so a value of the wrong type shows as written
            let mut bare = other.clone();
            bare.decor_mut().clear();
            bare.to_string().trim().to_owned()
        }
    }
}

/// Whether `value` has the type the form writes for `kind`, so an unchanged
/// value of the wrong type is still rewritten and fixed
fn fits(kind: Kind, value: &Value) -> bool {
    match kind {
        Kind::Number => value.is_integer(),
        Kind::Toggle => value.is_bool(),
        Kind::List | Kind::Weekdays => value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_str)),
        Kind::Text | Kind::Prompt | Kind::Time | Kind::TimeZone | Kind::Provider => value.is_str(),
        Kind::ReadOnly => true,
    }
}

/// Writes the form text `raw` of `field` into the document, or removes the
/// setting when `raw` is blank. A value equal to the one in the file is left
/// alone, so its formatting stays.
pub(super) fn apply_field(
    document: &mut DocumentMut,
    field: Field,
    raw: &str,
) -> Result<(), FieldError> {
    // An untouched setting stays as written, even when its form text would
    // read back differently, as a list item holding a comma would. A blank
    // string is cleared all the same, as the loader refuses it.
    if lookup(document, field)
        .and_then(Item::as_value)
        .is_some_and(|existing| {
            show(existing) == raw
                && fits(field.kind(), existing)
                && existing.as_str().is_none_or(|text| !text.trim().is_empty())
        })
    {
        return Ok(());
    }
    let raw = raw.trim();
    let value = match field.kind() {
        Kind::ReadOnly => return Ok(()),
        _ if raw.is_empty() => None,
        Kind::Number => Some(number(field, raw)?),
        Kind::List => Some(list(raw, false)),
        Kind::Weekdays => Some(list(raw, true)),
        Kind::Toggle => Some(toggle(field, raw)?),
        Kind::Text | Kind::Prompt | Kind::Time | Kind::TimeZone | Kind::Provider => {
            Some(Value::from(raw))
        }
    };
    let (table, key) = location(field);
    let table: &mut dyn TableLike = match table {
        None => document.as_table_mut(),
        Some(name) => {
            // A required setting's table is created even when it stays
            // blank, so the error names the setting instead of the table.
            if value.is_none() && !field.required() && document.get(name).is_none() {
                return Ok(());
            }
            document
                .entry(name)
                .or_insert_with(toml_edit::table)
                .as_table_like_mut()
                .ok_or_else(|| FieldError {
                    field: None,
                    message: format!("{name} in config.toml is not a table"),
                })?
        }
    };
    match value {
        None => {
            if let Some(kept) = remove(table, key) {
                keep_before_next_table(document, location(field).0, &kept);
            }
        }
        Some(value) => set(table, key, value),
    }
    Ok(())
}

/// Removes `key`. When a comment documents it, the comment stays with the
/// setting commented out below it, so the file keeps its notes. They go
/// before the next setting in the table, or are returned when `key` was the
/// last one.
fn remove(table: &mut dyn TableLike, key: &str) -> Option<String> {
    let comment = table
        .key(key)
        .and_then(|name| name.leaf_decor().prefix())
        .and_then(RawString::as_str)
        .unwrap_or("")
        .to_owned();
    let next = table
        .iter()
        .skip_while(|(name, _)| *name != key)
        .nth(1)
        .map(|(name, _)| name.to_owned());
    let removed = table.remove(key)?;
    // The value keeps its inline comment, and every line of a value written
    // over several lines is commented out, so the file still parses.
    let value = removed.as_value().map_or_else(String::new, |value| {
        let mut bare = value.clone();
        bare.decor_mut().set_prefix("");
        bare.to_string()
    });
    if !comment.contains('#') && !value.contains('#') {
        return None;
    }
    let mut kept = comment;
    for line in format!("{key} = {}", value.trim_end()).lines() {
        kept.push_str("# ");
        kept.push_str(line);
        kept.push('\n');
    }
    let Some(next) = next else {
        return Some(kept);
    };
    // A table's comments sit on its header; a value's on its key.
    if let Some(header) = table.get_mut(&next).and_then(Item::as_table_mut) {
        prepend(header.decor_mut(), &kept);
        return None;
    }
    if let Some(mut name) = table.key_mut(&next) {
        prepend(name.leaf_decor_mut(), &kept);
        return None;
    }
    Some(kept)
}

/// Puts `kept` before the first table after `table`, or at the end of the
/// document when none follows
fn keep_before_next_table(document: &mut DocumentMut, table: Option<&str>, kept: &str) {
    let after = table
        .and_then(|name| document.get(name))
        .and_then(Item::as_table)
        .and_then(toml_edit::Table::position);
    let next = document
        .iter()
        .filter_map(|(name, item)| Some((name, item.as_table()?.position()?)))
        .filter(|(_, position)| after.is_none_or(|after| *position > after))
        .min_by_key(|(_, position)| *position)
        .map(|(name, _)| name.to_owned());
    if let Some(header) = next
        .and_then(|name| document.get_mut(&name))
        .and_then(Item::as_table_mut)
    {
        prepend(header.decor_mut(), kept);
        return;
    }
    let trailing = document.trailing().as_str().unwrap_or("").to_owned();
    document.set_trailing(format!("{trailing}{kept}"));
}

fn prepend(decor: &mut Decor, text: &str) {
    let prefix = decor.prefix().and_then(RawString::as_str).unwrap_or("");
    let joined = format!("{text}{prefix}");
    decor.set_prefix(joined);
}

fn number(field: Field, raw: &str) -> Result<Value, FieldError> {
    raw.parse::<i64>()
        .ok()
        .filter(|number| *number > 0)
        .map(Value::from)
        .ok_or_else(|| FieldError {
            field: Some(field),
            message: "Expected a positive whole number".to_owned(),
        })
}

fn toggle(field: Field, raw: &str) -> Result<Value, FieldError> {
    match raw {
        "true" => Ok(Value::from(true)),
        "false" => Ok(Value::from(false)),
        _ => Err(FieldError {
            field: Some(field),
            message: "Expected on or off".to_owned(),
        }),
    }
}

fn list(raw: &str, lowercase: bool) -> Value {
    let items = raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            if lowercase {
                item.to_lowercase()
            } else {
                item.to_owned()
            }
        })
        .collect::<Array>();
    Value::Array(items)
}

/// Sets `key` to `value`, keeping the comments around an existing value
fn set(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        if same(existing, &value) {
            return;
        }
        *value.decor_mut() = existing.decor().clone();
        *existing = value;
        return;
    }
    table.insert(key, Item::Value(value));
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => left.value() == right.value(),
        (Value::Integer(left), Value::Integer(right)) => left.value() == right.value(),
        (Value::Boolean(left), Value::Boolean(right)) => left.value() == right.value(),
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right.iter()).all(|(l, r)| same(l, r))
        }
        _ => false,
    }
}
