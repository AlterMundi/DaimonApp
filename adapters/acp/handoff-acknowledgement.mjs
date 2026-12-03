import { closed } from '../worker-pipes.mjs';

export function handoffOutcome(outcome, reason) {
  if (outcome.phase !== 'completed') return outcome;
  let value;
  try { value = JSON.parse(outcome.text); } catch { /* The original stays held. */ }
  const message = value?.message;
  const question = value?.question;
  const validText = (text, limit) => typeof text === 'string' && text.trim()
    && Buffer.byteLength(text.trim()) <= limit;
  if (!closed(value, ['message', 'question']) || !validText(message, 4000)
      || (question !== null && !validText(question, 1000))) {
    return { phase: 'uncertain', sessionId: outcome.sessionId, reason };
  }
  return { ...outcome, text: message.trim(),
    handoffAcknowledgement: { question: question === null ? null : question.trim() } };
}
