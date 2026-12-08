//! Model-free, multilingual detection of a session that keeps sending the same
//! reply. Text is normalized (Unicode NFKC, lowercase, punctuation, symbols,
//! markdown and whitespace removed) and compared as character 5-gram
//! shingles with Jaccard similarity. No word lists, no language model: the
//! same rule holds for any script. See docs/repetition-guard.md.
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

/// Shingle width in characters.
pub(crate) const SHINGLE: usize = 5;
/// A reply shorter than this after normalization is a trivial acknowledgment
/// and never counts as a repetition by itself.
pub(crate) const MIN_CHARS: usize = 8;

/// Lowercase NFKC letters and digits only: punctuation, symbols (markdown
/// markers, emoji) and whitespace carry no meaning for repetition.
pub(crate) fn normalize(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// The set of character shingles of a normalized text. A text shorter than
/// one shingle is its own single shingle.
pub(crate) fn shingles(normalized: &str) -> HashSet<String> {
    let chars: Vec<char> = normalized.chars().collect();
    if chars.is_empty() {
        return HashSet::new();
    }
    if chars.len() <= SHINGLE {
        return HashSet::from([normalized.to_owned()]);
    }
    chars
        .windows(SHINGLE)
        .map(|w| w.iter().collect::<String>())
        .collect()
}

/// Jaccard similarity of two normalized texts, in [0, 1].
pub(crate) fn similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let (x, y) = (shingles(a), shingles(b));
    let union = x.union(&y).count();
    if union == 0 {
        return 0.0;
    }
    x.intersection(&y).count() as f64 / union as f64
}

/// Detection thresholds; see `interaction.repetition_guard` in the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Policy {
    /// Near-identical replies in a row, with no human input between them.
    pub consecutive: usize,
    /// Near-identical replies in a row even while the human keeps writing.
    pub consecutive_with_human: usize,
    /// Similarity at or above which two replies are the same reply.
    pub threshold: f64,
    /// More than this many replies within `rate_window_seconds` ...
    pub rate_replies: usize,
    pub rate_window_seconds: i64,
    /// ... with no human input and every pair at least this similar.
    pub rate_threshold: f64,
    /// How many earlier replies a new one is compared with.
    pub history: usize,
    /// Velocity: more than this many automatic continuations in a row ...
    pub velocity_continuations: usize,
    /// ... each arriving less than this long after the previous reply, with
    /// no human message between them. No similarity needed.
    pub velocity_seconds: i64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            consecutive: 3,
            consecutive_with_human: 5,
            threshold: 0.85,
            rate_replies: 6,
            rate_window_seconds: 600,
            rate_threshold: 0.7,
            history: 8,
            velocity_continuations: 5,
            velocity_seconds: 20,
        }
    }
}

/// One retained outgoing reply of a topic, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reply {
    pub normalized: String,
    pub at: i64,
    /// The topic's newest human original when the reply was observed.
    pub human_mark: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    Consecutive,
    ConsecutiveWithHuman,
    Rate,
    Velocity,
}

impl Rule {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Rule::Consecutive => "consecutive",
            Rule::ConsecutiveWithHuman => "consecutive_with_human",
            Rule::Rate => "rate",
            Rule::Velocity => "velocity",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    pub rule: Rule,
    /// Replies that make up the repetition, including the newest.
    pub replies: usize,
    /// Lowest similarity among the compared pairs.
    pub similarity: f64,
}

/// Highest similarity of `text` to any of `earlier`.
pub(crate) fn near(text: &str, earlier: &[&Reply]) -> f64 {
    earlier
        .iter()
        .map(|r| similarity(text, &r.normalized))
        .fold(0.0, f64::max)
}

