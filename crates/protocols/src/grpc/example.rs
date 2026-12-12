//! JSON skeletons with default values, used to pre-fill the request editor.

use prost_reflect::{FieldDescriptor, Kind, MessageDescriptor};
use serde_json::{Map, Value, json};

/// Nested messages deeper than this are emitted as `{}` (also stops recursive types).
const MAX_DEPTH: usize = 4;

/// Skeleton for `desc`: every field with a default value (proto field names, as accepted by the
/// JSON parser). Only the first member of each `oneof` is included so the result stays valid.
pub(crate) fn message_skeleton(desc: &MessageDescriptor) -> Value {
    message_value(desc, 0)
}

fn message_value(desc: &MessageDescriptor, depth: usize) -> Value {
    if let Some(v) = well_known(desc) {
        return v;
    }
    let mut out = Map::new();
    if depth >= MAX_DEPTH {
        return Value::Object(out);
    }
    for field in desc.fields() {
        if let Some(oneof) = field.containing_oneof()
            && !oneof.is_synthetic()
            && oneof.fields().next().is_some_and(|first| first.number() != field.number())
        {
            continue;
        }
        out.insert(field.name().to_string(), field_value(&field, depth));
    }
    Value::Object(out)
}

fn field_value(field: &FieldDescriptor, depth: usize) -> Value {
    if field.is_map() {
        let Kind::Message(entry) = field.kind() else { return json!({}) };
        let key = map_key(&entry.map_entry_key_field().kind());
        let value = single_value(&entry.map_entry_value_field().kind(), depth);
        let mut m = Map::new();
        m.insert(key, value);
        return Value::Object(m);
    }
    let v = single_value(&field.kind(), depth);
    if field.is_list() { Value::Array(vec![v]) } else { v }
}

fn single_value(kind: &Kind, depth: usize) -> Value {
    match kind {
        Kind::Double | Kind::Float => json!(0.0),
        Kind::Int32
        | Kind::Int64
        | Kind::Uint32
        | Kind::Uint64
        | Kind::Sint32
        | Kind::Sint64
        | Kind::Fixed32
        | Kind::Fixed64
        | Kind::Sfixed32
        | Kind::Sfixed64 => json!(0),
        Kind::Bool => json!(false),
        Kind::String | Kind::Bytes => json!(""),
        Kind::Enum(e) => e.values().next().map(|v| json!(v.name())).unwrap_or(json!(0)),
        Kind::Message(m) => message_value(m, depth + 1),
    }
}

fn map_key(kind: &Kind) -> String {
    match kind {
        Kind::String => "key".to_string(),
        Kind::Bool => "false".to_string(),
        _ => "0".to_string(),
    }
}

/// Well-known types have special JSON forms.
fn well_known(desc: &MessageDescriptor) -> Option<Value> {
    let v = match desc.full_name() {
        "google.protobuf.Timestamp" => json!("1970-01-01T00:00:00Z"),
        "google.protobuf.Duration" => json!("0s"),
        "google.protobuf.FieldMask" => json!(""),
        "google.protobuf.Value" => Value::Null,
        "google.protobuf.ListValue" => json!([]),
        "google.protobuf.Struct" | "google.protobuf.Empty" | "google.protobuf.Any" => json!({}),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => json!(0.0),
        "google.protobuf.Int64Value"
        | "google.protobuf.UInt64Value"
        | "google.protobuf.Int32Value"
        | "google.protobuf.UInt32Value" => json!(0),
        "google.protobuf.BoolValue" => json!(false),
        "google.protobuf.StringValue" | "google.protobuf.BytesValue" => json!(""),
        _ => return None,
    };
    Some(v)
}
