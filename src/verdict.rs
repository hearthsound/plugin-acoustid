//! The decision that turns an AcoustID lookup into a verification verdict.
//!
//! The rules are the ones the verification interface documents: results below
//! the configured confidence are ignored, and a result decides a verdict only
//! when it carries at least one MusicBrainz recording. A recording matches when
//! its MusicBrainz id is the one the server expected, or when its title is the
//! expected title and an expected artist is credited on it, as
//! [`crate::matching`] compares them: remaster, explicit, single-version,
//! featured-artist and soundtrack qualifiers are ignored, and spellings are
//! folded. The text rule matters because MusicBrainz keeps several recordings
//! of one song (album, single, remaster), and a correct file often
//! fingerprints to a different recording than the one the server resolved.
//!
//! A file is rejected only when AcoustID is sure it is a different song: a
//! recording with a different title in the same writing system, or the same
//! title by an unrelated artist. Everything text cannot decide is unknown
//! rather than a mismatch, so a correct file is never rejected over spelling:
//!
//! - a recording without a title or artists, which can only match by id;
//! - another version of the same song (live, remix, acoustic, a longer or
//!   shorter form of the title), which is still the song the listener asked
//!   for;
//! - a title or artist written in another script (a Japanese title against
//!   its romanization), or an expected track without artists.
//!
//! Everything here is pure: it never touches the network and never depends on
//! the plugin bindings beyond their plain data types, so it is unit-tested on
//! the host target.

use hearthsound_plugin::types::IdPair;
use hearthsound_plugin::verification_provider::exports::hearthsound::plugin::verification::{
    ExpectedTrack, Verdict, VerificationResult,
};

use crate::acoustid::{LookupResponse, LookupResult, Recording};
use crate::matching::{ArtistMatch, TitleMatch, compare_artists, compare_titles};

/// Namespace under which identified recordings are reported.
pub const RECORDING_NAMESPACE: &str = "mb-recording";

/// Returns the MusicBrainz recording id the expected track carries, if any.
///
/// # Parameters
///
/// - `expected`: the track the server asked for.
///
/// # Returns
///
/// The value of the first `mb-recording` id, trimmed, or `None` when the track
/// carries no usable one.
///
/// # Example
///
/// ```text
/// expected_recording_id(ExpectedTrack { ids: [id("mb-recording", "abc")], .. }) -> Some("abc")
/// expected_recording_id(ExpectedTrack { ids: [id("isrc", "USQX91300105")], .. }) -> None
/// ```
pub fn expected_recording_id(expected: &ExpectedTrack) -> Option<&str> {
    expected
        .ids
        .iter()
        .find(|id| id.namespace == RECORDING_NAMESPACE)
        .map(|id| id.value.trim())
        .filter(|value| !value.is_empty())
}

/// Decides what a lookup says about the expected track.
///
/// # Parameters
///
/// - `expected`: the track the server asked for.
/// - `response`: the decoded lookup response.
/// - `min_score`: results below this confidence are ignored; values outside 0
///   to 1 and non-finite values are clamped or replaced so a bad configuration
///   cannot change the meaning of a verdict.
///
/// # Returns
///
/// A match when a remaining result carries the expected recording by id, or
/// the same title with an expected artist credited; unknown when no remaining
/// result carries a recording, when a remaining recording lacks the title or
/// artists a text comparison needs, or when the closest recording is another
/// version of the song or cannot be compared by text; and a mismatch when
/// every remaining recording is a different song. The score is the deciding
/// result's confidence, and the identified ids are the recordings of the
/// deciding result.
///
/// # Example
///
/// ```text
/// decide(expected, lookup_with_the_expected_recording, 0.5).verdict -> Verdict::Match
/// decide(expected, lookup_below_the_floor, 0.5).verdict -> Verdict::Unknown
/// ```
pub fn decide(
    expected: &ExpectedTrack,
    response: &LookupResponse,
    min_score: f64,
) -> VerificationResult {
    let floor = if min_score.is_finite() {
        min_score.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let expected_id = expected_recording_id(expected);

    let mut ranked: Vec<&LookupResult> = response
        .results
        .iter()
        .filter(|result| result.score >= floor && !result.recordings.is_empty())
        .collect();
    ranked.sort_by(|left, right| right.score.total_cmp(&left.score));

    let mut unsure: Option<(&LookupResult, String)> = None;
    for result in &ranked {
        for recording in &result.recordings {
            match judge(recording, expected, expected_id) {
                Judgement::Match => return match_result(result),
                Judgement::Unsure(reason) => {
                    if unsure.is_none() {
                        unsure = Some((result, reason));
                    }
                }
                Judgement::Different | Judgement::Incomplete => {}
            }
        }
    }

    // A recording without a title or artists cannot be compared by text, so a
    // rejection built on it would be a guess. Stay unsure instead.
    if ranked
        .iter()
        .any(|result| result.recordings.iter().any(recording_lacks_metadata))
    {
        return incomplete_result();
    }

    if let Some((result, reason)) = unsure {
        return unsure_result(result, reason);
    }

    if let Some(best) = ranked.first() {
        return mismatch_result(best, expected);
    }

    unknown_result()
}

/// What one identified recording says about the expected track.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Judgement {
    /// The recording is the expected track.
    Match,
    /// The recording may be the expected track; text cannot decide, for the
    /// reason given.
    Unsure(String),
    /// The recording is a different song.
    Different,
    /// The recording lacks the title or artists a comparison needs.
    Incomplete,
}

