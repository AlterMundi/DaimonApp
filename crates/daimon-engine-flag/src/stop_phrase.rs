//! A paired human's typed stop order ("pará", "stop", "basta", "frená").
//!
//! Gateway recognizes the order at ingress, before admission, for every
//! harness: a stop order written in a topic with a running native turn is the
//! same scoped interruption as `/interrupt` in that topic. It is consumed as a
//! control and never replayed as a prompt. A topic without a running turn
//! receives the text as an ordinary message. The order never reaches another
//! topic and never starts a global Stop.
//!
//! The phrases are data (`typed_lexicon.json`, which a console of the old engine
//! reads too); this module takes its "stop" entries and is language-neutral. A message is a stop order when, after fillers and a
//! separated vocative (a name), it is:
//!
//! - exactly one stop phrase ("pará", "Oliva, pará!", "frená por favor");
//! - only stop phrases, each in its own clause ("para. pará ! PARÁ !");
//! - a longer message whose closing clause is exactly one stop phrase, shouted
//!   or exclaimed ("probemos si anda: PARA!!!").
//!
//! Questions never are, and negated or prepositional uses ("no pares", "para
//! mañana", "don't stop") stay ordinary messages.
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const LEXICON: &str = include_str!("typed_lexicon.json");
const MAX_STOP_WORDS: usize = 4;
const MAX_STOP_CLAUSES: usize = 6;
const QUESTION_MARKS: [char; 3] = ['?', '¿', '？'];

fn separator(c: char) -> bool {
    matches!(
        c,
        ',' | '!' | '¡' | '.' | ';' | ':' | '…' | '\n' | '-' | '、' | '。' | '！' | '，'
    )
}

/// Clause boundaries that keep an exclamation with the clause it emphasizes.
fn tail_separator(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | ';' | ':' | '…' | '\n' | '-' | '、' | '。' | '，'
    )
}

/// Scripts written without spaces between words (Han, kana, Hangul).
fn unspaced(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xF900..=0xFAFF | 0xAC00..=0xD7AF | 0x20000..=0x2FA1F)
}

/// Lowercase and drop accents of Latin letters (other scripts keep theirs).
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Full-width ASCII forms, as Unicode compatibility folding does.
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        for lower in c.to_lowercase() {
            out.push(match lower {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => 'a',
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ę' => 'e',
                'í' | 'ì' | 'î' | 'ï' | 'ī' => 'i',
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ō' => 'o',
                'ú' | 'ù' | 'û' | 'ü' | 'ū' => 'u',
                'ñ' => 'n',
                'ç' => 'c',
                'ý' | 'ÿ' => 'y',
                other => other,
            });
        }
    }
    out.replace('ß', "ss")
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Default, serde::Deserialize)]
struct Languages {
    languages: HashMap<String, HashMap<String, Vec<String>>>,
}

struct Lexicon {
    stop: HashSet<String>,
    filler: HashSet<String>,
    question: HashSet<String>,
    words: HashSet<String>,
}

fn lexicon() -> &'static Lexicon {
    static CELL: OnceLock<Lexicon> = OnceLock::new();
    CELL.get_or_init(|| {
        // It is compiled in, and the tests below fail where it is not read.
        let data: Languages = serde_json::from_str(LEXICON).unwrap_or_default();
        let mut sets: HashMap<String, HashSet<String>> = HashMap::new();
        for (category, phrases) in data.languages.into_values().flatten() {
            let phrases = phrases.iter().map(|phrase| tokens(&fold(phrase)).join(" "));
            sets.entry(category).or_default().extend(phrases);
        }
        let words = sets
            .values()
            .flatten()
            .flat_map(|phrase| phrase.split(' ').map(str::to_owned))
            .collect();
        let mut take = |name: &str| sets.remove(name).unwrap_or_default();
        Lexicon {
            stop: take("stop"),
            filler: take("filler"),
            question: take("question"),
            words,
        }
    })
}

