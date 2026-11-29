use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(super) fn limit(requested: Option<usize>) -> Result<usize> {
    let limit = requested.unwrap_or(32 * 1024);
    ensure!(
        (256..=256 * 1024).contains(&limit),
        "max_bytes must be between 256 and 262144"
    );
    Ok(limit)
}

pub(super) fn pack(cards: Vec<Value>, mut answer: Value, query: &str, limit: usize) -> Value {
    answer["repositories"] = Value::Array(cards);
    if answer.to_string().len() <= limit {
        return answer;
    }
    let cards = answer
        .as_object_mut()
        .unwrap()
        .remove("repositories")
        .unwrap();
    let cards = cards.as_array().unwrap();
    let mut result =
        json!({"repositories": [], "truncated": true, "omitted_repositories": cards.len()});
    let mut remaining = limit - result.to_string().len();
    let mut packed = Vec::new();
    for card in cards {
        let locator = json!({"full_name":card["full_name"],"html_url":card["html_url"]});
        let size = locator.to_string().len() + usize::from(!packed.is_empty());
        if size > remaining {
            break;
        }
        remaining -= size;
        packed.push(locator);
    }
    let words: Vec<_> = query
        .split_whitespace()
        .take(16)
        .map(str::to_ascii_lowercase)
        .collect();
    for (slot, card) in packed.iter_mut().zip(cards) {
        let extra = card.to_string().len() - slot.to_string().len();
        if extra <= remaining {
            *slot = card.clone();
            remaining -= extra;
            continue;
        }
        let mut fields = ["description", "note", "summary", "language"];
        fields.sort_by_key(|field| {
            !card[*field].as_str().is_some_and(|text| {
                let lower = text.to_ascii_lowercase();
                words.iter().any(|word| lower.contains(word))
            })
        });
        for key in fields {
            if let Some(text) = card[key].as_str().filter(|value| !value.is_empty()) {
                let lower = text.to_ascii_lowercase();
                let matched = words
                    .iter()
                    .filter_map(|word| lower.find(word))
                    .min()
                    .unwrap_or(0);
                for length in [240, 96, 32, 8] {
                    let prefix = &text[..matched];
                    let start = prefix
                        .char_indices()
                        .rev()
                        .nth(length / 4)
                        .map_or(0, |(offset, _)| offset);
                    let mut chars = text[start..].chars();
                    let mut preview = if start == 0 {
                        String::new()
                    } else {
                        String::from("…")
                    };
                    preview.extend(chars.by_ref().take(length));
                    if chars.next().is_some() {
                        preview.push('…');
                    }
                    let cost = key.len() + 4 + json!(preview).to_string().len();
                    if cost <= remaining {
                        slot[key] = json!(preview);
                        remaining -= cost;
                        break;
                    }
                }
            }
        }
    }
    for (key, value) in answer.as_object().unwrap() {
        let cost = key.len() + 4 + value.to_string().len();
        if cost <= remaining {
            result[key] = value.clone();
            remaining -= cost;
        }
    }
    result["omitted_repositories"] = json!(cards.len() - packed.len());
    result["repositories"] = Value::Array(packed);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_escaping_and_long_notes_cannot_displace_fitting_locators() {
        let cards: Vec<_> = (0..9).map(|index| json!({"full_name":format!("a/{index}"),"html_url":format!("https://github.com/a/{index}"),"note":"中文\\\"\n".repeat(900)})).collect();
        let answer = json!({"answer":"🦀".repeat(500)});
        for limit in [256, 300, 512, 1000, 4096, 9000] {
            let result = pack(cards.clone(), answer.clone(), "中文", limit);
            assert!(result.to_string().len() <= limit);
            assert_eq!(result["truncated"], true);
            let hits = result["repositories"].as_array().unwrap();
            assert!(hits.len() >= 3);
            assert_eq!(
                hits.len() + result["omitted_repositories"].as_u64().unwrap() as usize,
                cards.len()
            );
            for (hit, card) in hits.iter().zip(&cards) {
                assert_eq!(hit["full_name"], card["full_name"]);
                assert_eq!(hit["html_url"], card["html_url"]);
            }
        }
    }

    #[test]
    fn small_payload_is_unchanged_and_invalid_limits_are_rejected() {
        let cards = vec![json!({"full_name":"a/b","html_url":"link","note":"审批"})];
        assert_eq!(
            pack(cards.clone(), json!({"answer":"ok"}), "", 256),
            json!({"repositories":cards,"answer":"ok"})
        );
        assert!(limit(Some(255)).is_err());
        assert!(limit(Some(262145)).is_err());
    }

    #[test]
    fn compact_notes_keep_late_matching_text() {
        let card = json!({"full_name":"a/b","html_url":"link","note":format!("{} 凭证轮换", "🦀".repeat(2000))});
        let result = pack(vec![card], json!({}), "凭证轮换", 512);
        assert!(
            result["repositories"][0]["note"]
                .as_str()
                .unwrap()
                .contains("凭证轮换")
        );
    }
}
