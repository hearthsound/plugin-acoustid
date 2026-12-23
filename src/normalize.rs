//! Folding of titles and artist names into comparison tokens.
//!
//! AcoustID reports MusicBrainz titles and artist names, which spell accents,
//! apostrophes and punctuation differently from the catalog the server asked
//! about. Both sides of a comparison go through [`fold`], so "Bjork", "BJORK"
//! and "Bjork!" fold to the same tokens, and so do "Rock 'n' Roll" and
//! "Rock and Roll" or "Pt. II" and "Part 2".
//!
//! Everything here is pure: it never touches the network and never depends on
//! the plugin bindings, so it is unit-tested on the host target.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

/// Folds a title or name into comparison tokens.
///
/// The value is decomposed (NFKD) and combining marks are dropped; letters
/// without a decomposition are spelled out (`\u{f8}` as `o`, `\u{df}` as `ss`,
/// `\u{e6}` as `ae`); `&` and `+` become `and`; apostrophes join the letters
/// around them; letters are lowercased; every other character separates
/// tokens; and some tokens are unified so one name spelled two ways folds the
/// same: `pt` becomes `part`, `nr` becomes `no`, a lone `n` (from `'n'`)
/// becomes `and`, `ft` and `featuring` become `feat`, and roman numerals up to
/// twelve become digits.
///
/// # Parameters
///
/// - `value`: the title, artist name, or other text to fold.
///
/// # Returns
///
/// The tokens; empty when the value carries no letters or digits.
///
/// # Example
///
/// ```text
/// fold("Rock 'n' Roll Pt. II") -> ["rock", "and", "roll", "part", "2"]
/// fold("Don\u{2019}t Stop") -> ["dont", "stop"]
/// fold("---") -> []
/// ```
pub fn fold(value: &str) -> Vec<String> {
    let mut text = String::with_capacity(value.len());
    for character in value.nfkd() {
        if canonical_combining_class(character) != 0 {
            continue;
        }
        match character {
            '&' | '+' => text.push_str(" and "),
            '\u{f8}' | '\u{d8}' => text.push('o'),
            '\u{e6}' | '\u{c6}' => text.push_str("ae"),
            '\u{153}' | '\u{152}' => text.push_str("oe"),
            '\u{df}' => text.push_str("ss"),
            '\u{111}' | '\u{110}' => text.push('d'),
            '\u{142}' | '\u{141}' => text.push('l'),
            '\u{fe}' | '\u{de}' => text.push_str("th"),
            '\u{131}' => text.push('i'),
            '\'' | '\u{2019}' | '\u{2018}' | '`' | '\u{b4}' | '\u{2bc}' => {}
            other if other.is_alphanumeric() => text.extend(other.to_lowercase()),
            _ => text.push(' '),
        }
    }
    text.split_whitespace().map(unify_token).collect()
}

/// Maps one folded token to the spelling every side of a comparison uses.
fn unify_token(token: &str) -> String {
    let unified = match token {
        "pt" | "prt" => "part",
        "nr" | "num" => "no",
        "n" => "and",
        "vol" => "volume",
        "ft" | "featuring" => "feat",
        "i" => "1",
        "ii" => "2",
        "iii" => "3",
        "iv" => "4",
        "v" => "5",
        "vi" => "6",
        "vii" => "7",
        "viii" => "8",
        "ix" => "9",
        "x" => "10",
        "xi" => "11",
        "xii" => "12",
        other => return other.to_string(),
    };
    unified.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn ignores_accents() {
        // "Bjork" with an umlaut, "Joga" with an acute accent, and "Hello" with
        // an acute accent on the e, written with escapes so this file stays
        // ASCII.
        assert_eq!(fold("Bj\u{f6}rk"), tokens(&["bjork"]));
        assert_eq!(fold("J\u{f3}ga"), tokens(&["joga"]));
        assert_eq!(fold("H\u{e9}llo"), fold("Hello"));
    }

    #[test]
    fn spells_out_letters_without_a_decomposition() {
        assert_eq!(fold("M\u{f8}gwai"), tokens(&["mogwai"]));
        assert_eq!(fold("Stra\u{df}e"), tokens(&["strasse"]));
        assert_eq!(fold("\u{c6}sop"), tokens(&["aesop"]));
    }

    #[test]
    fn ignores_case() {
        assert_eq!(fold("HELLO"), tokens(&["hello"]));
        assert_eq!(fold("Hearthsound"), fold("HEARTHSOUND"));
    }

    #[test]
    fn replaces_punctuation_with_separators() {
        assert_eq!(fold("Hello, World!"), tokens(&["hello", "world"]));
        assert_eq!(fold("AC/DC"), tokens(&["ac", "dc"]));
    }

    #[test]
    fn apostrophes_join_their_letters() {
        assert_eq!(fold("Don't Stop"), tokens(&["dont", "stop"]));
        assert_eq!(fold("Don\u{2019}t Stop"), fold("Don't Stop"));
        assert_eq!(fold("70's"), tokens(&["70s"]));
    }

    #[test]
    fn unifies_spellings_of_one_name() {
        assert_eq!(
            fold("Rock 'n' Roll Pt. II"),
            tokens(&["rock", "and", "roll", "part", "2"])
        );
        assert_eq!(fold("Rock & Roll"), fold("Rock and Roll"));
        assert_eq!(fold("Symphony Nr. 5"), fold("Symphony No. 5"));
        assert_eq!(fold("Song ft. Guest"), fold("Song featuring Guest"));
    }

    #[test]
    fn collapses_whitespace_and_trims() {
        assert_eq!(fold("  Hello,   World! "), tokens(&["hello", "world"]));
        assert_eq!(fold("\tHello\nWorld\t"), tokens(&["hello", "world"]));
    }

    #[test]
    fn empty_text_folds_to_nothing() {
        assert!(fold("").is_empty());
        assert!(fold("   ").is_empty());
        assert!(fold("---").is_empty());
    }
}
