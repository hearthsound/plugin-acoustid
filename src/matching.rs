//! Title and artist comparison between the track the server asked for and the
//! recording AcoustID identified.
//!
//! Catalogs and MusicBrainz spell one song differently. A streaming catalog
//! writes `Blitzkrieg Bop (2016 Remaster)` or `Song - Radio Edit` or
//! `Song (feat. Guest)`, while MusicBrainz keeps the plain `Blitzkrieg Bop` and
//! moves featured artists into the artist credit. A comparison of the raw
//! titles therefore rejects correct files. This module compares titles in
//! three steps:
//!
//! 1. Both titles are folded: accents dropped, a few letters without a
//!    decomposition spelled out (`ø`, `ß`, `æ`), `&` and `+` read as `and`,
//!    case and punctuation removed, and a handful of spellings unified (`pt`
//!    and `part`, `nr` and `no`, roman numerals and digits, `'n'` and `and`).
//! 2. Trailing qualifiers are split off: bracketed groups, ` - ` suffixes and
//!    an unbracketed `feat.` credit. Each one is *neutral* (remaster,
//!    explicit, single version, deluxe, year, featured artist, soundtrack
//!    source), a *variant* (live, remix, acoustic, demo, instrumental, a named
//!    version), or *significant* (`Part 2`, `Reprise`, `Interlude`, anything
//!    else), and splitting stops at the first significant group, which stays
//!    part of the title.
//! 3. The remaining cores are compared. Equal cores with the same variants are
//!    the same title; equal cores with different variants, or one core
//!    contained in a longer one, are a variant of the same song; titles in
//!    different writing systems cannot be compared at all.
//!
//! Artists are compared the same way: every expected artist and every credited
//! artist is folded, a leading `the` dropped, and combined credits such as
//! `A & B` or `A feat. B` split into their members.
//!
//! Everything here is pure: it never touches the network and never depends on
//! the plugin bindings, so it is unit-tested on the host target.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

use crate::normalize::fold;

/// How two titles relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleMatch {
    /// The same title once neutral qualifiers are ignored.
    Same,
    /// The same song in another version: different variant qualifiers, or one
    /// title a longer form of the other.
    Variant,
    /// Different titles in the same writing system.
    Different,
    /// The titles are written in different scripts, or one has no letters or
    /// digits, so text cannot tell whether they name the same song.
    Incomparable,
}

/// How the expected artists relate to a recording's credited artists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistMatch {
    /// An expected artist is among the credited artists.
    Same,
    /// No expected artist is credited, and both sides are comparable.
    Different,
    /// One side names no artist, or the names are written in different
    /// scripts.
    Incomparable,
}

/// How a trailing title qualifier affects the identity of a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Qualifier {
    /// Does not change the recording: remaster, explicit, deluxe, year,
    /// featured artist, soundtrack source.
    Neutral,
    /// Names another version of the same song: live, remix, acoustic.
    Variant,
    /// Part of the title itself: `Part 2`, `Reprise`, anything unknown.
    Significant,
}

/// A writing system, as far as a title comparison needs to tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Hebrew,
    Arabic,
    Indic,
    Thai,
    Hangul,
    /// Han characters and the Japanese kana; Chinese and Japanese titles are
    /// compared as text rather than told apart.
    Cjk,
    Other,
}

/// Words that never change which recording a qualifier names.
const NEUTRAL_WORDS: &[&str] = &[
    "remaster",
    "remastered",
    "remasters",
    "remastering",
    "remasterizado",
    "remasterizada",
    "remasterise",
    "remasterisee",
    "remasterisiert",
    "remasterizzato",
    "remasterizzata",
    "remasterd",
    "digitally",
    "digital",
    "mastered",
    "master",
    "mastering",
    "mono",
    "stereo",
    "version",
    "versions",
    "versao",
    "radio",
    "single",
    "album",
    "lp",
    "ep",
    "explicit",
    "clean",
    "censored",
    "uncensored",
    "dirty",
    "bonus",
    "track",
    "tracks",
    "deluxe",
    "edition",
    "expanded",
    "anniversary",
    "special",
    "collector",
    "collectors",
    "reissue",
    "reissued",
    "re",
    "issue",
    "original",
    "edit",
    "edited",
    "hd",
    "hq",
    "hi",
    "res",
    "bit",
    "khz",
    "restored",
    "soundtrack",
    "ost",
    "motion",
    "picture",
    "film",
    "movie",
    "series",
    "tv",
    "music",
    "japan",
    "japanese",
    "uk",
    "us",
    "usa",
    "eu",
    "european",
    "international",
    "intl",
    "official",
    "audio",
    "lyrics",
    "video",
    "s",
    "of",
    "the",
    "and",
    "a",
    "to",
    "in",
    "from",
    "for",
    "new",
];

