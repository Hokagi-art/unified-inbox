//! Number checking: the rule that keeps a wrong price away from a customer.
//!
//! The failure this prevents is specific. A model writes "السعر ٥٧٠٠٠ جنيه" for a sofa whose price
//! is ٤٧٠٠٠, and the customer reads it as a real quote. A checker that only looks at ASCII digits,
//! or only at runs of three or more, misses both halves of that: Arabic-Indic digits pass through
//! untouched, and a two-digit figure is never looked at.
//!
//! So: every number in the draft is normalised to ASCII first, then checked against the knowledge
//! base. Every number, of every length.

use crate::prompt::KnowledgeBase;

/// A number in a draft that the knowledge base does not support.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberProblem {
    /// The figure as it appeared, before normalisation.
    pub as_written: String,
    /// The same figure in ASCII digits.
    pub normalised: String,
    /// Where in the draft it appeared, in characters, so a person can be shown the sentence.
    pub at: usize,
}

/// Fold Arabic-Indic and Eastern Arabic-Indic digits to ASCII.
///
/// Both ranges are folded: ٠-٩ (U+0660-U+0669) as used in Egypt and the Gulf, and ۰-۹
/// (U+06F0-U+06F9) as used in Persian text, because a message that mixes them is common enough.
/// Arabic thousands and decimal separators are folded too, so ٤٧٫٥ and 47.5 compare equal.
pub fn normalise_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let folded = match c {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
            '\u{066B}' => '.',
            '\u{066C}' | '\u{060C}' => ',',
            other => other,
        };
        out.push(folded);
    }
    out
}

/// Every number in `text` that the knowledge base does not contain.
///
/// The comparison is on the digit string, after normalisation, so ٤٧٠٠٠, 47,000 and 47000 all
/// count as the same figure. Percentages, durations and quantities are numbers too, which is
/// deliberate: "التسليم بعد ٥ أيام" is a promise.
pub fn check_numbers(text: &str, kb: &KnowledgeBase) -> Vec<NumberProblem> {
    // One pass over the original, folding as it goes and remembering where each folded character
    // came from. Doing it in two passes and then indexing the original with offsets measured on the
    // folded string is how the first version of this reported the wrong text: an Arabic-Indic digit
    // is two bytes and its ASCII form is one.
    let mut folded = String::with_capacity(text.len());
    // One entry per folded byte: where that byte came from in the original. Keyed by byte offset,
    // because the two strings do not have the same length once an Arabic-Indic digit is folded.
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(text.len());
    for (byte_at, c) in text.char_indices() {
        let end = byte_at + c.len_utf8();
        let out = match c {
            '\u{0660}'..='\u{0669}' => char::from(b'0' + (c as u32 - 0x0660) as u8),
            '\u{06F0}'..='\u{06F9}' => char::from(b'0' + (c as u32 - 0x06F0) as u8),
            '\u{066B}' => '.',
            '\u{066C}' | '\u{060C}' => ',',
            other => other,
        };
        let folded_at = folded.len();
        folded.push(out);
        for offset in folded_at..folded.len() {
            spans.push((offset, byte_at, end));
        }
    }

    let bytes = folded.as_bytes();
    let mut problems = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        // A figure is digits, optionally with thousands separators between digits and one decimal
        // point. Commas inside a number are separators, not the end of it: 47,000 is one figure.
        let mut end = index;
        while end < bytes.len() {
            let byte = bytes[end];
            let digit = byte.is_ascii_digit();
            let separator = (byte == b',' || byte == b'.')
                && end + 1 < bytes.len()
                && bytes[end + 1].is_ascii_digit();
            if digit || separator {
                end += 1;
            } else {
                break;
            }
        }
        let figure = &folded[start..end];
        let digits: String = figure.chars().filter(|c| c.is_ascii_digit()).collect();
        let integer_part: String = figure
            .split('.')
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        let known = !digits.is_empty()
            && (kb.knows_number(&digits)
                || (!integer_part.is_empty() && kb.knows_number(&integer_part)));
        if !known {
            let (from, to) = (spans[start].1, spans[end - 1].2);
            problems.push(NumberProblem {
                as_written: text[from..to].to_owned(),
                normalised: digits,
                at: from,
            });
        }
        index = end;
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prompt::Product;

    fn kb() -> KnowledgeBase {
        KnowledgeBase::new(vec![Product {
            name: "كنبة ثلاثية".to_owned(),
            price: "47000".to_owned(),
            facts: vec!["التسليم بعد 5 أيام".to_owned()],
        }])
    }

    #[test]
    fn arabic_indic_digits_are_folded_to_ascii() {
        assert_eq!(normalise_digits("٤٧٠٠٠"), "47000");
        assert_eq!(normalise_digits("۵۷۰۰۰"), "57000");
        assert_eq!(normalise_digits("٤٧٫٥"), "47.5");
    }

    #[test]
    fn a_price_written_in_arabic_indic_digits_is_checked() {
        // The exact failure: the model invents ٥٧٠٠٠ for a ٤٧٠٠٠ sofa.
        let problems = check_numbers("السعر ٥٧٠٠٠ جنيه", &kb());
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].normalised, "57000");
        assert_eq!(problems[0].as_written, "٥٧٠٠٠");
    }

    #[test]
    fn the_right_price_in_arabic_indic_digits_passes() {
        assert!(check_numbers("السعر ٤٧٠٠٠ جنيه", &kb()).is_empty());
        assert!(check_numbers("السعر 47,000 جنيه", &kb()).is_empty());
    }

    #[test]
    fn a_two_digit_number_is_checked_too() {
        // A checker that only looks at runs of three or more misses this entirely.
        let problems = check_numbers("خصم 15%", &kb());
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].normalised, "15");
    }

    #[test]
    fn a_supported_two_digit_number_passes() {
        assert!(check_numbers("التسليم بعد 5 أيام", &kb()).is_empty());
    }

    #[test]
    fn every_number_in_a_long_reply_is_checked() {
        let problems = check_numbers("كنبة ٤٧٠٠٠، خصم 10%، والتسليم بعد 5 أيام", &kb());
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].normalised, "10");
    }

    #[test]
    fn a_decimal_price_is_compared_by_its_digits() {
        let problems = check_numbers("السعر ٤٧٠٠٠٫٠٠ جنيه", &kb());
        assert!(problems.is_empty());
    }
}