/// Judges one identified recording against the expected track.
///
/// # Parameters
///
/// - `recording`: one recording of a remaining lookup result.
/// - `expected`: the track the server asked for.
/// - `expected_id`: the MusicBrainz recording id the track carries, if any.
///
/// # Returns
///
/// [`Judgement::Match`] when the recording carries `expected_id`, or its title
/// is the same and an expected artist is credited; [`Judgement::Unsure`] when
/// it is another version of the song by an expected artist, or when the
/// titles or artists cannot be compared; [`Judgement::Incomplete`] when it
/// lacks a title or artists; and [`Judgement::Different`] otherwise.
fn judge(recording: &Recording, expected: &ExpectedTrack, expected_id: Option<&str>) -> Judgement {
    if expected_id.is_some_and(|id| recording.id.trim().eq_ignore_ascii_case(id)) {
        return Judgement::Match;
    }
    if recording_lacks_metadata(recording) {
        return Judgement::Incomplete;
    }
    let title = recording.title.as_deref().unwrap_or_default();
    let credited: Vec<String> = recording
        .artists
        .iter()
        .map(|artist| artist.name.clone())
        .collect();
    let titles = compare_titles(&expected.title, title);
    let artists = compare_artists(&expected.artists, &credited);
    let described = format!("`{title}` by {}", credited.join(", "));
    match (titles, artists) {
        (TitleMatch::Same, ArtistMatch::Same) => Judgement::Match,
        (TitleMatch::Variant, ArtistMatch::Same) => {
            Judgement::Unsure(format!("identified another version, {described}"))
        }
        (TitleMatch::Incomparable, ArtistMatch::Same | ArtistMatch::Incomparable)
        | (TitleMatch::Same | TitleMatch::Variant, ArtistMatch::Incomparable) => Judgement::Unsure(
            format!("identified {described}, which text cannot compare with the expected track"),
        ),
        _ => Judgement::Different,
    }
}

/// Returns whether a recording lacks the metadata a text comparison needs.
///
/// # Parameters
///
/// - `recording`: the recording to inspect.
///
/// # Returns
///
/// `true` when the title is absent or blank, or when the recording credits no
/// artist with a non-blank name. Such a recording can still match by id, but a
/// text comparison against it proves nothing either way.
fn recording_lacks_metadata(recording: &Recording) -> bool {
    let title_missing = recording
        .title
        .as_deref()
        .is_none_or(|title| title.trim().is_empty());
    title_missing
        || recording
            .artists
            .iter()
            .all(|artist| artist.name.trim().is_empty())
}

/// Builds the result of a matching lookup result.
fn match_result(result: &LookupResult) -> VerificationResult {
    VerificationResult {
        verdict: Verdict::Match,
        score: confidence(result),
        detail: None,
        identified: identified(result),
    }
}