/// Words that mark another version of the same song.
const VARIANT_WORDS: &[&str] = &[
    "live",
    "vivo",
    "directo",
    "concert",
    "concierto",
    "remix",
    "rmx",
    "remixed",
    "mix",
    "mixed",
    "edit",
    "rework",
    "reworked",
    "version",
    "versions",
    "cover",
    "acoustic",
    "acustico",
    "acoustique",
    "akustik",
    "unplugged",
    "instrumental",
    "karaoke",
    "demo",
    "demos",
    "session",
    "sessions",
    "take",
    "dub",
    "flip",
    "bootleg",
    "vip",
    "extended",
    "orchestral",
    "symphonic",
    "piano",
    "acapella",
    "cappella",
    "sped",
    "slowed",
    "reverb",
    "nightcore",
    "rerecorded",
    "recorded",
    "recording",
    "mashup",
    "stripped",
    "alternate",
    "alt",
    "alternative",
    "early",
    "rough",
    "outtake",
    "rehearsal",
];

/// Words that open a qualifier crediting someone or naming a source, which
/// never changes the recording.
const CREDIT_OPENERS: &[&str] = &[
    "feat",
    "ft",
    "featuring",
    "with",
    "prod",
    "produced",
    "from",
];

/// Returns whether a token is a number, a year or an ordinal such as `40th`.
fn is_numeric_token(token: &str) -> bool {
    let digits = token.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &token[digits.len()..];
    !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
        && matches!(suffix, "" | "st" | "nd" | "rd" | "th" | "s")
}

/// Classifies one trailing qualifier by its folded tokens.
///
/// # Parameters
///
/// - `tokens`: the folded tokens of the qualifier, without its brackets or
///   dash.
///
/// # Returns
///
/// [`Qualifier::Neutral`] when it credits someone, names a source, or holds
/// only neutral words and numbers; [`Qualifier::Variant`] when it names
/// another version (`live`, `remix`, a named version); and
/// [`Qualifier::Significant`] otherwise.
fn classify(tokens: &[String]) -> Qualifier {
    let Some(first) = tokens.first() else {
        return Qualifier::Neutral;
    };
    if CREDIT_OPENERS.contains(&first.as_str()) {
        return Qualifier::Neutral;
    }
    // A mix named after a mastering step or a year is a remaster, not a
    // remix: "2011 Stereo Mix", "Original Mix", "2019 Mix".
    let mastering = tokens.iter().any(|token| {
        matches!(
            token.as_str(),
            "mono" | "stereo" | "original" | "album" | "radio" | "single"
        ) || token.starts_with("remaster")
            || is_numeric_token(token)
    });
    let all_neutral = tokens.iter().all(|token| {
        is_numeric_token(token)
            || NEUTRAL_WORDS.contains(&token.as_str())
            || (mastering && matches!(token.as_str(), "mix" | "mixed"))
    });
    if all_neutral {
        return Qualifier::Neutral;
    }
    if tokens
        .iter()
        .any(|token| VARIANT_WORDS.contains(&token.as_str()))
    {
        return Qualifier::Variant;
    }
    Qualifier::Significant
}

/// A title split into its core and the qualifiers that were removed from it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTitle {
    /// The folded tokens of the title without its removed qualifiers.
    core: Vec<String>,
    /// The folded tokens of every removed variant qualifier, sorted, so two
    /// titles naming the same variants compare equal.
    variants: Vec<String>,
}

