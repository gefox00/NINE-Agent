import pathlib
p = pathlib.Path("Cargo.toml")
s = p.read_text(encoding="utf-8")
assert "Win32_System_JobObjects" not in s
old = '    "Win32_System_Threading",\n'
assert old in s
p.write_text(s.replace(old, old + '    "Win32_System_JobObjects",\n', 1), encoding="utf-8", newline="")
print("patched Cargo.toml")
