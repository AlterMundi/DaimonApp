#!/usr/bin/env python3
"""Model-free multilingual steer intent over the data lexicon."""
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("steer_intent", Path(__file__).with_name("steer_intent.py"))
si = importlib.util.module_from_spec(spec)
spec.loader.exec_module(si)

TEXT_STOP = (
    "pará", "PARÁ!", "para ya", "Para!", "pará todo", "Oliva, pará!", "detenete", "basta!", "basta ya",
    "cortá eso", "cancelá", "frená por favor", "no sigas",
    "stop", "STOP!!!", "please stop", "stop it now", "halt", "abort", "ok, stop", "enough!",
    "pare!", "chega!", "pare tudo", "para já",
    "arrête !", "arrête tout", "ça suffit",
    "hör auf!", "stopp", "Hör bitte auf", "schluss jetzt",
    "fermati", "basta così", "ferma tutto",
    "стоп", "остановись!", "хватит уже", "стой, пожалуйста",
    "やめて", "止めてください", "ストップ！",
    "停", "停下来！", "别做了", "够了吧",
)
TEXT_URGENT = (
    "no me estás escuchando", "respondeme!!", "esto es urgente, mirá el error", "ESTO ESTÁ MAL, MIRÁ EL LOG",
    "you're not listening to me", "answer me now", "this is urgent, look at the error",
    "você não está me ouvindo", "olha aqui agora, é urgente",
    "tu ne m'écoutes pas", "c'est urgent, regarde l'erreur",
    "du hörst mir nicht zu", "das ist dringend, schau dir den Fehler an",
    "non mi stai ascoltando", "è urgente, guarda l'errore",
    "ты меня не слушаешь", "это срочно, посмотри ошибку",
    "至急ログを見て", "聞いてください、エラーです",
    "紧急，看一下错误", "你没在听我说话",
    "!cambiá de rama", "nein nein",
)
TEXT_NORMAL = (
    "no pares", "¿por qué paraste?", "por qué paraste", "para mañana", "para qué sirve esto", "es para vos",
    "seguí con el informe", "cuando termines, revisá también el README", "para Juan", "no, seguí",
    "don't stop", "do not stop", "why did you stop?", "can you stop the build after the tests?",
    "keep going", "stop the build after the tests finish", "the stop button does not work", "bus stop",
    "não pare", "por que você parou?", "pode adicionar mais um teste",
    "ne t'arrête pas", "pourquoi tu t'es arrêté ?", "tu peux ajouter un test",
    "hör nicht auf", "warum hast du aufgehört?", "kannst du noch einen Test hinzufügen",
    "non fermarti", "perché ti sei fermato?", "puoi aggiungere un test",
    "не останавливайся", "почему ты остановился?", "добавь ещё один тест",
    "止めないで", "なぜ止めたの？", "テストをもう一つ追加して",
    "不要停", "为什么停了？", "再加一个测试", "停车场在哪里",
    "Check the JSON and HTTP output", "",
)
# A stop order closing a longer message, exclaimed or in capitals.
TEXT_TAIL_STOP = (
    "sigo sin ver respuestas desde hace un rato.  probemos si esto anda:  PARA!!!",
    "te estás yendo por las ramas, pará!", "this is going nowhere. STOP",
)
# Closing clauses that are not exactly an exclaimed or shouted stop phrase.
TEXT_TAIL_NOT_STOP = (
    "revisá el log, para mañana!", "hacelo así, para", "this is the plan: stop the build after the tests!",
    "seguí con eso, no pares!", "hay un problema: por qué paraste?",
)
VOICE_STOP = (
    "para", "para para", "pará, pará, pará", "PARA PARA PARA", "para ya", "esperá", "espera un poco",
    "para un poco", "un momento", "momento", "oliva, para",
    "wait", "wait wait", "hold on", "stop stop",
    "espera", "peraí", "pare pare",
    "attends", "arrête arrête", "warte", "einen Moment", "aspetta", "aspetta aspetta",
    "подожди", "стоп стоп", "待って", "ちょっと待って", "等一下", "停停停",
)
VOICE_NORMAL = (
    "para mañana", "no pares", "no, no pares", "quiero que lo hagas para el viernes",
    "espera que termine el test", "wait for the build to finish", "sigue así", "por qué paraste",
    "no no no pares", "esto es para para la demo de mañana con todo el equipo",
)