/// Finds the trailing qualifier of a title, if it has one.
///
/// # Parameters
///
/// - `title`: the raw title, trimmed.
///
/// # Returns
///
/// The title before the qualifier and the qualifier text, or `None` when the
/// title does not end in a bracketed group, a ` - ` suffix or a `feat.`
/// credit.
fn split_trailing(title: &str) -> Option<(&str, &str)> {
    let closers = [(')', '('), (']', '['), ('}', '{')];
    if let Some(last) = title.chars().last()
        && let Some((_, opener)) = closers.iter().find(|(close, _)| *close == last)
    {
        // Walk back to the matching opener so nested groups stay whole.
        let mut depth = 0usize;
        for (index, character) in title.char_indices().rev() {
            if character == last {
                depth += 1;
            } else if character == *opener {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let inner = &title[index + character.len_utf8()..title.len() - last.len_utf8()];
                    return Some((&title[..index], inner));
                }
            }
        }
        return None;
    }
    for dash in [" - ", " \u{2013} ", " \u{2014} ", " -- "] {
        if let Some(index) = title.rfind(dash) {
            return Some((&title[..index], &title[index + dash.len()..]));
        }
    }
    let lower = title.to_lowercase();
    for marker in [" feat. ", " feat ", " ft. ", " ft ", " featuring "] {
        if let Some(index) = lower.rfind(marker)
            && title.is_char_boundary(index)
        {
            return Some((&title[..index], &title[index + 1..]));
        }
    }
    None
}

/// Splits a title into its core and its variant qualifiers.
///
/// Trailing qualifiers are removed one at a time from the end until the
/// first significant one, which stays in the core. A qualifier is never
/// removed when nothing would be left of the title.
fn parse_title(title: &str) -> ParsedTitle {
    let mut rest = title.trim();
    let mut variants: Vec<String> = Vec::new();
    while let Some((head, qualifier)) = split_trailing(rest) {
        let head = head.trim();
        if fold(head).is_empty() {
            break;
        }
        let tokens = fold(qualifier);
        match classify(&tokens) {
            Qualifier::Neutral => {}
            Qualifier::Variant => variants.extend(tokens),
            Qualifier::Significant => break,
        }
        rest = head;
    }
    variants.sort();
    variants.dedup();
    ParsedTitle {
        core: fold(rest),
        variants,
    }
}

