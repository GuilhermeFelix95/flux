import readline from "node:readline";

const rl = readline.createInterface({ input: process.stdin });
const send = (msg) => process.stdout.write(JSON.stringify(msg) + "\n");

let clicks = 0;

function render(blockId, wsName) {
  send({
    jsonrpc: "2.0",
    method: "ui/update",
    params: {
      block_instance_id: blockId,
      root: {
        type: "vstack",
        gap: 14,
        padding: 20,
        children: [
          {
            type: "hstack",
            justify: "between",
            children: [
              { type: "text", value: "Plugin LPP em Node / JS", variant: "title" },
              { type: "badge", label: "LPP v1.0", tone: "accent" },
            ],
          },
          {
            type: "text",
            value: `Workspace ativo: ${wsName || "nenhum"} · Renderizado nativamente na GPU pelo GPUI sem WebView.`,
            variant: "muted",
          },
          { type: "divider" },
          {
            type: "progress",
            label: `Cliques interativos (${clicks}/10)`,
            value: clicks % 11,
            max: 10,
            tone: clicks >= 8 ? "success" : "accent",
          },
          {
            type: "hstack",
            gap: 8,
            children: [
              { type: "button", id: "inc", label: "Incrementar contador", variant: "primary" },
              { type: "button", id: "reset", label: "Zerar", variant: "secondary" },
            ],
          },
        ],
      },
    },
  });
}

const workspaces = new Map();

rl.on("line", (line) => {
  if (!line.trim()) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params = {} } = req;
  if (method === "lpp/initialize") {
    if (id != null) send({ jsonrpc: "2.0", id, result: { ok: true } });
  } else if (method === "lpp/shutdown") {
    process.exit(0);
  } else if (method === "block/open") {
    const bid = params.block_instance_id;
    const wsName = params.workspace?.name || "";
    workspaces.set(bid, wsName);
    render(bid, wsName);
    if (id != null) send({ jsonrpc: "2.0", id, result: { ok: true } });
  } else if (method === "block/action") {
    const bid = params.block_instance_id;
    if (params.action_id === "inc") clicks += 1;
    if (params.action_id === "reset") clicks = 0;
    render(bid, workspaces.get(bid));
    if (id != null) send({ jsonrpc: "2.0", id, result: { ok: true } });
  } else if (method === "block/close") {
    workspaces.delete(params.block_instance_id);
    if (id != null) send({ jsonrpc: "2.0", id, result: { ok: true } });
  }
});
