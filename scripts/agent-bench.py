#!/usr/bin/env python3
"""Compara o Flux experimental com o Codex nas mesmas tarefas, com o mesmo modelo e esforço.

Cada tarefa roda em um repositório descartável e é conferida por um teste que o agente não vê.
Gasta o plano (ou a chave) das duas contas: rode com um modelo barato.

    scripts/agent-bench.py --flux target/debug/flux --model gpt-6-luna [--runs 2] [--only flux]
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

TASKS = {
    "corrigir-bug": {
        "files": {
            "stats.py": "def median(values):\n    ordered = sorted(values)\n    return ordered[len(ordered) // 2]\n",
        },
        "prompt": "median() in stats.py is wrong for some inputs. Fix it.",
        "check": "from stats import median\nassert median([3,1,2])==2\nassert median([4,1,3,2])==2.5\n",
    },
    "funcionalidade": {
        "files": {
            "README.md": "# durations\nparse_duration turns '1h30m', '45s' or '2h' into seconds and raises ValueError on anything else.\n",
        },
        "prompt": "Implement parse_duration in duration.py as described in README.md.",
        "check": "from duration import parse_duration as p\nassert p('1h30m')==5400\nassert p('45s')==45\nassert p('2h')==7200\nfor bad in ['','1x','h','1h 30','-1s']:\n    try: p(bad)\n    except ValueError: pass\n    else: raise AssertionError(bad)\n",
    },
    "renomear": {
        "files": {
            "shop/__init__.py": "",
            "shop/cart.py": "def calc(items):\n    return sum(i['price'] * i['qty'] for i in items)\n",
            "shop/order.py": "from shop.cart import calc\n\ndef summary(items):\n    return {'total': calc(items)}\n",
            "shop/report.py": "from shop import cart\n\ndef line(items):\n    return f\"total {cart.calc(items)}\"\n",
        },
        "prompt": "Rename the function calc to cart_total everywhere in this project.",
        "check": "from shop import cart, order, report\nassert not hasattr(cart,'calc')\ni=[{'price':2,'qty':3}]\nassert cart.cart_total(i)==6\nassert order.summary(i)=={'total':6}\nassert report.line(i)=='total 6'\n",
    },
    "investigar": {
        "files": {
            **{f"svc/mod{n}.py": f"def handler_{n}(request):\n    return {{'id': {n}, 'ok': True}}\n" * 1 + "\n# filler\n" * 150 for n in range(40)},
            "svc/limits.py": "# configuration\nRETRY_BUDGET = 7\n",
        },
        "prompt": "What is the retry budget of this service? Write only the number to answer.txt.",
        "check": "assert open('answer.txt').read().strip()=='7'\n",
    },
    "depurar-teste": {
        "files": {
            "inventory.py": "class Inventory:\n    def __init__(self, stock={}):\n        self.stock = stock\n\n    def add(self, name, qty):\n        self.stock[name] = self.stock.get(name, 0) + qty\n\n    def remove(self, name, qty):\n        self.stock[name] -= qty\n",
            "test_inventory.py": "from inventory import Inventory\n\na = Inventory()\na.add('x', 1)\nassert Inventory().stock == {}, 'new inventories must be empty'\n",
        },
        "prompt": "python3 test_inventory.py fails. Find the cause and fix it. Also make remove raise ValueError when there is not enough stock.",
        "check": "from inventory import Inventory\na=Inventory(); a.add('x',1)\nassert Inventory().stock=={}\ntry: a.remove('x',2)\nexcept ValueError: pass\nelse: raise AssertionError\nassert a.stock['x']==1\na.remove('x',1)\n",
    },
}

# Sessões longas, com muitos pedidos: é nelas que o cache pesa.
TASKS["sessao-longa"] = {
    "files": {
        f"rules/mod{m}.py": "".join(
            f'def rule_{m}_{i}(value):\n    """Applies rule {i} of module {m}."""\n    return value + {i}\n\n'
            for i in range(25))
        for m in range(10)
    },
    "prompt": "In each of rules/mod0.py to rules/mod9.py, change rule_<m>_3 to multiply instead of add. "
              "Work one file at a time: read it, edit it, verify it with python3, then go to the next.",
    "check": "import importlib\nfor m in range(10):\n    mod=importlib.import_module(f'rules.mod{m}')\n"
             "    assert getattr(mod,f'rule_{m}_3')(5)==15\n    assert getattr(mod,f'rule_{m}_4')(5)==9\n",
}
TASKS["varios-bugs"] = {
    "files": {
        "bank/__init__.py": "",
        "bank/account.py": "class Account:\n    def __init__(self, balance=0, history=[]):\n        self.balance = balance\n        self.history = history\n\n    def deposit(self, amount):\n        self.balance += amount\n        self.history.append(('deposit', amount))\n\n    def withdraw(self, amount):\n        self.balance -= amount\n        self.history.append(('withdraw', amount))\n",
        "bank/interest.py": "def monthly(balance, yearly_rate):\n    return round(balance * yearly_rate / 100, 2)\n",
        "bank/transfer.py": "def transfer(source, target, amount):\n    target.deposit(amount)\n    source.withdraw(amount)\n",
        "bank/report.py": "def totals(history):\n    out = {}\n    for kind, amount in history:\n        out[kind] = amount\n    return out\n",
        "README.md": "# bank\nBalances never go negative and amounts must be positive (ValueError otherwise); a failed transfer changes nothing.\n"
                     "interest.monthly takes a yearly percentage. report.totals sums amounts per kind.\n",
    },
    "prompt": "The code in bank/ does not behave as README.md says. Find and fix every bug, and check your work.",
    "check": "from bank.account import Account\nfrom bank.transfer import transfer\nfrom bank.interest import monthly\nfrom bank.report import totals\n"
             "a=Account(100); b=Account()\nassert b.history==[] and a.history is not b.history\n"
             "for bad in (0,-1):\n    for f in (a.deposit,a.withdraw):\n        try: f(bad)\n        except ValueError: pass\n        else: raise AssertionError\n"
             "try: transfer(a,b,500)\nexcept ValueError: pass\nelse: raise AssertionError\n"
             "assert (a.balance,b.balance)==(100,0)\nassert monthly(1200,12)==12.0\n"
             "assert totals([('deposit',1),('deposit',2)])=={'deposit':3}\n",
}


def prepare(task, root):
    for name, text in task["files"].items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    subprocess.run("git init -q && git add -A && git -c user.name=b -c user.email=b@b commit -qm i",
                   shell=True, cwd=root, check=True)


def flux(args, prompt, root):
    env = dict(os.environ, FLUX_AGENT_MODEL=args.model, FLUX_AGENT_EFFORT=args.effort)
    done = subprocess.run([args.flux, "agent", "run", "--yes", "--flux-tools", prompt], cwd=root, env=env,
                          capture_output=True, text=True, timeout=args.timeout, stdin=subprocess.DEVNULL)
    found = re.search(r"usage: input=(\d+) cached=(\d+) output=(\d+) requests=(\d+)", done.stderr)
    if not found:
        raise RuntimeError((done.stderr or done.stdout)[-400:])
    return dict(zip(("input", "cached", "output", "requests"), map(int, found.groups())))


def codex(args, prompt, root):
    # As mesmas ferramentas do Flux nos dois, como dentro do app.
    command = ["codex", "exec", "--ignore-user-config", "--ephemeral", "--json", "-s", "workspace-write",
               "-m", args.model, "-c", f'model_reasoning_effort="{args.effort}"',
               "-c", f"mcp_servers.flux.command={json.dumps(args.flux)}",
               "-c", 'mcp_servers.flux.args=["mcp","--thread","cli"]', prompt]
    done = subprocess.run(command, cwd=root, capture_output=True, text=True, timeout=args.timeout,
                          stdin=subprocess.DEVNULL)
    usage = {"input": 0, "cached": 0, "output": 0, "requests": None}
    finished = False
    for line in done.stdout.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "turn.completed":
            finished = True
            usage["input"] += event["usage"]["input_tokens"]
            usage["cached"] += event["usage"]["cached_input_tokens"]
            usage["output"] += event["usage"]["output_tokens"]
    if not finished:
        raise RuntimeError((done.stdout + done.stderr)[-400:])
    return usage


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--flux", default="target/debug/flux", type=lambda p: str(Path(p).resolve()))
    parser.add_argument("--model", default="gpt-6-luna")
    parser.add_argument("--effort", default="medium")
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("--only", choices=["flux", "codex"])
    parser.add_argument("--out", default="agent-bench.json")
    args = parser.parse_args()
    agents = {"flux": flux, "codex": codex}
    if args.only:
        agents = {args.only: agents[args.only]}
    results = []
    print(f"{'tarefa':<15}{'agente':<7}{'ok':<4}{'entrada':>9}{'cache':>9}{'saída':>8}{'novos':>9}{'seg':>6}{'cache%':>8}")
    for run in range(args.runs):
        for name, task in TASKS.items():
            for agent, call in agents.items():
                with tempfile.TemporaryDirectory() as folder:
                    root = Path(folder)
                    prepare(task, root)
                    start = time.monotonic()
                    row = {"task": name, "agent": agent, "run": run}
                    try:
                        row.update(call(args, task["prompt"], root))
                        check = subprocess.run([sys.executable, "-c", task["check"]], cwd=root,
                                               capture_output=True, timeout=30)
                        row["ok"] = check.returncode == 0
                    except Exception as error:
                        row.update(ok=False, error=str(error))
                    row["seconds"] = round(time.monotonic() - start, 1)
                results.append(row)
                if "error" in row:
                    print(f"{name:<15}{agent:<7}erro: {row['error'][:200]}")
                    continue
                print(f"{name:<15}{agent:<7}{'s' if row['ok'] else 'N':<4}{row['input']:>9}{row['cached']:>9}"
                      f"{row['output']:>8}{row['input'] - row['cached']:>9}{row['seconds']:>6}"
                      f"{100 * row['cached'] / row['input']:>8.0f}")
    Path(args.out).write_text(json.dumps({"model": args.model, "effort": args.effort, "results": results}, indent=2))
    print("\ntotais")
    for agent in agents:
        rows = [r for r in results if r["agent"] == agent and "input" in r]
        total = lambda key: sum(r[key] for r in rows)
        print(f"{agent:<7}{sum(r['ok'] for r in results if r['agent'] == agent)}/{sum(r['agent'] == agent for r in results)} ok"
              f"  entrada {total('input')}  cache {total('cached')} ({100 * total('cached') / max(total('input'), 1):.1f}%)"
              f"  saída {total('output')}  {total('seconds'):.0f}s")


if __name__ == "__main__":
    main()
