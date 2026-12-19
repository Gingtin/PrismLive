#!/usr/bin/env python3
"""Static safety gate for rust/purelive_core_rs production code.

Verifies:
1. Zero `.unwrap()`, `.expect()`, `todo!()`, `unimplemented!()` outside `#[cfg(test)]`.
2. Every `#[no_mangle]` `pub extern "C" fn` in `api.rs` delegates through `ffi_guard`.
"""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
RUST_SRC = ROOT / "rust" / "purelive_core_rs" / "src"

FORBIDDEN_PATTERNS = [
    (re.compile(r"\.unwrap\s*\("), ".unwrap()"),
    (re.compile(r"\.expect\s*\("), ".expect()"),
    (re.compile(r"\btodo!\s*\("), "todo!()"),
    (re.compile(r"\bunimplemented!\s*\("), "unimplemented!()"),
]


def strip_cfg_test(source: str) -> list[tuple[int, str]]:
    """Returns (line_no, line) pairs excluding `#[cfg(test)]` modules at EOF."""
    lines = source.splitlines()
    kept: list[tuple[int, str]] = []
    in_test_mod = False
    brace_depth = 0
    pending_test_attr = False

    for idx, line in enumerate(lines, start=1):
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]"):
            pending_test_attr = True
            continue
        if pending_test_attr:
            if "{" in stripped:
                in_test_mod = True
                brace_depth = stripped.count("{") - stripped.count("}")
                pending_test_attr = False
                if brace_depth <= 0:
                    in_test_mod = False
                continue
            if stripped.endswith(";"):
                pending_test_attr = False
                continue
        if in_test_mod:
            brace_depth += stripped.count("{") - stripped.count("}")
            if brace_depth <= 0:
                in_test_mod = False
            continue
        if stripped.startswith("//"):
            continue
        kept.append((idx, line))
    return kept


def check_forbidden_calls() -> list[str]:
    violations: list[str] = []
    for rs_file in sorted(RUST_SRC.glob("*.rs")):
        content = rs_file.read_text(encoding="utf-8")
        for line_no, line in strip_cfg_test(content):
            code = line.split("//", 1)[0]
            for pattern, label in FORBIDDEN_PATTERNS:
                if pattern.search(code):
                    rel = rs_file.relative_to(ROOT)
                    violations.append(f"{rel}:{line_no}: forbidden {label} in production Rust code")
    return violations


def check_ffi_guards() -> list[str]:
    violations: list[str] = []
    api_file = RUST_SRC / "api.rs"
    content = api_file.read_text(encoding="utf-8")
    fn_matches = list(
        re.finditer(r'#\[no_mangle\]\s*pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+(\w+)', content)
    )
    if not fn_matches:
        return ["rust/purelive_core_rs/src/api.rs: no #[no_mangle] C-ABI functions found"]

    for idx, match in enumerate(fn_matches):
        fn_name = match.group(1)
        start = match.end()
        end = fn_matches[idx + 1].start() if idx + 1 < len(fn_matches) else len(content)
        body = content[start:end]
        if "ffi_guard(" not in body:
            violations.append(
                f"rust/purelive_core_rs/src/api.rs: FFI function `{fn_name}` is not wrapped in ffi_guard()"
            )
    return violations


def main() -> int:
    violations = check_forbidden_calls() + check_ffi_guards()
    if violations:
        print("Rust Safety Gate FAILED:")
        for v in violations:
            print(f"  - {v}")
        return 1
    print("Rust Safety Gate PASSED: 0 forbidden panics, all FFI endpoints guarded.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