/// Builds the result of the best remaining lookup result, which identifies a
/// different recording.
fn mismatch_result(result: &LookupResult, expected: &ExpectedTrack) -> VerificationResult {
    VerificationResult {
        verdict: Verdict::Mismatch,
        score: confidence(result),
        detail: Some(format!(
            "{}; expected `{}` by {}",
            describe(result),
            expected.title,
            expected.artists.join(", ")
        )),
        identified: identified(result),
    }
}

/// Builds the result of a recording that may be the expected track, which
/// text cannot decide.
fn unsure_result(result: &LookupResult, reason: String) -> VerificationResult {
    VerificationResult {
        verdict: Verdict::Unknown,
        score: confidence(result),
        detail: Some(reason),
        identified: identified(result),
    }
}

/// Builds the result of a lookup without any usable recording.
fn unknown_result() -> VerificationResult {
    VerificationResult {
        verdict: Verdict::Unknown,
        score: 0.0,
        detail: Some("AcoustID knows no recording for this fingerprint".to_string()),
        identified: Vec::new(),
    }
}

/// Builds the result of a lookup whose recordings lack the metadata a text
/// comparison needs.
fn incomplete_result() -> VerificationResult {
    VerificationResult {
        verdict: Verdict::Unknown,
        score: 0.0,
        detail: Some("AcoustID returned recordings without title or artist metadata".to_string()),
        identified: Vec::new(),
    }
}

/// Returns a lookup result's confidence, clamped to the documented range.
fn confidence(result: &LookupResult) -> f32 {
    result.score.clamp(0.0, 1.0) as f32
}

/// Names the recording a mismatching result identified, for the log.
fn describe(result: &LookupResult) -> String {
    let Some(recording) = result.recordings.first() else {
        return "identified a different recording".to_string();
    };
    let id = recording.id.trim();
    match (recording.title.as_deref(), recording.artists.first()) {
        (Some(title), Some(artist)) => format!("identified `{title}` by {}", artist.name),
        (Some(title), None) => format!("identified `{title}`"),
        (None, Some(artist)) => format!("identified a recording by {}", artist.name),
        (None, None) if !id.is_empty() => format!("identified recording {id}"),
        (None, None) => "identified a different recording".to_string(),
    }
}

