"""Preset & skill contract sanity tests (no Blender required)."""
import json
from pathlib import Path

SKILL_DIR = Path(__file__).resolve().parent.parent


def test_all_presets_valid() -> None:
    preset_dir = SKILL_DIR / "presets"
    expected = {"summer_red.json", "white_fox.json", "winter_fox.json", "seven_tail.json", "nine_tail.json"}
    found = {p.name for p in preset_dir.glob("*.json")}
    assert expected.issubset(found), f"Missing presets: {expected - found}"
    for p in preset_dir.glob("*.json"):
        data = json.loads(p.read_text(encoding="utf-8"))
        for k in ("variant", "coat_primary", "tail_count", "tail_bones_per_tail", "tail_length"):
            assert k in data, f"{p.name} missing {k}"
        assert 1 <= int(data["tail_count"]) <= 9
        assert 3 <= int(data["tail_bones_per_tail"]) <= 12


if __name__ == "__main__":
    test_all_presets_valid()
    print("OK")
