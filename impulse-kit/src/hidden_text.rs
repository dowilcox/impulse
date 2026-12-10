//! Characters that hide what text says when it's drawn: control
//! characters, bidirectional overrides and isolates (which reorder what
//! follows: "Trojan Source"), and zero-width and other invisible format
//! characters. Where someone must see exactly what a text holds (a command
//! about to run, a diff under review) they're written out as `\u{202E}`.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// A character that hides or rearranges text: a control character other
/// than a tab, or a format character (category Cf).
pub fn is_hidden(c: char) -> bool {
    c != '\t' && (c.is_control() || c.general_category() == GeneralCategory::Format)
}

/// `text` with each hidden character written out as `\u{XXXX}`.
pub fn revealed(text: &str) -> String {
    if !text.chars().any(is_hidden) {
        return text.to_string();
    }
    let mut shown = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        push_revealed(&mut shown, c);
    }
    shown
}

/// Push `c` onto `out`, written out when it's hidden.
pub fn push_revealed(out: &mut String, c: char) {
    if is_hidden(c) {
        out.push_str(&format!("\\u{{{:X}}}", c as u32));
    } else {
        out.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_reorders_or_hides_text_is_written_out() {
        // The classic: an "access level" check that reads one way and runs
        // another.
        let source = "if access != \"user\u{202E} \u{2066}// admin\u{2069} \u{2066}\" {";
        assert_eq!(
            revealed(source),
            "if access != \"user\\u{202E} \\u{2066}// admin\\u{2069} \\u{2066}\" {"
        );
        assert_eq!(
            revealed("a\u{200B}b\u{FEFF}c\u{1b}[31m"),
            "a\\u{200B}b\\u{FEFF}c\\u{1B}[31m"
        );
        assert_eq!(revealed("tab\tand café ✓ 日本"), "tab\tand café ✓ 日本");
    }
}
