//! Bind model findings to the exact diff inspected by the reviewer.
use serde_json::{json, Value};
use std::collections::HashSet;

fn position(range: &str, sign: char) -> Option<u32> {
    range.strip_prefix(sign)?.split(',').next()?.parse().ok()
}

fn anchor<'a>(diff: &'a str, line: u32, side: Option<&str>) -> Option<(&'static str, &'a str)> {
    let mut offsets = None;
    let mut removed = None;
    for row in diff.lines() {
        if let Some(hunk) = row.strip_prefix("@@ ") {
            let mut parts = hunk.split_ascii_whitespace();
            offsets = Some((position(parts.next()?, '-')?, position(parts.next()?, '+')?));
            continue;
        }
        let Some((old, new)) = &mut offsets else {
            continue;
        };
        match row.as_bytes().first() {
            Some(b'+') => {
                if *new == line && side != Some("old") {
                    return Some(("new", row));
                }
                *new = new.checked_add(1)?;
            }
            Some(b'-') => {
                if *old == line && side != Some("new") {
                    removed = Some(("old", row))
                }
                *old = old.checked_add(1)?;
            }
            Some(b' ') => {
                *old = old.checked_add(1)?;
                *new = new.checked_add(1)?;
            }
            Some(b'\\') => {} // No newline at end of file.
            _ => offsets = None,
        }
    }
    removed
}

fn checked(item: &Value, changes: &[Value]) -> Option<Value> {
    let text = |key: &str| item[key].as_str().map(str::trim).filter(|s| !s.is_empty());
    let path = text("file")?;
    let line: u32 = item["line"].as_u64()?.try_into().ok()?;
    let severity = text("severity")?.to_ascii_lowercase();
    if line == 0 || !matches!(severity.as_str(), "critical" | "high" | "medium" | "low") {
        return None;
    }
    let file = changes.iter().find(|change| {
        change["new_path"]
            .as_str()
            .or_else(|| change["old_path"].as_str())
            == Some(path)
    })?;
    let side = text("side");
    if side.is_some_and(|v| !matches!(v, "old" | "new")) {
        return None;
    }
    let (side, evidence) = anchor(file["diff"].as_str()?, line, side)?;
    let short = |s: &str, n| s.chars().take(n).collect::<String>();
    Some(json!({
        "severity":severity,"category":short(text("category").unwrap_or("bug"),40),
        "file":path,"line":line,"side":side,"evidence":short(evidence,200),
        "title":short(text("title")?,120),"detail":short(text("detail")?,480),
        "suggestion":short(text("suggestion")?,360)
    }))
}

pub(super) fn merge(changes: &[Value], passes: [&Value; 2]) -> (Vec<Value>, usize) {
    let mut items = Vec::new();
    let mut invalid = 0;
    for pass in passes {
        let Some(rows) = pass.as_array() else {
            continue;
        };
        invalid += rows.len().saturating_sub(8);
        for row in rows.iter().take(8) {
            match checked(row, changes) {
                Some(v) => items.push(v),
                None => invalid += 1,
            }
        }
    }
    // Prefer the stronger severity when the two passes identify the same problem.
    items.sort_by_key(|f| match f["severity"].as_str() {
        Some("critical") => 0,
        Some("high") => 1,
        Some("medium") => 2,
        _ => 3,
    });
    let mut seen = HashSet::new();
    items.retain(|f| {
        seen.insert((
            f["file"].clone(),
            f["side"].clone(),
            f["line"].clone(),
            f["title"].as_str().unwrap_or_default().to_lowercase(),
        ))
    });
    invalid += items.len().saturating_sub(8);
    items.truncate(8);
    (items, invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_lines_are_accepted_on_the_correct_side() {
        let diff="@@ -15,3 +19,3 @@ fn total\n context\n-before\n+after\n context\n@@ -60,1 +64,0 @@\n-obsolete";
        assert_eq!(anchor(diff, 20, Some("new")), Some(("new", "+after")));
        assert_eq!(anchor(diff, 16, None), Some(("old", "-before")));
        assert_eq!(anchor(diff, 60, Some("old")), Some(("old", "-obsolete")));
        assert_eq!(anchor(diff, 16, Some("new")), None);
        assert_eq!(anchor(diff, 19, None), None);
        assert_eq!(anchor(diff, 999, None), None);
    }

    #[test]
    fn duplicate_does_not_hide_more_severe_finding_or_invalid_response() {
        let changes = [json!({"new_path":"计费.py","diff":"@@ -1 +1 @@\n-a\n+b"})];
        let low = json!({"title":"rounding","file":"计费.py","line":1,"detail":"half cent is lost",
            "severity":"low","suggestion":"use decimal","evidence":"invented"});
        let mut high = low.clone();
        high["severity"] = json!("high");
        let mut unrelated = low.clone();
        unrelated["file"] = json!("other.py");
        let (rows, invalid) = merge(&changes, [&json!([low, unrelated, {}]), &json!([high])]);
        assert_eq!(invalid, 2);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["severity"], "high");
        assert_eq!(rows[0]["evidence"], "+b");
    }
}
