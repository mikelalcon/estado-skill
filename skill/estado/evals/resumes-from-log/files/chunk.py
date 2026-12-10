"""Chunk file format: one JSON file per chunk."""
import json
from pathlib import Path

def write_chunk(folder, x, z, blocks):
    Path(folder, f"chunk_{x}_{z}.json").write_text(json.dumps({"x": x, "z": z, "blocks": blocks}))

def read_chunk(path):
    return json.loads(Path(path).read_text())
