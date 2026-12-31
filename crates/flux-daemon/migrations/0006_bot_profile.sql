-- Função e memória própria de cada bot.
ALTER TABLE agent_bots ADD COLUMN role TEXT NOT NULL DEFAULT '';
ALTER TABLE agent_bots ADD COLUMN memory TEXT NOT NULL DEFAULT '';
