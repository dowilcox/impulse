//! Characters that hide what text says when it's drawn: control
//! characters, bidirectional overrides and isolates (which reorder what
//! follows: "Trojan Source"), zero-width and other invisible format
//! characters, the rest of Unicode's default-ignorable ones (Hangul
//! fillers, variation selectors, the combining grapheme joiner, tags),
//! line and paragraph separators, and the blank Braille pattern. Where someone must see exactly what a text holds (a command
//! about to run, a diff under review) they're written out as `\u{202E}`.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// A character that hides or rearranges text: a control character other
/// than a tab, a format character (category Cf), a line or paragraph
/// separator (Zl, Zp), any other default-ignorable code point (including
/// U+180E Mongolian Vowel Separator), or U+2800 (a Braille pattern with no
/// dots, drawn as a blank).
pub fn is_hidden(c: char) -> bool {
    c != '\t'
        && (c.is_control()
            || matches!(
                c.general_category(),
                GeneralCategory::Format
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
            )
            || is_default_ignorable(c)
            || c == '\u{180E}'
            || c == '\u{2800}')
}

/// Unicode's Default_Ignorable_Code_Point (DerivedCoreProperties.txt):
/// characters a renderer draws as nothing.
fn is_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// A variation selector: picks how the character before it is drawn (text
/// or emoji, a glyph variant of an ideograph).
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Whether a variation selector after `before` does what it's for: it
/// follows a visible character it can vary (not a space, a selector, or
/// ASCII other than a keycap's digit, `#` or `*`). A run of selectors, or
/// one with nothing to vary, carries nothing you can see.
fn varies(before: Option<char>) -> bool {
    before.is_some_and(|b| {
        !b.is_whitespace()
            && !is_hidden(b)
            && (!b.is_ascii() || b.is_ascii_digit() || b == '#' || b == '*')
    })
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

/// Whether `text` contains any letter of a right-to-left script.
pub fn has_right_to_left(text: &str) -> bool {
    text.chars().any(is_right_to_left)
}

/// `text` with what hides or reorders it written out, as [`revealed`] does,
/// but for prose, whatever its language: line ends stay, and so do
/// characters ordinary writing needs. Those are a joiner or non-joiner
/// between two visible characters outside ASCII (joined emoji, Persian,
/// Hindi), and the direction marks of a text with right-to-left letters,
/// which, unlike overrides, embeddings and isolates, reorder no letters.
pub fn revealed_prose(text: &str) -> String {
    revealed_prose_with_rtl(text, has_right_to_left(text))
}

/// [`revealed_prose`] with the right-to-left context supplied by the caller,
/// e.g. from a surrounding paragraph or document so a styled span of Latin
/// text inside Hebrew or Arabic prose keeps its direction marks.
pub fn revealed_prose_with_rtl(text: &str, right_to_left: bool) -> String {
    if !text.chars().any(|c| c != '\n' && is_hidden(c)) {
        return text.to_string();
    }
    let visible = |c: char| !c.is_ascii() && !c.is_whitespace() && !is_hidden(c);
    let mut shown = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let needed = match c {
            '\n' => true,
            '\u{200C}' | '\u{200D}' => {
                let before = shown.chars().next_back();
                before.is_some_and(|b| visible(b) || is_variation_selector(b))
                    && chars.peek().is_some_and(|after| visible(*after))
            }
            '\u{200E}' | '\u{200F}' | '\u{061C}' => right_to_left,
            _ => false,
        };
        if needed {
            shown.push(c);
        } else {
            push_revealed(&mut shown, c);
        }
    }
    shown
}

/// A letter of a right-to-left script: Hebrew, Arabic, Syriac, Thaana, N'Ko
/// and their neighbors.
fn is_right_to_left(c: char) -> bool {
    matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
        && !is_hidden(c)
}

/// Push `c` onto `out`, written out when it's hidden; a variation selector
/// is kept as it is right after a character it varies (an emoji's
/// `\u{FE0F}`), judged by what `out` ends with, so a written-out
/// character never counts.
pub fn push_revealed(out: &mut String, c: char) {
    if is_hidden(c) && !(is_variation_selector(c) && varies(out.chars().next_back())) {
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

    #[test]
    fn prose_keeps_what_its_language_needs() {
        for ordinary in [
            "One\n\ttwo café ✓ 日本",
            "👩\u{200D}💻 and 🏳\u{FE0F}\u{200D}🌈 and ❤\u{FE0F}",
            "می\u{200C}خواهم",
            "क्\u{200D}ष",
            "שלום C++\u{200E} עולם",
        ] {
            assert_eq!(revealed_prose(ordinary), ordinary);
        }
        assert_eq!(
            revealed_prose("a\u{202E}b\u{200B}c\u{200D}d\u{200F}\n"),
            "a\\u{202E}b\\u{200B}c\\u{200D}d\\u{200F}\n"
        );
        // Also among letters that go right to left.
        assert_eq!(revealed_prose("ש\u{202E}ל"), "ש\\u{202E}ל");
        assert_eq!(revealed_prose("é\u{200D}\u{200D}é"), "é\\u{200D}\\u{200D}é");
    }

    #[test]
    fn invisible_characters_outside_format_are_written_out_too() {
        assert_eq!(revealed("a\u{3164}b"), "a\\u{3164}b");
        assert_eq!(revealed("a\u{115F}\u{FFA0}b"), "a\\u{115F}\\u{FFA0}b");
        assert_eq!(revealed("a\u{034F}b"), "a\\u{34F}b");
        assert_eq!(revealed("a\u{2028}b\u{2029}c"), "a\\u{2028}b\\u{2029}c");
        assert_eq!(revealed("a\u{180E}b"), "a\\u{180E}b");
        assert_eq!(revealed_prose("a\u{180E}b"), "a\\u{180E}b");
        assert_eq!(revealed("a\u{2800}b"), "a\\u{2800}b");
        assert_eq!(revealed("a\u{E0041}b"), "a\\u{E0041}b");
        // A selector on its own, after ASCII, or in a run (data hidden in
        // selectors) is written out; one choosing an emoji's look isn't.
        assert_eq!(revealed("\u{FE0F}x"), "\\u{FE0F}x");
        assert_eq!(revealed("a\u{FE0F}"), "a\\u{FE0F}");
        assert_eq!(
            revealed("❤\u{FE0F} 1\u{FE0F}\u{20E3}"),
            "❤\u{FE0F} 1\u{FE0F}\u{20E3}"
        );
        assert_eq!(
            revealed("❤\u{FE0F}\u{FE0F}\u{E0100}"),
            "❤\u{FE0F}\\u{FE0F}\\u{E0100}"
        );
        assert_eq!(revealed("葛\u{E0100}"), "葛\u{E0100}");
        assert!(is_hidden('\u{FE0F}') && is_hidden('\u{3164}') && is_hidden('\u{180E}'));
    }

    #[test]
    fn prose_with_rtl_context_keeps_direction_marks_in_latin_spans() {
        assert_eq!(revealed_prose_with_rtl("C++\u{200E}", true), "C++\u{200E}");
        assert_eq!(
            revealed_prose_with_rtl("C++\u{200E}", false),
            "C++\\u{200E}"
        );
        // Overrides are still escaped even in RTL context.
        assert_eq!(
            revealed_prose_with_rtl("C++\u{202E}", true),
            "C++\\u{202E}"
        );
        assert!(has_right_to_left("שלום"));
        assert!(!has_right_to_left("C++"));
    }
}
