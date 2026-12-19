//! The safety check for a generated SVG, as in Jonaki: the file is shown to
//! the user, so it must not run code or load anything from outside. A
//! document that fails is refused, not repaired.

/// Refuses anything that is not a plain SVG document.
///
/// # Errors
/// Returns a short reason when the document is refused.
pub fn check(text: &str) -> Result<(), String> {
    let lower = text.to_lowercase();
    let start = lower.trim_start();
    let is_svg =
        start.starts_with("<svg") || (start.starts_with("<?xml") && lower.contains("<svg"));
    if !is_svg {
        return Err("the answer is not an SVG document".to_string());
    }
    for (marker, what) in [
        ("<!doctype", "a DOCTYPE"),
        ("<!entity", "an entity declaration"),
        ("<script", "a script"),
        ("<foreignobject", "a foreignObject element"),
        ("@import", "a CSS import"),
    ] {
        if lower.contains(marker) {
            return Err(format!("the SVG contains {what}"));
        }
    }
    if has_event_attribute(&lower) {
        return Err("the SVG contains an event attribute such as onload".to_string());
    }
    if has_outside_reference(&lower) {
        return Err("the SVG refers to something outside the document".to_string());
    }
    Ok(())
}

/// An attribute such as ` onload=`: whitespace, `on`, letters, optional
/// spaces, `=`.
fn has_event_attribute(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for (index, _) in lower.match_indices("on") {
        let after_space =
            index > 0 && (bytes[index - 1].is_ascii_whitespace() || bytes[index - 1] == b'/');
        if !after_space {
            continue;
        }
        let rest = &lower[index + 2..];
        let name_end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        if name_end > 0 && rest[name_end..].trim_start().starts_with('=') {
            return true;
        }
    }
    false
}

/// An `href` or `src` that is not `#id` or a `data:image/` URI, or a
/// CSS `url(...)` that does not point inside the document.
fn has_outside_reference(lower: &str) -> bool {
    for name in ["href", "src"] {
        for value in attribute_values(lower, name) {
            if !value.starts_with('#') && !value.starts_with("data:image/") {
                return true;
            }
        }
    }
    for (index, _) in lower.match_indices("url(") {
        let target = lower[index + 4..]
            .trim_start()
            .trim_start_matches(['"', '\'']);
        if !target.starts_with('#') {
            return true;
        }
    }
    false
}

/// The start of every value given to the attribute `name` (also as
/// `xlink:name`), after `=`, spaces and an opening quote.
fn attribute_values<'a>(lower: &'a str, name: &str) -> Vec<&'a str> {
    let mut values = Vec::new();
    for (index, _) in lower.match_indices(name) {
        let after_name = lower[index + name.len()..].trim_start();
        if let Some(value) = after_name.strip_prefix('=') {
            values.push(value.trim_start().trim_start_matches(['"', '\'']));
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn only_plain_documents_pass() {
        let wrap = |inner: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{inner}</svg>");
        let refused = [
            "<html><svg></svg></html>".to_string(),
            "<!DOCTYPE svg><svg></svg>".to_string(),
            wrap("<script>alert(1)</script>"),
            wrap("<rect onload=\"x()\"/>"),
            wrap("<rect\nonClick = 'x()'/>"),
            wrap("<image href=\"https://evil.example/a.png\"/>"),
            wrap("<use xlink:href = 'file:///etc/passwd'/>"),
            wrap("<rect style=\"fill:url(https://evil.example/p)\"/>"),
            wrap("<style>@import 'x.css';</style>"),
            wrap("<foreignObject><div/></foreignObject>"),
        ];
        for document in refused {
            assert!(check(&document).is_err(), "passed: {document}");
        }
        let accepted = [
            wrap("<rect fill=\"url(#grad)\"/><use href=\"#a\"/>"),
            wrap("<image href=\"data:image/png;base64,aGk=\"/>"),
            wrap("<text>Click on the button</text>"),
            format!("<?xml version=\"1.0\"?>\n{}", wrap("")),
        ];
        for document in accepted {
            assert_eq!(check(&document), Ok(()), "{document}");
        }
    }
}