class Intent(unittest.TestCase):
    def test_text_stop_orders(self):
        for text in TEXT_STOP:
            self.assertEqual(si.classify(text, "text"), ("stop", "stop_phrase"), text)

    def test_text_urgent(self):
        for text in TEXT_URGENT:
            self.assertEqual(si.classify(text, "text")[0], "urgent", text)

    def test_text_normal_including_negations_and_questions(self):
        for text in TEXT_NORMAL:
            self.assertEqual(si.classify(text, "text")[0], "normal", text)

    def test_text_stop_order_closing_a_longer_message(self):
        for text in TEXT_TAIL_STOP:
            self.assertEqual(si.classify(text, "text"), ("stop", "stop_phrase"), text)
        for text in TEXT_TAIL_NOT_STOP:
            self.assertNotEqual(si.classify(text, "text")[0], "stop", text)

    def test_text_never_takes_the_looser_voice_rules(self):
        for text in ("esperá", "momento", "wait", "para para", "待って"):
            self.assertNotEqual(si.classify(text, "text")[0], "stop", text)

    def test_reactive_voice_stops(self):
        for text in VOICE_STOP:
            self.assertEqual(si.classify(text, "voice", reactive=True)[0], "stop", text)
        self.assertEqual(si.classify("para, para", "voice", reactive=True), ("stop", "repeated_token"))
        self.assertEqual(si.classify("x, x, x", "voice", reactive=True), ("stop", "repeated_token"))

    def test_reactive_voice_keeps_prepositional_negated_and_asked_uses(self):
        for text in VOICE_NORMAL:
            self.assertNotEqual(si.classify(text, "voice", reactive=True)[0], "stop", text)

    def test_voice_outside_reactive_uses_the_strict_rules(self):
        self.assertEqual(si.classify("pará", "voice"), ("stop", "stop_phrase"))
        self.assertNotEqual(si.classify("esperá", "voice")[0], "stop")
        self.assertNotEqual(si.classify("para para", "voice")[0], "stop")

    def test_lexicon_is_data_covering_the_required_languages(self):
        data = json.loads(si.LEXICON_PATH.read_text(encoding="utf-8"))
        self.assertLessEqual({"es", "en", "pt", "fr", "de", "it", "ru", "ja", "zh"}, set(data["languages"]))
        for language, entries in data["languages"].items():
            self.assertLessEqual({"stop", "urgent", "negation", "question", "filler"}, set(entries), language)

    def test_a_new_language_needs_only_data(self):
        extended = json.loads(si.LEXICON_PATH.read_text(encoding="utf-8"))
        extended["languages"]["nl"] = {"stop": ["hou op"], "urgent": ["dringend"], "negation": ["niet"],
                                       "question": ["waarom"], "filler": ["nu"]}
        original = si._LEXICON
        try:
            si._LEXICON = si.Lexicon(extended)
            self.assertEqual(si.classify("Hou op, nu!", "text"), ("stop", "stop_phrase"))
            self.assertEqual(si.classify("waarom hou op", "text")[0], "normal")
        finally:
            si._LEXICON = original

    def test_only_labels_are_returned(self):
        for text in TEXT_STOP + TEXT_URGENT + TEXT_NORMAL:
            verdict, reason = si.classify(text, "text")
            self.assertIn(verdict, ("stop", "urgent", "normal"))
            self.assertRegex(reason, r"^[a-z_]+$")


if __name__ == "__main__":
    unittest.main()
