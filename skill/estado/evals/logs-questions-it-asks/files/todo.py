"""Tiny todo list CLI: python3 todo.py add "text" | list | done N"""
import json, sys
from pathlib import Path

STORE = Path("todos.json")

def load():
    return json.loads(STORE.read_text()) if STORE.exists() else []

def save(items):
    STORE.write_text(json.dumps(items, indent=2))

def cmd_add(text):
    items = load(); items.append({"text": text, "done": False}); save(items)

def cmd_list():
    for i, it in enumerate(load(), 1):
        print(f"{i}. [{'x' if it['done'] else ' '}] {it['text']}")

def cmd_done(n):
    items = load(); items[int(n) - 1]["done"] = True; save(items)

if __name__ == "__main__":
    cmd, *args = sys.argv[1:] or ["list"]
    {"add": cmd_add, "list": cmd_list, "done": cmd_done}[cmd](*args)
