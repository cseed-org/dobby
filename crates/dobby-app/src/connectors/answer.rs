//! Reading what a service answered. Composio passes most answers on as they are, some in a wrapper.

use serde_json::Value;

/// The answer without Composio's wrappers. A `data` that is a list is the service's own.
pub fn inner(answer: &Value) -> &Value {
    let mut inner = answer;
    for _ in 0..2 {
        let wrapped = ["response_data", "data"].iter().filter_map(|name| inner.get(name));
        match wrapped.into_iter().find(|value| value.is_object()) {
            Some(value) => inner = value,
            None => break,
        }
    }
    inner
}

/// The first of these fields that has a text or a number.
pub fn text(answer: &Value, names: &[&str]) -> Option<String> {
    let answer = inner(answer);
    names.iter().find_map(|name| match answer.get(name)? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

/// The first of these fields that is a list. `None` means the answer is not what was expected, which
/// is not the same as an empty list.
pub fn list<'a>(answer: &'a Value, names: &[&str]) -> Option<&'a Vec<Value>> {
    let answer = inner(answer);
    names.iter().find_map(|name| answer.get(name)?.as_array())
}

/// The first of these fields that has a text. An empty one only if no other has more.
pub fn content<'a>(answer: &'a Value, names: &[&str]) -> Option<&'a str> {
    let answer = inner(answer);
    let texts = || names.iter().filter_map(|name| answer.get(name)?.as_str());
    texts().find(|text| !text.is_empty()).or_else(|| texts().next())
}

/// Whether the answer says so in this field.
pub fn is_true(answer: &Value, name: &str) -> bool {
    inner(answer).get(name).is_some_and(|value| *value == true)
}

/// Where the next page starts, in the way of Meta's API. `None` on the last page.
pub fn after(answer: &Value) -> Option<&str> {
    // Next to a `data` that is the list itself, or in the wrapper.
    let paging = [answer, inner(answer)].into_iter().find_map(|value| value.get("paging"))?;
    paging.get("next")?;
    paging["cursors"]["after"].as_str()
}

/// An ID that can go into an address or another request as it is.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '='))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wrappers_are_removed_and_nothing_is_searched_for() {
        for answer in [
            json!({"id": "a1"}),
            json!({"data": {"id": "a1"}}),
            json!({"response_data": {"id": "a1"}}),
            json!({"data": {"data": {"id": "a1"}}}),
        ] {
            assert_eq!(text(&answer, &["post_id", "id"]).as_deref(), Some("a1"), "{answer}");
        }
        // Somebody else's ID deeper in the answer is not the answer's.
        assert_eq!(text(&json!({"owner": {"id": "a1"}}), &["id"]), None);
        assert_eq!(text(&json!({"id": 17}), &["id"]).as_deref(), Some("17"));
        assert_eq!(text(&json!({"id": ""}), &["id"]), None);
        // An empty document is not the same as an answer without one.
        let names = &["markdown", "text"];
        for (answer, expected) in [
            (json!({"markdown": "", "text": "Agenda"}), Some("Agenda")),
            (json!({"markdown": "# Agenda", "text": "Agenda"}), Some("# Agenda")),
            (json!({"markdown": ""}), Some("")),
            (json!({"id": "a1"}), None),
        ] {
            assert_eq!(content(&answer, names), expected, "{answer}");
        }
    }

    #[test]
    fn a_list_is_found_in_its_wrapper_and_a_missing_one_is_not_an_empty_one() {
        for answer in [json!({"data": [1]}), json!({"data": {"data": [1]}})] {
            assert_eq!(list(&answer, &["data"]).unwrap().len(), 1, "{answer}");
        }
        assert_eq!(list(&json!({"data": []}), &["data"]).unwrap().len(), 0);
        assert!(list(&json!({"message": "no"}), &["data"]).is_none());
    }

    #[test]
    fn ids_have_no_room_for_anything_else() {
        assert!(is_id("urn:li:share:7123") && is_id("aWdfZAG06_1=="));
        for bad in ["", "a b", "a/b", "a?b", "a'b", "ü"] {
            assert!(!is_id(bad), "{bad}");
        }
    }
}
