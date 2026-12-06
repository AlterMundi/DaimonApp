"""Model-free, language-neutral steer intent for a paired human's correction.

Classifies a message as "stop", "urgent" or "normal". The logic is generic;
every language lives in the data file steer_lexicon.json (stop, voice_stop,
urgent, negation, question and filler phrases), so a language or phrase is
added without code changes. Language-neutral signals complete it:

- a stop order is a short message whose core, after fillers and a separated
  vocative (a name), is exactly one stop phrase; questions never are;
- a longer message is a stop order only when its closing clause is exactly
  one stop phrase and is shouted or exclaimed ("probemos si anda: PARA!!!");
- voice in "reactive" mode also accepts the voice_stop phrases and a short
  utterance made only of one repeated token ("x, x, x") in any language;
- "!!" or a leading "!", a high uppercase ratio among cased letters (scripts
  without case skip it), a repeated short token, or an urgent phrase anywhere
  raise urgency only.

Matching is case- and accent-insensitive on whole words, or on substrings for
scripts written without spaces. Only labels leave this module: never the text.
"""
import json
from pathlib import Path
import re
import unicodedata

LEXICON_PATH = Path(__file__).with_name("steer_lexicon.json")
MAX_STOP_WORDS = 4
SHORT_TOKEN = 12
SEPARATORS = r"[,!¡.;:…\n\-、。！，]"
QUESTION_MARKS = ("?", "¿", "？")


def fold(text):
    """Casefold and drop accents of Latin letters (kana and other marks stay)."""
    out = []
    for char in unicodedata.normalize("NFKD", text):
        if unicodedata.combining(char) and out and out[-1].isascii():
            continue
        out.append(char)
    return unicodedata.normalize("NFC", "".join(out)).casefold()


def unspaced(char):
    """Scripts written without spaces between words (Han, kana, Hangul)."""
    code = ord(char)
    return (0x3040 <= code <= 0x30FF or 0x3400 <= code <= 0x9FFF or 0xF900 <= code <= 0xFAFF
            or 0xAC00 <= code <= 0xD7AF or 0x20000 <= code <= 0x2FA1F)


def tokens(text):
    return re.findall(r"[^\W_]+", text)


class Lexicon:
    def __init__(self, data):
        self.sets = {}
        for entries in data["languages"].values():
            for category, phrases in entries.items():
                bucket = self.sets.setdefault(category, set())
                bucket.update(" ".join(tokens(fold(phrase))) for phrase in phrases)
        self.words = set().union(*(phrase.split() for bucket in self.sets.values() for phrase in bucket))

    def get(self, category):
        return self.sets.get(category, set())


_LEXICON = None


def lexicon():
    global _LEXICON
    if _LEXICON is None:
        _LEXICON = Lexicon(json.loads(LEXICON_PATH.read_text(encoding="utf-8")))
    return _LEXICON


def _contains(words, phrase):
    """Whole-word phrase in a token list, or a substring for unspaced scripts."""
    if any(unspaced(char) for char in phrase):
        return phrase.replace(" ", "") in "".join(words)
    parts = phrase.split()
    return any(words[index:index + len(parts)] == parts for index in range(len(words) - len(parts) + 1))


def _strip_phrases(words, phrases):
    """Remove whole-word phrases, and unspaced phrases inside unspaced tokens."""
    for phrase in sorted(phrases, key=len, reverse=True):
        parts = phrase.split()
        if any(unspaced(char) for char in phrase):
            words = [word.replace(phrase, "") if len(word) > len(phrase) else word for word in words]
            continue
        index = 0
        while index <= len(words) - len(parts):
            if words[index:index + len(parts)] == parts:
                del words[index:index + len(parts)]
            else:
                index += 1
    return [word for word in words if word]