/// Whether `replies` (oldest first, the newest last) show a looping session.
/// A reply "repeats" when it is at least `threshold` similar to one of the
/// `history` replies before it, so a session alternating between two
/// near-identical answers loops too.
pub(crate) fn evaluate(replies: &[Reply], policy: &Policy) -> Option<Verdict> {
    let newest = replies.last()?;
    // Velocity: a model relaunched this fast, again and again, with nobody
    // writing, is almost surely looping, whatever it says.
    if policy.velocity_continuations > 0 {
        let fast = replies
            .windows(2)
            .rev()
            .take_while(|pair| {
                pair[1].human_mark == pair[0].human_mark
                    && pair[1].at - pair[0].at < policy.velocity_seconds
            })
            .count();
        if fast > policy.velocity_continuations {
            return Some(Verdict {
                rule: Rule::Velocity,
                replies: fast + 1,
                similarity: 0.0,
            });
        }
    }
    if newest.normalized.chars().count() < MIN_CHARS {
        return None;
    }
    let repeat = |index: usize| -> f64 {
        let start = index.saturating_sub(policy.history);
        let earlier: Vec<&Reply> = replies[start..index].iter().collect();
        near(&replies[index].normalized, &earlier)
    };
    // Run of trailing replies that each repeat an earlier one. A run of n
    // repeats spans n + 1 replies (the first one repeated).
    let mut run_quiet = 1usize;
    let mut run_any = 1usize;
    let mut low_quiet: f64 = 1.0;
    let mut low_any: f64 = 1.0;
    let mut quiet = true;
    for index in (1..replies.len()).rev() {
        let score = repeat(index);
        if score < policy.threshold || replies[index].normalized.chars().count() < MIN_CHARS {
            break;
        }
        run_any += 1;
        low_any = low_any.min(score);
        quiet = quiet && replies[index].human_mark == replies[index - 1].human_mark;
        if quiet {
            run_quiet += 1;
            low_quiet = low_quiet.min(score);
        }
    }
    if policy.consecutive > 1 && run_quiet >= policy.consecutive {
        return Some(Verdict {
            rule: Rule::Consecutive,
            replies: run_quiet,
            similarity: low_quiet,
        });
    }
    if policy.consecutive_with_human > 1 && run_any >= policy.consecutive_with_human {
        return Some(Verdict {
            rule: Rule::ConsecutiveWithHuman,
            replies: run_any,
            similarity: low_any,
        });
    }
    // Rate: many replies in a short window with no human input, all alike.
    let recent: Vec<&Reply> = replies
        .iter()
        .filter(|r| {
            newest.at - r.at <= policy.rate_window_seconds && r.human_mark == newest.human_mark
        })
        .collect();
    if policy.rate_replies > 0 && recent.len() > policy.rate_replies {
        let mut low: f64 = 1.0;
        for (i, a) in recent.iter().enumerate() {
            for b in &recent[i + 1..] {
                low = low.min(similarity(&a.normalized, &b.normalized));
                if low < policy.rate_threshold {
                    return None;
                }
            }
        }
        return Some(Verdict {
            rule: Rule::Rate,
            replies: recent.len(),
            similarity: low,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet(texts: &[&str]) -> Vec<Reply> {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| Reply {
                normalized: normalize(t),
                at: i as i64 * 4,
                human_mark: 1,
            })
            .collect()
    }

    #[test]
    fn normalization_ignores_case_punctuation_markdown_width_and_space() {
        assert_eq!(
            normalize("**Sigo esperando** tu mensaje…"),
            "sigoesperandotumensaje"
        );
        assert_eq!(normalize("ＡＢＣ　１２３!"), "abc123");
        assert_eq!(normalize("Ｓｉｇｏ"), normalize("sigo"));
        assert_eq!(normalize("— 👀 —"), "");
        assert_eq!(normalize("Ça va?"), "ça va?".replace([' ', '?'], ""));
    }

    #[test]
    fn similarity_is_one_for_equal_and_low_for_unrelated_text() {
        let a = normalize("Sigo esperando tu mensaje.");
        assert_eq!(similarity(&a, &a), 1.0);
        assert!(similarity(&a, &normalize("SIGO ESPERANDO TU MENSAJE!!")) >= 0.99);
        assert!(similarity(&a, &normalize("Ya publiqué la versión nueva del Gateway.")) < 0.2);
        assert_eq!(similarity("", &a), 0.0);
    }

    #[test]
    fn spanish_loop_trips_on_the_third_identical_reply() {
        let p = Policy::default();
        let mut replies = quiet(&["Sigo esperando tu mensaje.", "Sigo esperando tu mensaje."]);
        assert!(evaluate(&replies, &p).is_none());
        replies.extend(quiet(&["Sigo esperando tu mensaje…"]));
        let verdict = evaluate(&replies, &p).unwrap();
        assert_eq!(verdict.rule, Rule::Consecutive);
        assert_eq!(verdict.replies, 3);
    }

    #[test]
    fn english_near_duplicates_trip_and_distinct_progress_does_not() {
        let p = Policy::default();
        let looping = quiet(&[
            "Still waiting for your message; nothing is running.",
            "Still waiting for your message - nothing is running.",
            "Still waiting for your message. Nothing is running!",
        ]);
        assert!(evaluate(&looping, &p).is_some());
        let progress = quiet(&[
            "Built the release and started the canary.",
            "The canary passed; watching the deploy for ten minutes.",
            "Deploy verified: the new release is serving.",
        ]);
        assert!(evaluate(&progress, &p).is_none());
    }

    #[test]
    fn non_latin_scripts_are_compared_the_same_way() {
        let p = Policy::default();
        let japanese = quiet(&[
            "あなたのメッセージを待っています。",
            "あなたのメッセージを待っています！",
            "あなたの メッセージを 待っています",
        ]);
        assert!(evaluate(&japanese, &p).is_some());
        let russian = quiet(&[
            "Жду вашего сообщения.",
            "Жду вашего сообщения!",
            "жду вашего сообщения",
        ]);
        assert!(evaluate(&russian, &p).is_some());
        let varied = quiet(&[
            "Собираю релиз.",
            "Канарейка прошла успешно.",
            "Новый релиз работает.",
        ]);
        assert!(evaluate(&varied, &p).is_none());
    }

    #[test]
    fn alternating_templates_still_loop() {
        // #Refactor 2026-12-08 alternated two or three wordings every four seconds.
        let a =
            "Sin novedades: no me escribiste y no hay nada corriendo. El objetivo sigue abierto.";
        let b = "Todavía no me escribiste y no hay nada corriendo. Lo que falta del objetivo depende de vos.";
        let p = Policy::default();
        assert!(evaluate(&quiet(&[a, b, a, b, a]), &p).is_some());
    }

    #[test]
    fn human_input_between_replies_needs_a_longer_run() {
        let p = Policy::default();
        let mut replies = quiet(&[
            "Listo, quedó guardado el cambio.",
            "Listo, quedó guardado el cambio.",
            "Listo, quedó guardado el cambio.",
        ]);
        for (i, r) in replies.iter_mut().enumerate() {
            r.human_mark = i as i64; // the human wrote before each reply
        }
        assert!(
            evaluate(&replies, &p).is_none(),
            "Three answers to three messages are not a loop yet"
        );
        for i in 3..5 {
            let mut r = replies[0].clone();
            r.human_mark = i;
            replies.push(r);
        }
        assert_eq!(
            evaluate(&replies, &p).unwrap().rule,
            Rule::ConsecutiveWithHuman
        );
    }

    #[test]
    fn velocity_trips_on_fast_automatic_continuations_whatever_they_say() {
        // Topic 76, 2026-12-08 06:32: varied wording, a few seconds apart.
        let p = Policy {
            consecutive: 0,
            consecutive_with_human: 0,
            rate_replies: 0,
            ..Policy::default()
        };
        let texts = [
            "Terminó la medición del reinicio.",
            "Nicolás interrumpió una herramienta.",
            "Sigo detenido porque Nicolás interrumpió.",
            "Sigo detenido, esperando instrucciones.",
            "Estoy en pausa hasta que me escribas.",
            "Nada nuevo por ahora.",
            "Esperando.",
        ];
        let fast = |gap: i64, marks: &dyn Fn(usize) -> i64| -> Vec<Reply> {
            texts
                .iter()
                .enumerate()
                .map(|(i, t)| Reply {
                    normalized: normalize(t),
                    at: i as i64 * gap,
                    human_mark: marks(i),
                })
                .collect()
        };
        assert_eq!(evaluate(&fast(4, &|_| 1), &p).unwrap().rule, Rule::Velocity);
        assert!(
            evaluate(&fast(4, &|_| 1)[..6], &p).is_none(),
            "Five continuations are allowed"
        );
        assert!(
            evaluate(&fast(30, &|_| 1), &p).is_none(),
            "Slow work is not a loop"
        );
        assert!(
            evaluate(&fast(4, &|i| i as i64), &p).is_none(),
            "A human writing each time is not automatic"
        );
    }

    #[test]
    fn trivial_acknowledgments_never_trip() {
        let p = Policy {
            velocity_continuations: 0,
            ..Policy::default()
        };
        assert!(
            evaluate(
                &quiet(&["OK", "OK", "OK", "OK", "OK", "OK", "OK", "OK"]),
                &p
            )
            .is_none()
        );
    }

    #[test]
    fn rate_rule_catches_many_similar_replies_below_the_consecutive_threshold() {
        let p = Policy {
            consecutive: 0,
            consecutive_with_human: 0,
            velocity_continuations: 0,
            ..Policy::default()
        };
        let base = "Sigo esperando tu mensaje y no hay nada corriendo; el objetivo sigue abierto";
        let texts: Vec<String> = (0..7).map(|i| format!("{base} (vuelta {i})")).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let verdict = evaluate(&quiet(&refs), &p).unwrap();
        assert_eq!(verdict.rule, Rule::Rate);
        assert_eq!(verdict.replies, 7);
        // Six replies are not more than six.
        assert!(evaluate(&quiet(&refs[..6]), &p).is_none());
        // A human message resets the window.
        let mut replies = quiet(&refs);
        replies.last_mut().unwrap().human_mark = 2;
        assert!(evaluate(&replies, &p).is_none());
    }
}
