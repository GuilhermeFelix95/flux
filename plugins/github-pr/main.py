#!/usr/bin/env python3
"""Plugin oficial LPP v1: GitHub Pull Requests via CLI `gh`."""

import json
import shutil
import subprocess
import sys

blocks = {}  # block_instance_id -> workspace_path


def send(msg):
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def query_prs(cwd):
    if not shutil.which("gh"):
        return None, "CLI `gh` não encontrada no PATH. Instale GitHub CLI para listar PRs."
    if not cwd:
        return None, "Selecione um workspace Git para consultar Pull Requests."
    try:
        proc = subprocess.run(
            [
                "gh",
                "pr",
                "list",
                "--limit",
                "20",
                "--json",
                "number,title,state,isDraft,headRefName,author,url",
            ],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=10,
        )
    except Exception as exc:
        return None, f"Erro ao executar gh: {exc}"
    if proc.returncode != 0:
        err = (proc.stderr or proc.stdout).strip()
        return None, err or "Não foi possível consultar PRs (verifique `gh auth status` ou remote)."
    try:
        return json.loads(proc.stdout), None
    except Exception as exc:
        return None, f"Saída inválida do gh: {exc}"


def render_block(block_id):
    cwd = blocks.get(block_id)
    prs, err = query_prs(cwd)

    header = {
        "type": "hstack",
        "gap": 8,
        "justify": "between",
        "children": [
            {
                "type": "vstack",
                "gap": 2,
                "children": [
                    {"type": "text", "value": "GitHub Pull Requests", "variant": "title"},
                    {
                        "type": "text",
                        "value": cwd or "Sem workspace ativo",
                        "variant": "muted",
                    },
                ],
            },
            {
                "type": "button",
                "id": "refresh",
                "label": "Atualizar",
                "variant": "secondary",
            },
        ],
    }

    if err is not None:
        body = {
            "type": "empty_state",
            "title": "Sem Pull Requests disponíveis",
            "description": err,
            "action_id": "refresh",
            "action_label": "Tentar novamente",
        }
    elif not prs:
        body = {
            "type": "empty_state",
            "title": "Nenhum Pull Request aberto",
            "description": "Este repositório não possui PRs abertos no momento.",
            "action_id": "refresh",
            "action_label": "Atualizar",
        }
    else:
        items = []
        for pr in prs:
            num = pr.get("number", 0)
            author = (pr.get("author") or {}).get("login") or ""
            branch = pr.get("headRefName") or ""
            draft = "Rascunho" if pr.get("isDraft") else "Aberto"
            items.append(
                {
                    "id": pr.get("url") or str(num),
                    "title": f"#{num}  {pr.get('title', '')}",
                    "subtitle": f"{branch} · @{author}".strip(" ·"),
                    "badge": draft,
                }
            )
        body = {"type": "list", "id": "open-pr", "items": items}

    send(
        {
            "jsonrpc": "2.0",
            "method": "ui/update",
            "params": {
                "block_instance_id": block_id,
                "root": {
                    "type": "vstack",
                    "gap": 14,
                    "padding": 20,
                    "children": [header, {"type": "divider"}, body],
                },
            },
        }
    )


for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        req = json.loads(raw)
    except Exception:
        continue
    req_id = req.get("id")
    method = req.get("method")
    params = req.get("params") or {}

    if method == "lpp/initialize":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    elif method == "lpp/shutdown":
        break
    elif method == "block/open":
        bid = params.get("block_instance_id")
        ws = params.get("workspace") or {}
        if bid:
            blocks[bid] = ws.get("path")
            render_block(bid)
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    elif method == "block/action":
        bid = params.get("block_instance_id")
        action = params.get("action_id")
        payload = params.get("payload") or {}
        if action == "refresh" and bid:
            render_block(bid)
        elif action == "open-pr":
            url = payload.get("item_id", "")
            if isinstance(url, str) and url.startswith("https://"):
                subprocess.Popen(
                    ["xdg-open", url],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    elif method == "block/close":
        bid = params.get("block_instance_id")
        blocks.pop(bid, None)
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    elif method == "command/execute":
        for bid in list(blocks.keys()):
            render_block(bid)
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