/// Returns whether `needle` appears in `haystack` as a run of whole tokens.
fn contains_tokens(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty()
        && needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Returns whether two token lists differ only in where the words break, as
/// `Everytime` and `Every Time` do.
fn same_letters(left: &[String], right: &[String]) -> bool {
    left.concat() == right.concat()
}

/// Returns whether two token lists name the same words up to misspellings.
///
/// The lists must have the same length and differ in at least one word. A
/// differing pair must be two words of letters, at least five long, within
/// one edit (two from eight letters on) of each other, counting a swap of
/// neighbours as one edit: `Buffet` and `Buffett`, `Colour` and `Color`,
/// `Theatre` and `Theater`. Numbers and short words must be equal, so `Part 1`
/// and `Part 2`, `Bad` and `Bed`, or `Love` and `Lose` stay different.
fn misspelled(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left != right
        && left.iter().zip(right).all(|(one, other)| {
            if one == other {
                return true;
            }
            let letters = |word: &String| word.chars().all(char::is_alphabetic);
            let shortest = one.chars().count().min(other.chars().count());
            let allowed = if shortest >= 8 { 2 } else { 1 };
            letters(one) && letters(other) && shortest >= 5 && edit_distance(one, other) <= allowed
        })
}

/// Returns the optimal string alignment distance between two words: the
/// insertions, deletions, substitutions and swaps of neighbouring letters
/// that turn one into the other.
fn edit_distance(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let width = right.len() + 1;
    let mut table = vec![0usize; (left.len() + 1) * width];
    for (row, cell) in table.iter_mut().step_by(width).enumerate() {
        *cell = row;
    }
    for (column, cell) in table.iter_mut().take(width).enumerate() {
        *cell = column;
    }
    for row in 1..=left.len() {
        for column in 1..=right.len() {
            let cost = usize::from(left[row - 1] != right[column - 1]);
            let mut best = (table[(row - 1) * width + column] + 1)
                .min(table[row * width + column - 1] + 1)
                .min(table[(row - 1) * width + column - 1] + cost);
            if row > 1
                && column > 1
                && left[row - 1] == right[column - 2]
                && left[row - 2] == right[column - 1]
            {
                best = best.min(table[(row - 2) * width + column - 2] + 1);
            }
            table[row * width + column] = best;
        }
    }
    table[left.len() * width + right.len()]
}

/// Returns the script most letters of a text are written in.
///
/// # Returns
///
/// The dominant script, or `None` when the text has no letters.
fn dominant_script(value: &str) -> Option<Script> {
    let mut counts: Vec<(Script, usize)> = Vec::new();
    for character in value.nfkd() {
        if !character.is_alphabetic() || canonical_combining_class(character) != 0 {
            continue;
        }
        let script = script_of(character);
        match counts.iter_mut().find(|(seen, _)| *seen == script) {
            Some((_, count)) => *count += 1,
            None => counts.push((script, 1)),
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(script, _)| script)
}

/// Returns the script of one letter.
fn script_of(character: char) -> Script {
    match u32::from(character) {
        0x0041..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => Script::Latin,
        0x0370..=0x03FF | 0x1F00..=0x1FFF => Script::Greek,
        0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Script::Cyrillic,
        0x0590..=0x05FF => Script::Hebrew,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFEFF => Script::Arabic,
        0x0900..=0x0DFF => Script::Indic,
        0x0E00..=0x0E7F => Script::Thai,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => Script::Hangul,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => {
            Script::Cjk
        }
        _ => Script::Other,
    }
}

/// Returns whether two texts are written in different scripts.
fn scripts_differ(left: &str, right: &str) -> bool {
    match (dominant_script(left), dominant_script(right)) {
        (Some(left), Some(right)) => left != right,
        _ => false,
    }
}

/// Compares the title the server asked for with an identified title.
///
/// # Parameters
///
/// - `expected`: the title of the track the server asked for.
/// - `identified`: the title of the recording AcoustID identified.
///
/// # Returns
///
/// How the titles relate; see [`TitleMatch`].
///
/// # Example
///
/// ```text
/// compare_titles("Blitzkrieg Bop (2016 Remaster)", "Blitzkrieg Bop") -> Same
/// compare_titles("Halo (Live)", "Halo") -> Variant
/// compare_titles("Halo", "Crazy in Love") -> Different
/// compare_titles("Sakura", "\u{3055}\u{304f}\u{3089}") -> Incomparable
/// ```
pub fn compare_titles(expected: &str, identified: &str) -> TitleMatch {
    let left_full = fold(expected);
    let right_full = fold(identified);
    if left_full.is_empty() || right_full.is_empty() {
        return TitleMatch::Incomparable;
    }
    if left_full == right_full {
        return TitleMatch::Same;
    }
    let left = parse_title(expected);
    let right = parse_title(identified);
    if !left.core.is_empty() && (left.core == right.core || same_letters(&left.core, &right.core)) {
        return if left.variants == right.variants {
            TitleMatch::Same
        } else {
            TitleMatch::Variant
        };
    }
    let (shorter, longer) = if left.core.len() <= right.core.len() {
        (&left.core, &right.core)
    } else {
        (&right.core, &left.core)
    };
    let shorter_chars: usize = shorter.iter().map(String::len).sum();
    if shorter.len() >= 2 && shorter_chars >= 8 && contains_tokens(longer, shorter) {
        return TitleMatch::Variant;
    }
    if misspelled(&left.core, &right.core) {
        return TitleMatch::Variant;
    }
    if scripts_differ(expected, identified) {
        return TitleMatch::Incomparable;
    }
    TitleMatch::Different
}

/// Folds an artist name, dropping a leading `the`.
fn fold_artist(name: &str) -> Vec<String> {
    let mut tokens = fold(name);
    if tokens.len() > 1 && tokens[0] == "the" {
        tokens.remove(0);
    }
    tokens
}

/// Returns the folded forms of one credited name: the whole name and each
/// member of a combined credit such as `A & B`, `A, B` or `A feat. B`.
fn artist_forms(name: &str) -> Vec<Vec<String>> {
    let mut forms = vec![fold_artist(name)];
    let whole = fold(name);
    let mut member: Vec<String> = Vec::new();
    // `x` and `v` fold to the numerals 10 and 5, so they cannot separate.
    let separators = ["and", "feat", "with", "vs", "versus", "y", "et", "und", "e"];
    let raw_separators: &[char] = &[',', '/', ';', '\u{d7}'];
    // Split on punctuation first, then on joining words within each piece.
    for piece in name.split(raw_separators) {
        for token in fold(piece) {
            if separators.contains(&token.as_str()) {
                if !member.is_empty() {
                    forms.push(strip_the(std::mem::take(&mut member)));
                }
            } else {
                member.push(token);
            }
        }
        if !member.is_empty() {
            forms.push(strip_the(std::mem::take(&mut member)));
        }
    }
    if !whole.is_empty() {
        forms.push(whole);
    }
    forms.retain(|form| !form.is_empty());
    forms.dedup();
    forms
}

/// Drops a leading `the` from a multi-token name.
fn strip_the(mut tokens: Vec<String>) -> Vec<String> {
    if tokens.len() > 1 && tokens[0] == "the" {
        tokens.remove(0);
    }
    tokens
}

/// Compares the expected artists with a recording's credited artists.
///
/// # Parameters
///
/// - `expected`: the artists of the track the server asked for.
/// - `credited`: the names credited on the identified recording.
///
/// # Returns
///
/// [`ArtistMatch::Same`] when any form of an expected artist equals, or is
/// contained as whole words in, any form of a credited name (or of all
/// credited names joined); [`ArtistMatch::Incomparable`] when a side has no
/// usable name or the names are written in different scripts; and
/// [`ArtistMatch::Different`] otherwise.
///
/// # Example
///
/// ```text
/// compare_artists(["Simon & Garfunkel"], ["Simon & Garfunkel"]) -> Same
/// compare_artists(["Daft Punk feat. Pharrell"], ["Daft Punk", "Pharrell Williams"]) -> Same
/// compare_artists(["Ramones"], ["Misfits"]) -> Different
/// ```
pub fn compare_artists(expected: &[String], credited: &[String]) -> ArtistMatch {
    let expected_forms: Vec<Vec<String>> = expected
        .iter()
        .flat_map(|name| artist_forms(name))
        .collect();
    let mut credited_forms: Vec<Vec<String>> = credited
        .iter()
        .flat_map(|name| artist_forms(name))
        .collect();
    let joined: String = credited.join(" & ");
    credited_forms.extend(artist_forms(&joined));
    if expected_forms.is_empty() || credited_forms.is_empty() {
        return ArtistMatch::Incomparable;
    }
    let same = expected_forms.iter().any(|wanted| {
        credited_forms.iter().any(|found| {
            wanted == found
                || (wanted.iter().map(String::len).sum::<usize>() >= 4
                    && contains_tokens(found, wanted))
                || (found.iter().map(String::len).sum::<usize>() >= 4
                    && contains_tokens(wanted, found))
        })
    });
    if same {
        return ArtistMatch::Same;
    }
    if scripts_differ(&expected.join(" "), &credited.join(" ")) {
        return ArtistMatch::Incomparable;
    }
    ArtistMatch::Different
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    /// Pairs of a catalog title and the MusicBrainz title of the same
    /// recording, each of which must compare as the same title.
    const SAME_TITLES: &[(&str, &str)] = &[
        ("Blitzkrieg Bop (2016 Remaster)", "Blitzkrieg Bop"),
        ("Commando (1999 Remaster)", "Commando"),
        ("Commando  (1999 Remaster)", "Commando"),
        (
            "Do You Remember Rock 'n' Roll Radio? (2002 Remaster)",
            "Do You Remember Rock \u{2019}n\u{2019} Roll Radio?",
        ),
        (
            "I Just Want to Have Something to Do (1999 Remaster)",
            "I Just Want to Have Something to Do",
        ),
        ("Here Comes the Sun - Remastered 2009", "Here Comes the Sun"),
        ("Here Comes The Sun - 2019 Mix", "Here Comes the Sun"),
        ("Paint It, Black - Mono Version", "Paint It, Black"),
        ("Hey Jude - Remastered 2015", "Hey Jude"),
        ("Bohemian Rhapsody - Remastered 2011", "Bohemian Rhapsody"),
        ("Intergalactic (Remastered 2009)", "Intergalactic"),
        ("Song [Remastered]", "Song"),
        ("Song {Remastered}", "Song"),
        ("Song (Remastered) [Explicit]", "Song"),
        ("HUMBLE. (Explicit)", "HUMBLE."),
        ("Shape of You (feat. Stormzy)", "Shape of You"),
        ("Stay (with Justin Bieber)", "Stay"),
        (
            "Lose Yourself - From \"8 Mile\" Soundtrack",
            "Lose Yourself",
        ),
        ("Let It Go (From \"Frozen\")", "Let It Go"),
        ("Song - Single Version", "Song"),
        ("Song - Radio Edit", "Song"),
        ("Song (Album Version)", "Song"),
        ("Song (Radio Version)", "Song"),
        ("Song - 2011 Stereo Mix", "Song"),
        ("Song (40th Anniversary Edition)", "Song"),
        ("Song (Deluxe Edition) [Remastered]", "Song"),
        ("Song (Bonus Track)", "Song"),
        ("Song (Japan Bonus Track)", "Song"),
        ("Song (Original Mix)", "Song"),
        ("Song (Clean)", "Song"),
        ("Song feat. Guest", "Song"),
        ("Song ft. Guest", "Song"),
        ("Song (feat. Guest) - Remastered", "Song"),
        ("Song (Original Motion Picture Soundtrack)", "Song"),
        ("Rock & Roll", "Rock and Roll"),
        ("Rock 'n' Roll", "Rock and Roll"),
        ("Part II", "Part 2"),
        ("Pt. 2", "Part 2"),
        ("Symphony Nr. 5", "Symphony No. 5"),
        ("Bj\u{f6}rk", "Bjork"),
        ("J\u{f3}ga", "Joga"),
        ("Ain't No Sunshine", "Ain\u{2019}t No Sunshine"),
        ("WHAT'S UP", "What\u{2019}s Up?"),
        ("Hello", "  h\u{e9}llo "),
        ("Everytime", "Every Time"),
        ("Doo-Wop (That Thing)", "Doo Wop (That Thing)"),
        ("Song (Live)", "Song (live)"),
        ("Song (Remix)", "Song (remix)"),
        (
            "Lady Marmalade (From \"Moulin Rouge\" Soundtrack)",
            "Lady Marmalade",
        ),
        ("Song - Remastered Version", "Song"),
        ("Song - Mono / Remastered", "Song"),
        ("Song (Remasterizado)", "Song"),
        ("Song (Remastered 2024) (feat. Guest)", "Song"),
        ("Song (2009 Remaster) - Bonus Track", "Song"),
        ("\u{3055}\u{304f}\u{3089}", "\u{3055}\u{304f}\u{3089}"),
        (
            "\u{41b}\u{435}\u{442}\u{43e}",
            "\u{41b}\u{435}\u{442}\u{43e}",
        ),
    ];

    /// Pairs that name the same song in another version.
    const VARIANT_TITLES: &[(&str, &str)] = &[
        ("Song (Live)", "Song"),
        ("Song - Live at Wembley 1986", "Song"),
        ("Song (Live) [2016 Remaster]", "Song"),
        ("Song (Acoustic)", "Song"),
        ("Song (Acoustic Version)", "Song"),
        ("Song (Demo)", "Song"),
        ("Song (Instrumental)", "Song"),
        ("Song (Calvin Harris Remix)", "Song"),
        ("Song - Extended Mix", "Song"),
        ("Song (Taylor's Version)", "Song"),
        ("Song (Sped Up)", "Song"),
        ("Song (Unplugged)", "Song"),
        ("Song", "Song (live)"),
        ("Song (En Vivo)", "Song"),
        (
            "Beethoven: Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio",
            "Symphony No. 5 in C minor, op. 67: I. Allegro con brio",
        ),
        ("Live At the Chinese Buffet", "Live at the Chinese Buffett"),
        ("Colour Me Blue", "Color Me Blue"),
        ("Theatre", "Theater"),
        ("Recieve the Message", "Receive the Message"),
    ];

    /// Pairs that name different songs.
    const DIFFERENT_TITLES: &[(&str, &str)] = &[
        ("Halo", "Crazy in Love"),
        ("Blitzkrieg Bop", "Judy Is a Punk"),
        ("Song (Part 1)", "Song (Part 2)"),
        ("Intro", "Outro"),
        ("Intro", "Intro (Reprise)"),
        ("Song", "Song Interlude"),
        (
            "Symphony No. 5 in C minor, Op. 67: I. Allegro con brio",
            "Symphony No. 5 in C minor, Op. 67: II. Andante con moto",
        ),
        ("Hey Jude", "Hey Bulldog"),
        ("Bad", "Bed"),
        ("Song 1", "Song 2"),
        ("Love Me", "Lose Me"),
        ("Track 10", "Track 11"),
    ];

    #[test]
    fn same_titles_compare_as_the_same() {
        for (expected, identified) in SAME_TITLES {
            assert_eq!(
                compare_titles(expected, identified),
                TitleMatch::Same,
                "{expected:?} vs {identified:?}"
            );
            assert_eq!(
                compare_titles(identified, expected),
                TitleMatch::Same,
                "{identified:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn versions_of_a_song_compare_as_variants() {
        for (expected, identified) in VARIANT_TITLES {
            assert_eq!(
                compare_titles(expected, identified),
                TitleMatch::Variant,
                "{expected:?} vs {identified:?}"
            );
        }
    }

    #[test]
    fn different_songs_compare_as_different() {
        for (expected, identified) in DIFFERENT_TITLES {
            assert_eq!(
                compare_titles(expected, identified),
                TitleMatch::Different,
                "{expected:?} vs {identified:?}"
            );
        }
    }

    #[test]
    fn titles_in_different_scripts_cannot_be_compared() {
        assert_eq!(
            compare_titles("Sakura", "\u{3055}\u{304f}\u{3089}"),
            TitleMatch::Incomparable
        );
        assert_eq!(
            compare_titles("Kino", "\u{41a}\u{438}\u{43d}\u{43e}"),
            TitleMatch::Incomparable
        );
        assert_eq!(
            compare_titles("Gangnam Style", "\u{AC15}\u{B0A8}\u{C2A4}\u{D0C0}\u{C77C}"),
            TitleMatch::Incomparable
        );
        assert_eq!(compare_titles("...", "Song"), TitleMatch::Incomparable);
    }

    #[test]
    fn a_title_made_only_of_a_qualifier_keeps_it() {
        assert_eq!(compare_titles("(Live)", "Live"), TitleMatch::Same);
        assert_eq!(
            compare_titles("Intro (Live)", "Outro"),
            TitleMatch::Different
        );
    }

    #[test]
    fn a_short_core_is_not_matched_by_containment() {
        assert_eq!(compare_titles("Song", "Song Two"), TitleMatch::Different);
    }

    #[test]
    fn artists_match_across_spellings_and_credits() {
        let cases: &[(&[&str], &[&str])] = &[
            (&["Ramones"], &["Ramones"]),
            (&["The Beatles"], &["Beatles"]),
            (&["Beatles"], &["The Beatles"]),
            (&["Simon & Garfunkel"], &["Simon & Garfunkel"]),
            (&["Simon and Garfunkel"], &["Simon & Garfunkel"]),
            (&["Earth, Wind & Fire"], &["Earth, Wind & Fire"]),
            (
                &["Daft Punk feat. Pharrell"],
                &["Daft Punk", "Pharrell Williams"],
            ),
            (&["Pharrell Williams"], &["Daft Punk", "Pharrell Williams"]),
            (&["JAY-Z"], &["JAY\u{2010}Z"]),
            (&["Beyonc\u{e9}"], &["Beyonce"]),
            (&["Jimi Hendrix"], &["The Jimi Hendrix Experience"]),
            (&["Guns N' Roses"], &["Guns N\u{2019} Roses"]),
            (&["AC/DC"], &["AC/DC"]),
            (&["Sigur R\u{f3}s"], &["Sigur R\u{f3}s"]),
            (&["R\u{f8}yksopp"], &["R\u{f6}yksopp"]),
            (
                &["Calvin Harris", "Dua Lipa"],
                &["Calvin Harris & Dua Lipa"],
            ),
            (&["Calvin Harris & Dua Lipa"], &["Dua Lipa"]),
            (&["Tyler, The Creator"], &["Tyler, the Creator"]),
            (&["P!nk"], &["P!nk"]),
            (&["$uicideboy$"], &["$uicideboy$"]),
        ];
        for (expected, credited) in cases {
            assert_eq!(
                compare_artists(&names(expected), &names(credited)),
                ArtistMatch::Same,
                "{expected:?} vs {credited:?}"
            );
        }
    }

    #[test]
    fn different_artists_do_not_match() {
        assert_eq!(
            compare_artists(&names(&["Ramones"]), &names(&["Misfits"])),
            ArtistMatch::Different
        );
        assert_eq!(
            compare_artists(&names(&["The The"]), &names(&["The Who"])),
            ArtistMatch::Different
        );
    }

    #[test]
    fn artists_in_different_scripts_cannot_be_compared() {
        assert_eq!(
            compare_artists(&names(&["Kino"]), &names(&["\u{41a}\u{438}\u{43d}\u{43e}"])),
            ArtistMatch::Incomparable
        );
        assert_eq!(
            compare_artists(&[], &names(&["Somebody"])),
            ArtistMatch::Incomparable
        );
    }
}
