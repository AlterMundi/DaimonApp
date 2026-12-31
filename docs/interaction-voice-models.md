# Voice models compared — 29 December 2026

Measured from one server with synthetic Spanish voices. Prices are the providers'
published ones for that day. The samples are small: use them to choose what a
person should listen to, not as a ranking of naturalness, which nobody has judged
here yet.

## Reading a text aloud

Two passages of 16–25 s, one call each per voice.

| Model | First audio | Price per minute of audio |
| --- | --- | --- |
| `gpt-realtime-2.1-mini` (installed) | 1.6 s | about USD 0.024 |
| `gpt-realtime-2.1` | 1.2–2.1 s | about USD 0.077 |
| `gpt-live-1.2`, read aloud | 0.7–0.9 s, but the reader gives the whole WAV at the end | USD 0.05 |
| `gemini-3.8-flash-tts` | 0.7–0.9 s | USD 0.0135; 0.027 from 1 January 2027 |
| `gemini-3.8-flash-lite-tts` | 0.5–0.6 s | USD 0.009; 0.018 from 1 January 2027 |

`gpt-4o-mini-tts` and `tts-1` shut down on 6 January 2027 and were not tried.

## Transcribing

Two passages, two or more voices, each clean and with telephone band plus noise.

| Model | Answer | Everyday words wrong | Price per minute |
| --- | --- | --- | --- |
| `gpt-transcribe` (installed) | 0.7–4.9 s | 1 of 45: "app" as "APA", less often with `languages` | USD 0.0045 |
| `gemini-transcribe-1` | 0.6–1.0 s | 0 | about USD 0.003 |
| `gpt-live-transcribe` | 0.4–0.9 s after the end | 0–3 of 45 | USD 0.017 |
| `gemini-transcribe-live-1` | 0.1–0.6 s after the end | 0 | about USD 0.006 |

## Talking

The same four-turn call: a question, an interruption, a question, a hesitation.
The delay goes from the end of the caller's voice to the first audible reply.

| Model | Calls | Median reply (range) | Keeps talking when interrupted | Cost |
| --- | --- | --- | --- | --- |
| `gpt-live-1.1` (installed) | 7 | 1.14 s (0.14–1.9) | 1.1–1.7 s | USD 0.05 a minute, flat |
| `gpt-live-1.2` | 7 | 1.44 s (0.24–2.22) | 1.6–3.3 s | USD 0.05 a minute, flat |
| `gemini-live-1` | 5 | 1.01 s (0.98–1.06) | 0.1–0.3 s | grows with the call |
| `gemini-3.8-live` | 3 | 1.16 s (1.06–1.78) | 0–0.4 s | grows with the call |

- `gpt-live-1.2` was slower than 1.1 with the same voice, and also with
  `speech_eagerness` at `high`.
- Part of what `gpt-live-1.2` says over an interruption is an answer to it ("Sí, sí,
  decime"). A person may find that more natural than silence.
- GPT-Live has Argentine voices, `calandria`, `compas` and `hornero`. They work on
  both versions.
- Every turn of `gemini-live-1` counts the whole call again, and no cached tokens
  were reported. By its own counts, 40 s came to USD 0.027 a minute and 165 s to
  0.055, above GPT-Live's flat price. A long call needs its context bounded first.

## What is used

Ratios (`local-command`) is the default reader for replies when configured, with
`openai-realtime` (`gpt-realtime-2.1-mini`) kept as an explicit backup selectable in
Settings and zero automatic fallback. `gpt-live-1.1` stays the default for live talking
(with an explicit in-modal notice that live conversation uses OpenAI while Ratios is for
reading replies). Reading aloud and transcribing change provider with their route file
([speech](interaction-speech.md)). Talking does not: GPT-Live goes from the browser over
WebRTC and Gemini through our server, so one switch for both belongs to the voice of the
native app (#1788).

Known limit of a GPT-Live reading: it ends early only when the transcript is the
text word by word. The provider may write a number another way ("17:45",
"diecisiete cuarenta y cinco"), and then the session stays open, and billed,
until its deadline. Similar words cannot tell a number said in part from one
said whole, so no looser comparison ends a reading. The OpenAI backup reader in
use is `openai-realtime`, which reports its own end.
Before a person uses that GPT-Live reader again, its cost comes first: refuse
the selection or shorten the deadline.
