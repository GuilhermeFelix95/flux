-- O histórico do repasse sobrevive ao rewind da conversa do destinatário.
ALTER TABLE bot_delegations ADD COLUMN output TEXT;
UPDATE bot_delegations
SET output = (SELECT substr(t.assistant_text, 1, 16000) FROM agent_turns t WHERE t.id = turn_id),
    status = CASE WHEN status = 'failed' THEN 'error' ELSE status END
WHERE status <> 'running';
