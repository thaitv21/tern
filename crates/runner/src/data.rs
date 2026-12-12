//! Iteration data files for the runner (CSV with a header row, or a JSON array of objects).

use indexmap::IndexMap;
use std::path::Path;

pub type Row = IndexMap<String, String>;

pub fn parse_csv(text: &str) -> Result<Vec<Row>, String> {
    let mut rdr = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::Headers).from_reader(text.as_bytes());
    let headers: Vec<String> = rdr.headers().map_err(|e| e.to_string())?.iter().map(String::from).collect();
    let mut rows = vec![];
    for rec in rdr.records() {
        let rec = rec.map_err(|e| e.to_string())?;
        rows.push(headers.iter().cloned().zip(rec.iter().map(String::from)).collect());
    }
    Ok(rows)
}

pub fn parse_json(text: &str) -> Result<Vec<Row>, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let arr = v.as_array().ok_or("JSON data must be an array of objects")?;
    arr.iter()
        .map(|item| {
            let obj = item.as_object().ok_or("every JSON data entry must be an object")?;
            Ok(obj
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        },
                    )
                })
                .collect())
        })
        .collect()
}

/// Load by extension (`.json` → JSON, anything else → CSV).
pub fn load(path: &Path) -> Result<Vec<Row>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) { parse_json(&text) } else { parse_csv(&text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_and_json() {
        let rows = parse_csv("id, name\n1,alice\n2,\"bob, jr\"\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["name"], "bob, jr");
        let rows = parse_json(r#"[{"id": 1, "ok": true, "s": "x"}]"#).unwrap();
        assert_eq!(rows[0]["id"], "1");
        assert_eq!(rows[0]["s"], "x");
        assert!(parse_json("{}").is_err());
    }
}
