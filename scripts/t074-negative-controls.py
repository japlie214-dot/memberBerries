#!/usr/bin/env python3
"""T074 negative controls: break each fix in a COPY of the sources and show that the named test
fails; the repository is never modified. After each control the mutated copy is restored and
its sha256 is compared with the repository file.

    python scripts/t074-negative-controls.py [copy_dir] [target_dir]

Run from the repository root with the real USERPROFILE and LOCALAPPDATA; MEMB_* variables are
cleared. Needs a cargo target directory (default C:\\tmp\\w302) so the build is not repeated.
"""
import hashlib
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COPY = Path(sys.argv[1] if len(sys.argv) > 1 else r"C:\tmp\w302-neg")
TARGET = sys.argv[2] if len(sys.argv) > 2 else r"C:\tmp\w302"

# (name, file, old text, new text, cargo test arguments that must FAIL)
CONTROLS = [
    (
        "parse refusal no longer places the key",
        "crates/memb-forms/src/def.rs",
        "    if let Some(found) = check_object(\"the definition\", json, TOP_KEYS, &[\"schema\", \"name\"]) {\n        return found;\n    }",
        "    if json.is_null() {\n        return (String::new(), String::new());\n    }",
        ["-p", "memb-forms", "--lib", "a_definition_that_breaks_the_shape"],
    ),
    (
        "shown() echoes any quoted text",
        "crates/memb-forms/src/def.rs",
        "    if plain {\n        s.to_owned()\n    } else {\n        \"?\".to_owned()\n    }",
        "    let _ = plain;\n    s.to_owned()",
        ["-p", "memb-forms", "--lib", "a_refusal_of_the_shape_never_echoes_free_text"],
    ),
    (
        "retract builtin refusal loses the allowed values",
        "crates/memb-forms/src/def.rs",
        ": use \\\"no_dependents\\\" or leave retract out",
        "",
        ["-p", "memb", "--test", "pocket_tools", "refusals_name_the_key"],
    ),
    (
        "empty title says only that it is empty",
        "crates/memb/src/main.rs",
        "\"title is empty: it must be 1 to 160 UTF-8 bytes on a single line\"",
        "\"title must not be empty\"",
        ["-p", "memb", "--bin", "memb", "a_limit_error_names_the_field"],
    ),
    (
        "a custom form's own limit shows the global number",
        "crates/memb/src/pockets.rs",
        "        if let Some(n) = limit {",
        "        if let Some(n) = limit.filter(|_| false) {",
        ["-p", "memb", "--test", "pocket_tools", "refusals_name_the_key"],
    ),
    (
        "an empty search drops its PARTIAL lines",
        "crates/memb/src/search_view.rs",
        "        let mut out = String::new();\n        for flag in &self.degraded {",
        "        let mut out = String::new();\n        if self.total() == 0 {\n            return self.empty_sentence(true);\n        }\n        for flag in &self.degraded {",
        ["-p", "memb", "--bin", "memb", "an_empty_result_still_carries"],
    ),
]


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def clean_env() -> dict:
    env = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
    env["CARGO_TARGET_DIR"] = TARGET
    return env


def main() -> int:
    if COPY.exists():
        shutil.rmtree(COPY)
    COPY.mkdir(parents=True)
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copy2(ROOT / name, COPY / name)
    shutil.copytree(ROOT / "crates", COPY / "crates")
    # include_str! in crates/memb reads the example config and the task script
    shutil.copy2(ROOT / "config.example.toml", COPY / "config.example.toml")
    (COPY / "scripts").mkdir()
    shutil.copy2(ROOT / "scripts" / "install-daemon-task.ps1", COPY / "scripts" / "install-daemon-task.ps1")
    results = []
    for name, rel, old, new, args in CONTROLS:
        target_file = COPY / rel
        original = (ROOT / rel).read_text(encoding="utf-8")
        if original.count(old) != 1:
            results.append((name, "SETUP-ERROR (old text found %d times)" % original.count(old)))
            continue
        target_file.write_text(original.replace(old, new), encoding="utf-8")
        proc = subprocess.run(
            ["cargo", "test", "--locked", "--offline", *args],
            cwd=COPY,
            env=clean_env(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        output = proc.stdout + proc.stderr
        failed = proc.returncode != 0 and "test result: FAILED" in output
        built = "could not compile" not in output
        shutil.copy2(ROOT / rel, target_file)
        restored = sha(target_file) == sha(ROOT / rel)
        results.append(
            (
                name,
                ("CAUGHT (test failed)" if failed else "BUILD ERROR, NOT A CONTROL" if not built else "NOT CAUGHT")
                + ("; restored by hash" if restored else "; RESTORE MISMATCH"),
            )
        )
    width = max(len(n) for n, _ in results)
    ok = True
    for name, verdict in results:
        print(f"{name.ljust(width)}  {verdict}")
        ok = ok and verdict.startswith("CAUGHT") and "RESTORE MISMATCH" not in verdict
    print("ALL CAUGHT" if ok else "SOME NOT CAUGHT")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