fn strip_phrases(mut words: Vec<String>, phrases: &HashSet<String>) -> Vec<String> {
    let mut sorted: Vec<&String> = phrases.iter().collect();
    sorted.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    for phrase in sorted {
        if phrase.chars().any(unspaced) {
            for word in &mut words {
                if word.len() > phrase.len() {
                    *word = word.replace(phrase.as_str(), "");
                }
            }
            continue;
        }
        let parts: Vec<&str> = phrase.split(' ').collect();
        let mut index = 0;
        while index + parts.len() <= words.len() {
            if words[index..index + parts.len()]
                .iter()
                .zip(&parts)
                .all(|(w, p)| w == p)
            {
                words.drain(index..index + parts.len());
            } else {
                index += 1;
            }
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn is_question(text: &str, lex: &Lexicon) -> bool {
    let folded = fold(text);
    if folded.contains(QUESTION_MARKS) {
        return true;
    }
    let words = tokens(&folded);
    lex.question.iter().any(|phrase| {
        if phrase.chars().any(unspaced) {
            folded.trim_end().ends_with(phrase.as_str())
        } else {
            let parts: Vec<&str> = phrase.split(' ').collect();
            words.len() >= parts.len() && words.iter().zip(&parts).all(|(w, p)| w == p)
        }
    })
}

fn is_stop(words: &[String], lex: &Lexicon) -> bool {
    if words.is_empty() || words.len() > MAX_STOP_WORDS {
        return false;
    }
    let phrase = words.join(" ");
    lex.stop.contains(&phrase)
        || lex.stop.iter().any(|stop| {
            stop.chars().any(unspaced) && stop.replace(' ', "") == phrase.replace(' ', "")
        })
}

/// Clauses of a folded message, without a separated vocative such as a name.
fn clauses(text: &str, lex: &Lexicon) -> Vec<Vec<String>> {
    let all: Vec<Vec<String>> = fold(text)
        .split(separator)
        .map(tokens)
        .filter(|clause| !clause.is_empty())
        .collect();
    let vocative = |clause: &Vec<String>| {
        all.len() > 1
            && clause.len() == 1
            && !lex.words.contains(&clause[0])
            && !clause[0].chars().any(unspaced)
    };
    let kept: Vec<Vec<String>> = all.iter().filter(|c| !vocative(c)).cloned().collect();
    if kept.is_empty() { all } else { kept }
}

fn emphasized_tail_stop(text: &str, lex: &Lexicon) -> bool {
    let parts: Vec<&str> = text
        .split(tail_separator)
        .map(str::trim)
        .filter(|clause| !tokens(&fold(clause)).is_empty())
        .collect();
    let Some(tail) = parts.last().filter(|_| parts.len() >= 2) else {
        return false;
    };
    if tail.contains(QUESTION_MARKS) {
        return false;
    }
    let cased: Vec<char> = tail
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase())
        .collect();
    let shouted = cased.len() >= 3
        && cased.iter().filter(|c| c.is_uppercase()).count() * 10 >= cased.len() * 7;
    if !(shouted || tail.ends_with(['!', '！'])) {
        return false;
    }
    is_stop(&strip_phrases(tokens(&fold(tail)), &lex.filler), lex)
}

/// Whether one typed human message is a stop order.
#[must_use]
pub fn is_stop_order(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.starts_with('/') || text.chars().count() > 300 {
        return false;
    }
    let lex = lexicon();
    if is_question(text, lex) {
        return false;
    }
    let kept = clauses(text, lex);
    let whole: Vec<String> = kept.iter().flatten().cloned().collect();
    let core = strip_phrases(whole.clone(), &lex.filler);
    if is_stop(&whole, lex) || is_stop(&core, lex) {
        return true;
    }
    // Repeated orders, each in its own clause: "para. pará ! PARÁ !".
    if kept.len() >= 2
        && kept.len() <= MAX_STOP_CLAUSES
        && kept.iter().all(|clause| {
            is_stop(clause, lex) || is_stop(&strip_phrases(clause.clone(), &lex.filler), lex)
        })
    {
        return true;
    }
    emphasized_tail_stop(text, lex)
}

#[cfg(test)]
mod tests {
    use super::is_stop_order;

    // The typed stop cases of the other reader of the lexicon, and the proof that
    // it is read here.
    const STOP: &[&str] = &[
        "pará",
        "PARÁ!",
        "para ya",
        "Para!",
        "pará todo",
        "Oliva, pará!",
        "detenete",
        "basta!",
        "basta ya",
        "cortá eso",
        "cancelá",
        "frená por favor",
        "no sigas",
        "stop",
        "STOP!!!",
        "please stop",
        "stop it now",
        "halt",
        "abort",
        "ok, stop",
        "enough!",
        "pare!",
        "chega!",
        "pare tudo",
        "para já",
        "arrête !",
        "arrête tout",
        "ça suffit",
        "hör auf!",
        "stopp",
        "Hör bitte auf",
        "schluss jetzt",
        "fermati",
        "basta così",
        "ferma tutto",
        "стоп",
        "остановись!",
        "хватит уже",
        "стой, пожалуйста",
        "やめて",
        "止めてください",
        "ストップ！",
        "停",
        "停下来！",
        "别做了",
        "够了吧",
        // Closing clause, exclaimed or shouted.
        "sigo sin ver respuestas desde hace un rato.  probemos si esto anda:  PARA!!!",
        "te estás yendo por las ramas, pará!",
        "this is going nowhere. STOP",
        // Observed on ITACA and missed before (2026-12-05).
        "para. pará ! PARÁ !",
        "! Frena",
        "frená",
        "Frená!",
        "basta",
        "stop, stop",
        "no veo respuestas tuyas pero te veo working hace 12m.  probemos si esto anda:  PARA!!!",
    ];

    const NOT_STOP: &[&str] = &[
        "no pares",
        "¿por qué paraste?",
        "por qué paraste",
        "para mañana",
        "para qué sirve esto",
        "es para vos",
        "seguí con el informe",
        "para Juan",
        "no, seguí",
        "don't stop",
        "do not stop",
        "why did you stop?",
        "can you stop the build after the tests?",
        "keep going",
        "stop the build after the tests finish",
        "the stop button does not work",
        "bus stop",
        "não pare",
        "ne t'arrête pas",
        "hör nicht auf",
        "non fermarti",
        "не останавливайся",
        "止めないで",
        "不要停",
        "停车场在哪里",
        "",
        "revisá el log, para mañana!",
        "hacelo así, para",
        "this is the plan: stop the build after the tests!",
        "seguí con eso, no pares!",
        "hay un problema: por qué paraste?",
        "esperá",
        "momento",
        "wait",
        "para para",
        "/stop",
        "/stop all",
        "/interrupt",
        "tenemos que frenar las sesiones activas",
        "Estaban todos frenados.",
        "Ni hagas vos un stop",
        "qué es el Coordinated Stop?",
        "para. para mañana",
        "Instala para todos los cuerpos",
    ];

    #[test]
    fn typed_stop_orders_are_recognized_in_every_lexicon_language() {
        for text in STOP {
            assert!(is_stop_order(text), "{text}");
        }
    }

    #[test]
    fn ordinary_messages_commands_and_questions_are_not_stop_orders() {
        for text in NOT_STOP {
            assert!(!is_stop_order(text), "{text}");
        }
    }
}
