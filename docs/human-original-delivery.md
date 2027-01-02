# Human original delivery

**Fundamental invariant.** A paired human original, text or voice, from
Telegram or the web, is enough. The system learns that the human sent it,
retains it, restores the receiving session if necessary, verifies that the
session took it and makes sure the reply is projected. The human never
resends the message, asks for status or restarts anything. It does not matter
how dead the receiving session is.

Nicolás stated the rule this way (2026-12-05):

> "No importa si la sesión a la que estoy hablando está muertísima. GW tiene que
> enterarse de que mandé un mensaje y ocuparse de que la sesión lo reciba y
> conteste. Si no el software es impredecible e inusable."
>
> "Tiene que ser más que suficiente acción para que todo el sistema atento a mi
> voz repare lo que tenga que reparar para continuar."

Treat a new feature that can leave a human original stuck, waiting for the
human to act, as a defect against this rule.

A provider with no quota does not change it: no conversation is ever answered
through another provider. The human is told once, with the time of the reset, and
the original waits. Changing the provider of a conversation is only ever an
explicit decision of a person (Nicolás, 2026-12-08).

How it is done:

| Stage | Who | What proves it |
|---|---|---|
| Reception | the Gateway | a row of the ingress journal of the engine flag, written before Telegram or the app is told that it arrived |
| Incorporation | the entry of the conversation (`daimon-entry`) | the harness's receipt for the original (`Core::surface_receipts`) |
| Publication | the entry, in Telegram; the Gateway, in the app | the delivery's receipt |

See [the entry of the new core](core-rewrite-entry.md) for the states of an
original and their ways out, and "A conversation that nobody answers" there for
the one case in which it is told that no answer comes.
