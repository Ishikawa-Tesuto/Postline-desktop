#!/usr/bin/env python3
"""Check translation contracts and literal Rust call sites. Python 3, no packages."""
import argparse
import json
from pathlib import Path
import re
import string
import sys


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def arguments(text):
    result = set()
    for _, name, spec, conversion in string.Formatter().parse(text):
        if name is not None:
            if not re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", name) or spec or conversion:
                raise ValueError(f"invalid named placeholder: {text!r}")
            result.add(name)
    return result


def contract(message):
    if isinstance(message, str):
        if not message.strip():
            raise ValueError("empty message")
        return arguments(message)
    if not isinstance(message, dict) or "other" not in message:
        raise ValueError("plural requires an other form")
    if set(message) - {"one", "few", "many", "other"}:
        raise ValueError("unsupported plural form")
    forms = [contract(value) for value in message.values()]
    if any(form != forms[0] for form in forms):
        raise ValueError("plural forms have different placeholders")
    return forms[0]


def split_call(source, start):
    """Split a Rust call's top-level arguments, retaining nested expressions."""
    parts, begin, stack, quoted, escaped = [], start, [], False, False
    for index in range(start, len(source)):
        char = source[index]
        if quoted:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                quoted = False
        elif char == '"':
            quoted = True
        elif char in "([{":
            stack.append(char)
        elif char in ")]}":
            if not stack:
                if char != ")":
                    raise ValueError("unbalanced Rust call")
                if source[begin:index].strip():
                    parts.append(source[begin:index].strip())
                return parts
            stack.pop()
        elif char == "," and not stack:
            parts.append(source[begin:index].strip())
            begin = index + 1
    raise ValueError("unclosed Rust translation call")


def check(root):
    packs = {}
    for path in sorted((root / "core/locales").glob("*.json")):
        pack = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
        tag = pack["locale"]
        if tag in packs:
            raise ValueError(f"duplicate locale: {tag}")
        packs[tag] = pack
    source = packs["en"]["messages"]
    contracts = {key: contract(value) for key, value in source.items()}
    if sum(pack.get("default", False) for pack in packs.values()) != 1:
        raise ValueError("exactly one default locale is required")
    for tag, pack in packs.items():
        messages = pack["messages"]
        if pack.get("required") and messages.keys() != source.keys():
            raise ValueError(f"{tag}: missing/extra keys: {messages.keys() ^ source.keys()}")
        for key, value in messages.items():
            if key not in contracts or contract(value) != contracts[key]:
                raise ValueError(f"{tag}:{key}: unknown key or different placeholders")
            if isinstance(value, dict) != isinstance(source[key], dict):
                raise ValueError(f"{tag}:{key}: text/plural mismatch")
            if isinstance(value, dict) and pack["pluralRule"] == "ru":
                if set(value) != {"one", "few", "many", "other"}:
                    raise ValueError(f"{tag}:{key}: missing Russian plural forms")
        seen, current = set(), tag
        while current is not None:
            if current in seen or current not in packs:
                raise ValueError(f"{tag}: cyclic or unknown fallback: {current}")
            seen.add(current)
            current = packs[current].get("fallback")
        if "en" not in seen:
            raise ValueError(f"{tag}: fallback chain must reach en")
    calls = 0
    for folder in (root / "core/src", root / "desktop/src"):
        for path in folder.rglob("*.rs"):
            text = path.read_text(encoding="utf-8")
            # Test fixtures may intentionally look up a missing key.
            text = text.split("#[cfg(test)]", 1)[0]
            text = re.sub(r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/', lambda match: match[0] if match[0].startswith('"') else " ", text, flags=re.S)
            if re.search(r"\b(?:localized_format!|set_english\(|english\(\))", text):
                raise ValueError(f"{path}: legacy localization API")
            for call in re.finditer(r'\b(tr|tf!|plural|Text::key|Text::with)\s*\(\s*(?=")', text):
                args = split_call(text, call.end())
                key = json.loads(args[0])
                if key not in source:
                    raise ValueError(f"{path}: unknown translation key {key}")
                kind = call[1]
                expected = contracts[key]
                if kind == "tr" and (len(args) != 1 or expected or isinstance(source[key], dict)):
                    raise ValueError(f"{path}:{key}: use tf!/plural for parameters")
                if kind == "tf!":
                    actual = {arg.split("=", 1)[0].strip() for arg in args[1:]}
                    if actual != expected or isinstance(source[key], dict):
                        raise ValueError(f"{path}:{key}: expected {expected}, found {actual}")
                if kind == "plural" and (not isinstance(source[key], dict) or expected != {"count"}):
                    raise ValueError(f"{path}:{key}: use a count-only plural catalog entry")
                calls += 1
    print(f"OK: {len(packs)} catalogs, {len(source)} messages, {calls} literal Rust calls")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    try:
        check(parser.parse_args().root)
    except (ValueError, KeyError, TypeError) as error:
        print(f"i18n check failed: {error}", file=sys.stderr)
        sys.exit(1)
