//! A small glob matcher for permission rules: `*` matches within one path
//! segment, `**` matches across segments, and `**/` also matches no folder
//! at all, so `src/**/*.rs` matches `src/main.rs`.

/// Whether `text` matches `pattern` as a whole.
#[must_use]
pub fn matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    matches_from(&pattern, &text)
}

fn matches_from(pattern: &[char], text: &[char]) -> bool {
    match pattern {
        [] => text.is_empty(),
        ['*', '*', '/', rest @ ..] => {
            if matches_from(rest, text) {
                return true;
            }
            (0..text.len())
                .any(|index| text[index] == '/' && matches_from(rest, &text[index + 1..]))
        }
        ['*', '*', rest @ ..] => (0..=text.len()).any(|skip| matches_from(rest, &text[skip..])),
        ['*', rest @ ..] => matches_within_segment(rest, text),
        [first, rest @ ..] => text.first() == Some(first) && matches_from(rest, &text[1..]),
    }
}

/// A single `*`: try every length up to the next `/`.
fn matches_within_segment(rest: &[char], text: &[char]) -> bool {
    for skip in 0..=text.len() {
        if matches_from(rest, &text[skip..]) {
            return true;
        }
        if text.get(skip) == Some(&'/') {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn matches_like_a_shell_glob() {
        let cases = [
            ("src/*.rs", "src/main.rs", true),
            ("src/*.rs", "src/a/main.rs", false),
            ("src/**", "src/a/b/c.rs", true),
            ("src/**/*.rs", "src/main.rs", true),
            ("src/**/*.rs", "src/a/b/main.rs", true),
            ("src/**/*.rs", "srcx/main.rs", false),
            ("/home/me/.env", "/home/me/.env", true),
            ("/home/me/.env", "/home/me/.envrc", false),
            ("*", "", true),
            ("a*b", "ab", true),
            ("a*b", "a/b", false),
            ("git log**", "git log --oneline src/x", true),
        ];
        for (pattern, text, expected) in cases {
            assert_eq!(matches(pattern, text), expected, "{pattern} against {text}");
        }
    }
}
