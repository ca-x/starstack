use super::Source;

const WIDTH: usize = 2800;

pub(super) fn terms(question: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut add = |word: String| {
        if terms.len() < 48 && !terms.contains(&word) {
            terms.push(word);
        }
    };
    for word in question.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_') {
        let word = word.to_ascii_lowercase();
        if word.len() >= 3
            && !matches!(
                word.as_str(),
                "the" | "and" | "how" | "does" | "what" | "this" | "work" | "using"
            )
        {
            add(word);
        }
    }
    for run in question.split(|ch: char| !matches!(ch, '\u{3400}'..='\u{9fff}')) {
        for (left, right) in run.chars().zip(run.chars().skip(1)) {
            add(format!("{left}{right}"));
        }
    }
    terms
}

pub(super) fn select(path: String, text: &str, terms: &[String]) -> Source {
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(offset, _)| offset)
        .chain([text.len()])
        .collect();
    let last = (offsets.len() - 1).saturating_sub(WIDTH);
    let mut best = 0;
    let mut score = (0, 0);
    if last > 0 && !terms.is_empty() {
        for start in (0..last).step_by(WIDTH / 2).chain([last]) {
            let slice = text[offsets[start]..offsets[start + WIDTH]].to_ascii_lowercase();
            let mut rank = (0, 0);
            for term in terms {
                let count = slice.matches(term).take(3).count();
                rank.0 += usize::from(count > 0);
                rank.1 += count;
            }
            if rank > score {
                best = start;
                score = rank;
            }
        }
    }
    let start = offsets[best];
    let end = offsets[(best + WIDTH).min(offsets.len() - 1)];
    let body = &text[start..end];
    let start_line = 1 + text[..start].bytes().filter(|byte| *byte == b'\n').count();
    let end_line = start_line
        + body
            .strip_suffix('\n')
            .unwrap_or(body)
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
    Source {
        path,
        text: body.into(),
        start_line,
        end_line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cites_late_evidence_without_growing_the_excerpt() {
        let body = format!(
            "{}fn rotate_token() {{ /* 刷新凭证 */ }}\r\n",
            "旧代码\r\n".repeat(1200)
        );
        for question in ["如何调用rotate_token？", "在哪里刷新凭证？"] {
            let source = select("auth.rs".into(), &body, &terms(question));
            assert!(source.text.contains("fn rotate_token()"));
            assert!(source.text.chars().count() <= WIDTH);
            assert!(source.start_line > 1);
            assert_eq!(source.end_line, 1201);
        }
        let head = select("auth.rs".into(), &body, &terms("unmatched"));
        assert_eq!(head.start_line, 1);
        assert_eq!(head.text, body.chars().take(WIDTH).collect::<String>());
    }
}