/// Collects a result's recording ids as `mb-recording` id pairs.
///
/// Duplicates are dropped case-insensitively, so one recording reported twice
/// appears once.
fn identified(result: &LookupResult) -> Vec<IdPair> {
    let mut pairs: Vec<IdPair> = Vec::new();
    for recording in &result.recordings {
        let value = recording.id.trim();
        if value.is_empty()
            || pairs
                .iter()
                .any(|pair| pair.value.eq_ignore_ascii_case(value))
        {
            continue;
        }
        pairs.push(IdPair {
            namespace: RECORDING_NAMESPACE.to_string(),
            value: value.to_string(),
        });
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustid::LookupResponse;

    /// Recording id the matching fixture reports.
    const MATCHED_ID: &str = "11111111-1111-4111-8111-111111111111";

    /// Recording id the mismatching fixture reports.
    const OTHER_ID: &str = "33333333-3333-4333-8333-333333333333";

    /// Recording id the alternate-recording fixture reports.
    const ALTERNATE_ID: &str = "55555555-5555-4555-8555-555555555555";

    /// Recording id the id-only fixture reports.
    const ID_ONLY_ID: &str = "77777777-7777-4777-8777-777777777777";

    fn expected(ids: &[(&str, &str)]) -> ExpectedTrack {
        ExpectedTrack {
            title: "Hello".to_string(),
            artists: vec!["Hearthsound".to_string()],
            album: Some("First Light".to_string()),
            duration_ms: Some(180_000),
            ids: ids
                .iter()
                .map(|(namespace, value)| IdPair {
                    namespace: (*namespace).to_string(),
                    value: (*value).to_string(),
                })
                .collect(),
        }
    }

    fn response(fixture: &str) -> LookupResponse {
        serde_json::from_str(fixture).unwrap()
    }

    #[test]
    fn matches_by_musicbrainz_recording_id() {
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/match.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
        assert_eq!(result.score, 0.95);
        assert_eq!(result.identified.len(), 1);
        assert_eq!(result.identified[0].namespace, RECORDING_NAMESPACE);
        assert_eq!(result.identified[0].value, MATCHED_ID);
    }

    #[test]
    fn matches_by_title_and_artist_without_an_expected_id() {
        let mut expected = expected(&[]);
        expected.title = "  h\u{e9}llo ".to_string();
        expected.artists = vec!["HEARTHSOUND".to_string()];

        let result = decide(
            &expected,
            &response(include_str!("fixtures/match.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
    }

    #[test]
    fn matches_a_recording_under_another_musicbrainz_id() {
        // The server resolved one recording of the song; AcoustID identifies a
        // different one with the same title and artist. The file is still the
        // track the server asked for, because MusicBrainz keeps several
        // recordings of one song.
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/alternate_recording.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
        assert_eq!(result.score, 0.88);
        assert_eq!(result.identified.len(), 1);
        assert_eq!(result.identified[0].value, ALTERNATE_ID);
    }

    #[test]
    fn matches_a_recording_by_id_without_metadata() {
        // A lookup that only returns recording ids still decides by id.
        let result = decide(
            &expected(&[("mb-recording", ID_ONLY_ID)]),
            &response(include_str!("fixtures/ids_only.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
        assert_eq!(result.identified.len(), 1);
        assert_eq!(result.identified[0].value, ID_ONLY_ID);
    }

    #[test]
    fn stays_unknown_when_ids_differ_and_metadata_is_missing() {
        // The id differs and the recording carries no title or artists, so a
        // text comparison cannot reject the file.
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/ids_only.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
        assert_eq!(result.score, 0.0);
        assert!(result.identified.is_empty());
        let detail = result.detail.unwrap_or_default();
        assert!(detail.contains("metadata"), "{detail}");
    }

    #[test]
    fn one_incomplete_recording_makes_the_verdict_unknown() {
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/mixed_metadata.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
    }

    #[test]
    fn text_match_accepts_the_expected_artist_among_the_credits() {
        let mut expected = expected(&[]);
        expected.artists = vec!["  GUEST VOICE ".to_string()];

        let result = decide(
            &expected,
            &response(include_str!("fixtures/alternate_recording.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
    }

    #[test]
    fn a_different_artist_does_not_match() {
        let mut expected = expected(&[]);
        expected.artists = vec!["Somebody Else".to_string()];

        let result = decide(
            &expected,
            &response(include_str!("fixtures/alternate_recording.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Mismatch);
    }

    #[test]
    fn reports_a_mismatch_with_the_best_score() {
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/mismatch.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Mismatch);
        assert_eq!(result.score, 0.72);
        assert_eq!(result.identified.len(), 1);
        assert_eq!(result.identified[0].value, OTHER_ID);
        let detail = result.detail.unwrap_or_default();
        assert!(detail.contains("Goodbye"), "{detail}");
        assert!(detail.contains("Other Band"), "{detail}");
    }

    #[test]
    fn ignores_results_below_the_confidence_floor() {
        let result = decide(
            &expected(&[]),
            &response(include_str!("fixtures/low_score.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
        assert_eq!(result.score, 0.0);
        assert!(result.identified.is_empty());
    }

    #[test]
    fn ignores_results_without_recordings() {
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/no_recordings.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
    }

    #[test]
    fn answers_unknown_without_results() {
        let result = decide(
            &expected(&[("mb-recording", MATCHED_ID)]),
            &response(include_str!("fixtures/empty.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
        assert_eq!(result.score, 0.0);
        assert!(result.detail.is_some());
        assert!(result.identified.is_empty());
    }

    #[test]
    fn an_expected_track_without_artists_stays_unknown() {
        // Without an artist the title alone cannot accept the file, and it is
        // the same title, so nothing says the file is wrong either.
        let mut expected = expected(&[]);
        expected.artists.clear();

        let result = decide(
            &expected,
            &response(include_str!("fixtures/match.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
    }

    /// Builds a lookup response with one recording.
    fn lookup(title: &str, artists: &[&str]) -> LookupResponse {
        let artists: Vec<serde_json::Value> = artists
            .iter()
            .map(|name| serde_json::json!({ "id": OTHER_ID, "name": name }))
            .collect();
        let body = serde_json::json!({
            "status": "ok",
            "results": [{
                "id": "cluster",
                "score": 0.93,
                "recordings": [{ "id": OTHER_ID, "title": title, "artists": artists }]
            }]
        });
        serde_json::from_value(body).unwrap()
    }

    /// Builds an expected track without ids.
    fn wanted(title: &str, artists: &[&str]) -> ExpectedTrack {
        ExpectedTrack {
            title: title.to_string(),
            artists: artists.iter().map(|name| (*name).to_string()).collect(),
            album: None,
            duration_ms: None,
            ids: Vec::new(),
        }
    }

    #[test]
    fn accepts_catalog_titles_with_remaster_and_credit_qualifiers() {
        // Titles from the catalog against the MusicBrainz titles AcoustID
        // identified for the same files.
        let cases = [
            (
                "Blitzkrieg Bop (2016 Remaster)",
                "Blitzkrieg Bop",
                "Ramones",
            ),
            ("Commando  (1999 Remaster)", "Commando", "Ramones"),
            (
                "Do You Remember Rock 'n' Roll Radio? (2002 Remaster)",
                "Do You Remember Rock \u{2019}n\u{2019} Roll Radio?",
                "Ramones",
            ),
            (
                "Here Comes the Sun - Remastered 2009",
                "Here Comes the Sun",
                "The Beatles",
            ),
            ("Shape of You (feat. Stormzy)", "Shape of You", "Ed Sheeran"),
        ];
        for (catalog, musicbrainz, artist) in cases {
            let result = decide(
                &wanted(catalog, &[artist]),
                &lookup(musicbrainz, &[artist]),
                0.5,
            );
            assert_eq!(result.verdict, Verdict::Match, "{catalog}");
        }
    }

    #[test]
    fn another_version_of_the_song_is_not_rejected() {
        let result = decide(
            &wanted("Halo (Live)", &["Beyonc\u{e9}"]),
            &lookup("Halo", &["Beyonc\u{e9}"]),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
        let detail = result.detail.unwrap_or_default();
        assert!(detail.contains("another version"), "{detail}");
    }

    #[test]
    fn another_script_is_not_rejected() {
        let result = decide(
            &wanted("Sakura", &["Ikimonogakari"]),
            &lookup(
                "\u{3055}\u{304f}\u{3089}",
                &["\u{3044}\u{304d}\u{3082}\u{306e}\u{304c}\u{304b}\u{308a}"],
            ),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
    }

    #[test]
    fn a_different_song_by_the_same_artist_is_rejected_with_both_names() {
        let result = decide(
            &wanted("Blitzkrieg Bop", &["Ramones"]),
            &lookup("Judy Is a Punk", &["Ramones"]),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Mismatch);
        let detail = result.detail.unwrap_or_default();
        assert!(detail.contains("Judy Is a Punk"), "{detail}");
        assert!(
            detail.contains("expected `Blitzkrieg Bop` by Ramones"),
            "{detail}"
        );
    }

    #[test]
    fn expected_recording_id_reads_only_that_namespace() {
        let track = expected(&[("isrc", "USQX91300105"), ("mb-recording", " abc ")]);
        assert_eq!(expected_recording_id(&track), Some("abc"));

        let track = expected(&[("isrc", "USQX91300105"), ("mb-recording", "  ")]);
        assert_eq!(expected_recording_id(&track), None);
    }

    #[test]
    fn a_non_finite_floor_falls_back_to_the_default() {
        let result = decide(
            &expected(&[]),
            &response(include_str!("fixtures/low_score.json")),
            f64::NAN,
        );

        assert_eq!(result.verdict, Verdict::Unknown);
    }

    #[test]
    fn identifies_each_recording_once() {
        let result = decide(
            &expected(&[]),
            &response(include_str!("fixtures/duplicate_recordings.json")),
            0.5,
        );

        assert_eq!(result.verdict, Verdict::Match);
        assert_eq!(result.identified.len(), 1);
        assert_eq!(result.identified[0].value, MATCHED_ID);
    }
}
