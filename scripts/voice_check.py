#!/usr/bin/env python3
"""Whether a voice installation works: an installer asks this before it calls one good.

voice_check.py CONFIG, the configuration that is being installed: the JSON of an
entry of the core or the TOML of a Gateway. Run it as the user that runs them and
with their PATH. It refuses a transcription binding that names no `languages`, then
has the configured command write down a clip of its own, as it would a person's.
That is one real call of the configured provider. Exit 0 only if words came back.
It answers one line of JSON, with no path, no output of the command and no words.
"""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import tomllib
import uuid
import wave

from interaction_asr import config as read_binding
from speech_render import RenderError

# A synthetic voice: "This is a test of the voice messages. One, two, three."
SAID = Path(__file__).with_suffix('.wav')


class NotGood(Exception):
    pass


def commands(path):
    """The command a clip goes to by default, and every one configured."""
    text = Path(path).read_text()
    voice = (tomllib.loads(text) if Path(path).suffix == '.toml' else json.loads(text)).get('voice')
    if not voice:
        raise NotGood('voice is not configured')
    profiles = voice.get('transcription_profiles', {})
    chosen = profiles.get(voice.get('default_transcription_profile'), voice)
    return (chosen['transcription_command'], voice.get('timeout_seconds', 60),
            [v['transcription_command'] for v in (voice, *profiles.values())])


def check_languages(command):
    given = [part.partition('=')[2] for part in command if part.startswith('--binding=')]
    given += [command[command.index('--binding') + 1]] if '--binding' in command[:-1] else []
    if not given:
        return  # not this repository's adapter: it has no binding to read
    try:
        binding = read_binding(Path(given[0]))
    except (OSError, ValueError, RenderError):
        raise NotGood('the transcription binding cannot be read') from None
    # The others, a live result and a helper of before, take none.
    if binding.get('provider') not in (None, 'live-result') and not binding.get('languages'):
        raise NotGood('the transcription binding names no languages, for example "languages": ["es"]')


def write_clip(clip):
    with wave.open(str(SAID)) as said:
        about, sound = said.getparams(), said.readframes(said.getnframes())
    # Its own bytes each time, a millisecond more at the end: a result kept from an
    # earlier check would answer without running what is checked.
    with wave.open(str(clip), 'wb') as made:
        made.setparams(about)
        made.writeframes(sound + uuid.uuid4().bytes)


def write_down(command, clip, seconds):
    try:
        child = subprocess.Popen([*command, str(clip)], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, start_new_session=True)
    except OSError:
        raise NotGood('the transcription command cannot be started') from None
    try:
        output, _ = child.communicate(timeout=seconds)
    except subprocess.TimeoutExpired:
        raise NotGood('the transcription command did not end in its time') from None
    finally:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()
    try:
        answer = json.loads(output)
    except ValueError:
        answer = {}
    if not isinstance(answer, dict):
        answer = {}
    if child.returncode:
        cause = answer.get('cause')
        known = ('not_started', 'timeout', 'network', 'quota', 'refusal', 'no_receipt')
        raise NotGood('the transcription command failed: ' + (cause if cause in known else 'other' if output else 'not_started'))
    text = answer.get('text')
    # What the entry and the Gateway take as a transcript.
    whole = isinstance(text, str) and 1 <= len(text.strip().encode()) <= 16_000
    if not whole or answer.get('final') is False or answer.get('partial') is True:
        raise NotGood('the transcription command gave no words for a clip that has them')


def check(path):
    command, seconds, every = commands(path)
    for one in every:
        check_languages(one)
    with tempfile.TemporaryDirectory() as folder:
        clip = Path(folder) / 'clip.wav'
        write_clip(clip)
        write_down(command, clip, seconds)


def main():
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    os.umask(0o077)
    try:
        check(sys.argv[1])
    except NotGood as why:
        print(json.dumps({'ok': False, 'why': str(why)}))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.SubprocessError):
        print(json.dumps({'ok': False, 'why': 'the configuration of voice cannot be read or checked'}))
        return 1
    print(json.dumps({'ok': True}))
    return 0


if __name__ == '__main__':
    sys.exit(main())
