-- Repetir o RPC após perder a resposta não cria outro turno.
ALTER TABLE bot_delegations ADD COLUMN request_key TEXT;
CREATE UNIQUE INDEX bot_delegations_request_key ON bot_delegations(request_key);