def core(text, lex):
    """Core words of a message: fillers and a separated vocative removed."""
    clauses = [tokens(clause) for clause in re.split(SEPARATORS, fold(text))]
    clauses = [clause for clause in clauses if clause]
    def vocative(clause):
        # "Oliva, pará!": a name addressed, not part of the order.
        return (len(clauses) > 1 and len(clause) == 1 and clause[0] not in lex.words
                and not any(unspaced(char) for char in clause[0]))
    kept = [clause for clause in clauses if not vocative(clause)] or clauses
    words = [word for clause in kept for word in clause]
    return words, _strip_phrases(list(words), lex.get("filler"))


def is_question(text, lex):
    folded = fold(text)
    if any(mark in folded for mark in QUESTION_MARKS):
        return True
    words = tokens(folded)
    return any(_contains(words[:len(phrase.split())], phrase) if not any(unspaced(c) for c in phrase)
               else folded.rstrip().endswith(phrase) for phrase in lex.get("question"))


def fast_signals(text):
    """Language-neutral urgency: (urgent, reason label)."""
    stripped = text.strip()
    if "!!" in stripped or "！！" in stripped or stripped.startswith(("!", "！")):
        return True, "exclamation"
    cased = [char for char in stripped if char.isupper() or char.islower()]
    if len(cased) >= 4 and sum(char.isupper() for char in cased) / len(cased) >= 0.7:
        return True, "uppercase"
    words = tokens(fold(stripped))
    if 2 <= len(words) <= 6:
        top = max(words.count(word) for word in words if len(word) <= SHORT_TOKEN) if any(
            len(word) <= SHORT_TOKEN for word in words) else 0
        if top >= 2 and top * 2 >= len(words):
            return True, "repeated_token"
    return False, "no_signal"


# Clause boundaries that keep an exclamation with the clause it emphasizes.
TAIL_SEPARATORS = r"[,.;:…\n\-、。，]"


def emphasized_tail_stop(text, lex):
    """A closing clause that is only a stop phrase, exclaimed or in capitals."""
    clauses = [clause.strip() for clause in re.split(TAIL_SEPARATORS, text) if tokens(fold(clause))]
    if len(clauses) < 2 or any(mark in clauses[-1] for mark in QUESTION_MARKS):
        return False
    tail = clauses[-1]
    cased = [char for char in tail if char.isupper() or char.islower()]
    shouted = len(cased) >= 3 and sum(char.isupper() for char in cased) / len(cased) >= 0.7
    if not (shouted or tail.endswith(("!", "！"))):
        return False
    words = _strip_phrases(tokens(fold(tail)), lex.get("filler"))
    return bool(words) and len(words) <= MAX_STOP_WORDS and " ".join(words) in lex.get("stop")


def classify(text, kind="text", reactive=False):
    """("stop" | "urgent" | "normal", reason label) for one human correction."""
    if not isinstance(text, str) or not text.strip():
        return "normal", "no_signal"
    lex = lexicon()
    question = is_question(text, lex)
    whole, words = core(text, lex)
    if not question and words and len(words) <= MAX_STOP_WORDS:
        stops = lex.get("stop") | (lex.get("voice_stop") if reactive else set())
        unspaced_stops = {stop.replace(" ", "") for stop in stops if any(unspaced(c) for c in stop)}
        for candidate in (whole, words):
            phrase = " ".join(candidate)
            if phrase in stops or phrase.replace(" ", "") in unspaced_stops:
                return "stop", "stop_phrase"
        if reactive and kind == "voice" and words[0] not in lex.get("negation"):
            if len(words) >= 2 and len(set(words)) == 1 and len(words[0]) <= SHORT_TOKEN:
                return "stop", "repeated_token"
            # Scripts without spaces repeat inside one token ("停停停").
            if len(words) == 1 and unspaced(words[0][0]) and re.fullmatch(r"(.{1,4}?)\1+", words[0]):
                return "stop", "repeated_token"
    if emphasized_tail_stop(text, lex):
        return "stop", "stop_phrase"
    urgent, signal = fast_signals(text)
    if urgent:
        return "urgent", signal
    folded_words = tokens(fold(text))
    if any(_contains(folded_words, phrase) for phrase in lex.get("urgent")):
        return "urgent", "urgency_phrase"
    return "normal", "no_signal"
