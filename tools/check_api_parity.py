#!/usr/bin/env python3
"""Compare the C++ FC_API method tables with the explicit Rust dispatch tables.

The C++ reflects every FC_API method with fc::api<T>; Rattle has no reflection,
so each method lives in an explicit match or dispatch table. This check fails
if any C++ method is missing from the corresponding Rust table, and reports
Rust-only extras for review.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CPP = ROOT.parent

CPP_FILES = [
    CPP / "libraries/app/include/graphene/app/api.hpp",
    CPP / "libraries/app/include/graphene/app/database_api.hpp",
    CPP / "libraries/wallet/include/graphene/wallet/wallet.hpp",
    CPP / "libraries/plugins/debug_witness/include/graphene/debug_witness/debug_api.hpp",
]


def parse_fc_api(path: Path) -> dict[str, list[str]]:
    text = path.read_text()
    result: dict[str, list[str]] = {}
    position = 0
    while True:
        start = text.find("FC_API(", position)
        if start < 0:
            break
        index = start + len("FC_API(")
        depth = 1
        while index < len(text) and depth:
            if text[index] == "(":
                depth += 1
            elif text[index] == ")":
                depth -= 1
            index += 1
        block = text[start:index]
        block = re.sub(r"//[^\n]*", "", block)
        inner = block[len("FC_API("):-1]
        class_name, rest = inner.split(",", 1)
        methods = re.findall(r"\(([A-Za-z_][A-Za-z0-9_]*)\)", rest)
        result[class_name.strip()] = methods
        position = index
    return result


def arms(text: str) -> set[str]:
    return set(re.findall(r'"([a-z0-9_]+)"\s*=>', text))


def between(text: str, start: str, end: str | None = None) -> str:
    begin = text.find(start)
    if begin < 0:
        raise RuntimeError(f"missing marker {start!r}")
    if end is None:
        return text[begin:]
    finish = text.find(end, begin + len(start))
    if finish < 0:
        return text[begin:]
    return text[begin:finish]


def strip_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    return re.sub(r"//[^\n]*", "", text)


def split_top_level(text: str) -> list[str]:
    if not text.strip():
        return []
    items, current = [], []
    angle = paren = bracket = brace = 0
    for ch in text:
        if ch == "<":
            angle += 1
        elif ch == ">" and angle:
            angle -= 1
        elif ch == "(":
            paren += 1
        elif ch == ")" and paren:
            paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]" and bracket:
            bracket -= 1
        elif ch == "{":
            brace += 1
        elif ch == "}" and brace:
            brace -= 1
        if ch == "," and angle == paren == bracket == brace == 0:
            items.append("".join(current).strip())
            current = []
        else:
            current.append(ch)
    if "".join(current).strip():
        items.append("".join(current).strip())
    return items


def class_bodies(paths: list[Path]) -> dict[str, str]:
    bodies: dict[str, str] = {}
    for path in paths:
        text = strip_comments(path.read_text())
        for match in re.finditer(r"\b(?:class|struct)\s+([A-Za-z_][A-Za-z0-9_]*)\b", text):
            name = match.group(1)
            brace = text.find("{", match.end())
            if brace < 0 or ";" in text[match.end():brace]:
                continue
            depth = 0
            end = -1
            for index in range(brace, len(text)):
                if text[index] == "{":
                    depth += 1
                elif text[index] == "}":
                    depth -= 1
                    if depth == 0:
                        end = index + 1
                        break
            if end > 0:
                bodies[name] = bodies.get(name, "") + text[brace:end]
    return bodies


def declarations_in(text: str) -> dict[str, list[tuple[str, bool]]]:
    result: dict[str, list[tuple[str, bool]]] = {}
    name_re = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\(")
    for match in name_re.finditer(text):
        name = match.group(1)
        if name in ("if", "for", "while", "switch", "return", "FC_ASSERT"):
            continue
        start = match.end() - 1
        depth = 0
        end = -1
        for index in range(start, min(len(text), start + 2000)):
            ch = text[index]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    end = index
                    break
        if end < 0:
            continue
        tail = text[end + 1 : end + 120].lstrip()
        if not re.match(r"(?:const\b|noexcept\b|override\b|final\b|volatile\b|\s)*(?:;|\{|:)", tail):
            continue
        params = split_top_level(text[start + 1 : end])
        if params == ["void"]:
            params = []
        parsed = []
        for param in params:
            depth_angle = depth_paren = depth_bracket = depth_brace = 0
            default = False
            for ch in param:
                if ch == "<": depth_angle += 1
                elif ch == ">" and depth_angle: depth_angle -= 1
                elif ch == "(": depth_paren += 1
                elif ch == ")" and depth_paren: depth_paren -= 1
                elif ch == "[": depth_bracket += 1
                elif ch == "]" and depth_bracket: depth_bracket -= 1
                elif ch == "{": depth_brace += 1
                elif ch == "}" and depth_brace: depth_brace -= 1
                elif ch == "=" and depth_angle == depth_paren == depth_bracket == depth_brace == 0:
                    default = True
            parsed.append((param.split("=", 1)[0].strip(), default))
        if name not in result or len(parsed) > len(result[name]):
            result[name] = parsed
    return result


def cpp_declarations_for(classes: dict[str, str], short_name: str) -> dict[str, list[tuple[str, bool]]]:
    return declarations_in(classes.get(short_name, ""))


def declaration_return_types(text: str) -> dict[str, str]:
    """The declared return type of each method declaration in `text`."""
    result: dict[str, str] = {}
    best_len: dict[str, int] = {}
    name_re = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\(")
    for match in name_re.finditer(text):
        name = match.group(1)
        if name in ("if", "for", "while", "switch", "return", "FC_ASSERT"):
            continue
        start = match.end() - 1
        depth = 0
        end = -1
        for index in range(start, min(len(text), start + 2000)):
            ch = text[index]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    end = index
                    break
        if end < 0:
            continue
        tail = text[end + 1 : end + 120].lstrip()
        if not re.match(r"(?:const\b|noexcept\b|override\b|final\b|volatile\b|\s)*(?:;|\{|:)", tail):
            continue
        params = split_top_level(text[start + 1 : end])
        if params == ["void"]:
            params = []
        separators = [text.rfind(sep, 0, match.start()) for sep in (";", "}", "{")]
        previous = max(separators)
        prefix = text[previous + 1 : match.start()]
        prefix = re.sub(r"\b(?:public|private|protected)\s*:", "", prefix)
        prefix = re.sub(r"\b(?:virtual|inline|static|constexpr|explicit)\b", "", prefix)
        return_type = " ".join(prefix.split())
        if name not in result or len(params) > best_len.get(name, -1):
            best_len[name] = len(params)
            result[name] = return_type
    return result


def cpp_return_type(classes: dict[str, str], short_name: str, method: str) -> str:
    body = classes.get(short_name, "")
    return declaration_return_types(body).get(method, "")


def rust_branch_segments(segment: str) -> dict[str, str]:
    matches = list(re.finditer(r'^\s*"([a-z0-9_]+)"\s*=>', segment, re.M))
    result: dict[str, str] = {}
    for index, match in enumerate(matches):
        end = matches[index + 1].start() if index + 1 < len(matches) else len(segment)
        result[match.group(1)] = segment[match.end():end]
    return result


def rust_fn_returns(segment: str) -> dict[str, str]:
    """The return types of `pub fn name(...) -> Ret` items in `segment`."""
    result: dict[str, str] = {}
    for match in re.finditer(r"pub\s+fn\s+([a-z0-9_]+)\s*\(", segment):
        name = match.group(1)
        start = match.end() - 1
        depth = 0
        index = start
        while index < len(segment):
            if segment[index] == "(":
                depth += 1
            elif segment[index] == ")":
                depth -= 1
                if depth == 0:
                    break
            index += 1
        rest = segment[index + 1 :].lstrip()
        if not rest.startswith("->"):
            result[name] = "()"
            continue
        rest = rest[2:].lstrip()
        brace = rest.find("{")
        where = re.search(r"\bwhere\b", rest)
        stop = len(rest)
        if brace >= 0:
            stop = min(stop, brace)
        if where:
            stop = min(stop, where.start())
        result[name] = " ".join(rest[:stop].split())
    return result


def unwrap_result_type(rust_type: str) -> str:
    text = rust_type.strip()
    match = re.match(r"^Result\s*<(.+)>$", text)
    if not match:
        return text
    inner = match.group(1)
    depth = 0
    for index in range(len(inner) - 1, -1, -1):
        ch = inner[index]
        if ch == ">":
            depth += 1
        elif ch == "<":
            depth -= 1
        elif ch == "," and depth == 0:
            return inner[:index].strip()
    return inner.strip()


def cpp_return_shape(return_type: str) -> str | None:
    text = return_type.replace("std::", "").replace("const", "")
    text = re.sub(r"\s+", "", text).rstrip("&")
    if not text:
        return None
    if text == "void":
        return "unit"
    if text.startswith("vector<") or text.startswith("flat_set<"):
        return "vec"
    if text.startswith("optional<"):
        return "option"
    if text.startswith(("map<", "flat_map<", "unordered_map<")):
        return "map"
    if text == "fc::variant_object":
        return "object"
    if text in ("fc::variant", "variant"):
        return "variant"
    basic = {
        "bool": "bool",
        "int64_t": "i64",
        "uint64_t": "u64",
        "int32_t": "i32",
        "uint32_t": "u32",
        "int16_t": "i16",
        "uint16_t": "u16",
        "int8_t": "i8",
        "uint8_t": "u8",
        "string": "string",
    }
    if text in basic:
        return basic[text]
    return "custom"


def rust_return_shape(rust_type: str) -> str | None:
    text = unwrap_result_type(rust_type)
    text = re.sub(r"\s+", "", text)
    if text == "()":
        return "unit"
    if text.startswith("Vec<") or text.startswith("FlatSet<"):
        return "vec"
    if text.startswith("Option<"):
        return "option"
    if text.startswith(("BTreeMap<", "HashMap<")):
        return "map"
    if text in ("VariantObject",) or text.endswith("::VariantObject"):
        return "object"
    if text == "Variant" or text.endswith("::Variant"):
        return "variant"
    if text.startswith("bool"):
        return "bool"
    for prefix in ("i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8"):
        if text.startswith(prefix):
            return prefix
    if text.startswith("String"):
        return "string"
    return "custom"


def rust_branch_arity(branch: str) -> int:
    indices: list[int] = []
    for pattern, base in [
        (r"args\.get\((\d+)\)", 1),
        (r"args\[(\d+)\]", 1),
        (r"arg\((\d+),\s*args\)", 1),
        (r"\b(?:text|number)\((\d+)\)", 1),
        (r"\barg\((\d+)\)", 1),
    ]:
        indices.extend(int(value) + base for value in re.findall(pattern, branch))
    if "args.first()" in branch:
        indices.append(1)
    return max(indices) if indices else 0


def rust_match_arities(segment: str) -> dict[str, int]:
    matches = list(re.finditer(r'^\s*"([a-z0-9_]+)"\s*=>', segment, re.M))
    result: dict[str, int] = {}
    for index, match in enumerate(matches):
        end = matches[index + 1].start() if index + 1 < len(matches) else len(segment)
        result[match.group(1)] = rust_branch_arity(segment[match.end():end])
    return result


def database_arities(dispatch: str) -> dict[str, int]:
    result: dict[str, int] = {}
    for match in re.finditer(r'^\s*"([a-z0-9_]+)"\s*=>\s*[a-z0-9_]+\[([^\]]*)\]', dispatch, re.M):
        params = match.group(2)
        result[match.group(1)] = len(split_top_level(params))
    return result


def main() -> int:
    cpp: dict[str, list[str]] = {}
    for path in CPP_FILES:
        cpp.update(parse_fc_api(path))

    api_rs = (ROOT / "crates/app/app-core/src/api.rs").read_text()
    database_rs = (ROOT / "crates/app/app-core/src/database_api.rs").read_text()
    rpc_rs = (ROOT / "crates/programs/node-witness/src/rpc.rs").read_text()
    debug_api_rs = (ROOT / "crates/plugins/plugin-debug-witness/src/debug_api.rs").read_text()
    docs_rs = (ROOT / "crates/wallet/wallet-api/src/api_documentation.rs").read_text()
    cli_rs = (ROOT / "crates/wallet/wallet-cli/src/cli.rs").read_text()

    app_classes = {
        "history_api": "HistoryApi",
        "block_api": "BlockApi",
        "network_broadcast_api": "NetworkBroadcastApi",
        "network_node_api": "NetworkNodeApi",
        "crypto_api": "CryptoApi",
        "asset_api": "AssetApi",
        "orders_api": "OrdersApi",
        "custom_operations_api": "CustomOperationsApi",
        "dummy_api": "DummyApi",
    }
    rust: dict[str, set[str]] = {}
    for api_name, class_name in app_classes.items():
        segment = between(api_rs, f"impl {class_name} {{", "\nimpl ")
        rust[api_name] = arms(segment)
    rust["login_api"] = arms(between(rpc_rs, "fn call_login(", "\nimpl ApiSetDispatcher"))
    database_dispatch = between(database_rs, "pub fn call_method_with(", "\n#[cfg(test)]")
    rust["database_api"] = arms(database_dispatch) | set(
        re.findall(r'method == "([a-z0-9_]+)"', database_dispatch)
    )
    rust["debug_api"] = arms(between(debug_api_rs, "pub fn call_method(", "\n#[cfg(test)]"))
    rust["wallet_api"] = set(re.findall(r'^\s*\("([a-z0-9_]+)",', docs_rs, re.M))

    wallet_cli = arms(between(cli_rs, "match command.name.as_str() {", "\n    /// Format a value"))
    failures: list[str] = []
    total_cpp = 0
    total_rust = 0

    for full_name, methods in sorted(cpp.items()):
        short = full_name.rsplit("::", 1)[-1]
        if short not in rust:
            continue
        cpp_set = set(methods)
        rust_set = rust[short]
        total_cpp += len(cpp_set)
        total_rust += len(rust_set)
        missing = sorted(cpp_set - rust_set)
        extra = sorted(rust_set - cpp_set)
        print(
            f"{short:28} C++ {len(cpp_set):3}  Rust {len(rust_set):3}  "
            f"missing {len(missing):2}  extra {len(extra):2}"
        )
        if missing:
            failures.append(f"{short} missing: {', '.join(missing)}")
            print(f"  MISSING: {', '.join(missing)}")
        if extra:
            print(f"  extra:   {', '.join(extra)}")

    class_texts = class_bodies(CPP_FILES)
    arity_errors: list[str] = []

    def check_arity(
        api: str,
        rust_arities: dict[str, int],
        rust_segments: dict[str, str] | None = None,
    ) -> None:
        declarations = cpp_declarations_for(class_texts, api)
        for method in cpp.get("graphene::app::" + api, cpp.get("graphene::debug_witness::" + api, [])):
            if method not in rust_arities:
                continue
            params = declarations.get(method, [])
            expected = len(params)
            required = sum(1 for _, has_default in params if not has_default)
            actual = rust_arities[method]
            if expected and not (required <= actual <= expected):
                arity_errors.append(
                    f"{api}.{method}: C++ arity {expected} (required {required}), "
                    f"Rust dispatch {actual}"
                )
            elif expected and required == expected and actual != expected:
                arity_errors.append(
                    f"{api}.{method}: C++ arity {expected}, Rust dispatch {actual}"
                )
            if rust_segments and method in rust_segments:
                branch = rust_segments[method]
                for index_text in re.findall(r"args\[(\d+)\]", branch):
                    index = int(index_text)
                    if required <= index < expected:
                        arity_errors.append(
                            f"{api}.{method}: optional argument {index} is read with "
                            "panicking args[index] instead of a default-aware accessor"
                        )

    for api_name, class_name in app_classes.items():
        segment = between(api_rs, f"impl {class_name} {{", "\nimpl ")
        check_arity(api_name, rust_match_arities(segment), rust_branch_segments(segment))
    login_dispatch = between(rpc_rs, "fn call_login(", "\nimpl ApiSetDispatcher")
    check_arity("login_api", rust_match_arities(login_dispatch), rust_branch_segments(login_dispatch))
    debug_dispatch = between(debug_api_rs, "pub fn call_method(", "\n#[cfg(test)]")
    check_arity("debug_api", rust_match_arities(debug_dispatch), rust_branch_segments(debug_dispatch))
    database_dispatch = between(database_rs, "pub fn call_method_with(", "\n#[cfg(test)]")
    check_arity("database_api", database_arities(database_dispatch), rust_branch_segments(database_dispatch))

    # Wallet documentation signatures must carry the C++ parameter count.
    doc_arity_errors: list[str] = []
    wallet_declarations = cpp_declarations_for(class_texts, "wallet_api")
    for name, params in re.findall(r'\("([a-z0-9_]+)",\s*"[^"]*?\(([^)]*)\)"', docs_rs):
        if name not in cpp.get("graphene::wallet::wallet_api", []):
            continue
        expected = len(wallet_declarations.get(name, []))
        actual = len(split_top_level(params))
        if expected and expected != actual:
            doc_arity_errors.append(f"wallet_api.{name}: C++ arity {expected}, documented {actual}")
    arity_errors.extend(doc_arity_errors)

    # Callback parameters must be first in C++ and converted as callbacks in
    # Rust, never parsed as ordinary data values.
    database_declarations = cpp_declarations_for(class_texts, "database_api")
    callback_errors: list[str] = []
    callback_names = {
        "graphene::app::database_api": database_declarations,
        "graphene::app::network_broadcast_api": cpp_declarations_for(
            class_texts, "network_broadcast_api"
        ),
    }
    for full_api, declarations in callback_names.items():
        for method, params in declarations.items():
            callback_positions = [
                index
                for index, (param, _) in enumerate(params)
                if "callback" in param or "std::function" in param or "function<" in param
            ]
            if not callback_positions:
                continue
            if method not in cpp.get(full_api, []):
                continue
            if callback_positions[0] != 0:
                callback_errors.append(
                    f"{full_api.rsplit('::', 1)[-1]}.{method}: callback is at "
                    f"position {callback_positions[0]}, expected first"
                )
            if full_api.endswith("database_api"):
                branch = rust_branch_segments(database_dispatch).get(method, "")
                if "callback_arg(args.first()" not in branch:
                    callback_errors.append(
                        f"database_api.{method}: Rust dispatch does not convert "
                        "the first argument as a callback"
                    )
            elif full_api.endswith("network_broadcast_api"):
                special = between(
                    rpc_rs,
                    'if method_name == "broadcast_transaction_with_callback"',
                    "\n                } else {",
                )
                if not re.search(r"args\s*\.\s*first\(\)", special) or "self.callback(callback_id)" not in special:
                    callback_errors.append(
                        "network_broadcast_api.broadcast_transaction_with_callback: "
                        "Rust dispatcher does not convert the first argument as a callback"
                    )

    # The public API signatures must reflect the C++ return shape (void -> (),
    # vector -> Vec, variant_object -> VariantObject, and so on).
    return_errors: list[str] = []
    return_shape_classes = {
        "history_api": "HistoryApi",
        "block_api": "BlockApi",
        "network_broadcast_api": "NetworkBroadcastApi",
        "network_node_api": "NetworkNodeApi",
        "crypto_api": "CryptoApi",
        "asset_api": "AssetApi",
        "orders_api": "OrdersApi",
        "custom_operations_api": "CustomOperationsApi",
        "dummy_api": "DummyApi",
    }
    for api_name, class_name in return_shape_classes.items():
        segment = between(api_rs, f"impl {class_name} {{", "\nimpl ")
        rust_returns = rust_fn_returns(segment)
        for method in cpp.get("graphene::app::" + api_name, []):
            if method not in rust_returns:
                continue
            cpp_type = cpp_return_type(class_texts, api_name, method)
            expected_shape = cpp_return_shape(cpp_type)
            actual_shape = rust_return_shape(rust_returns[method])
            if expected_shape is None:
                continue
            if expected_shape == "custom":
                if actual_shape == "unit":
                    return_errors.append(
                        f"{api_name}.{method}: C++ returns {cpp_type!r} but Rust returns ()"
                    )
            elif expected_shape != actual_shape:
                return_errors.append(
                    f"{api_name}.{method}: C++ return {cpp_type!r} maps to {expected_shape}, "
                    f"Rust signature is {rust_returns[method]!r} ({actual_shape})"
                )

    # Error mapping: parameter conversion errors are invalid params (-32602),
    # FC_ASSERT failures keep assert_exception (10).
    error_mapping_errors: list[str] = []
    api_error_text = between(rpc_rs, "pub fn api_error(", "\n}")
    for api_variant, rpc_variant in [
        ("ApiError::Assert", "RpcError::Assert"),
        ("ApiError::Variant", "RpcError::Variant"),
        ("ApiError::NotImplemented", "RpcError::NotPorted"),
    ]:
        if api_variant not in api_error_text or rpc_variant not in api_error_text:
            error_mapping_errors.append(
                f"api_error does not map {api_variant} to {rpc_variant}"
            )
    state_rs = (ROOT / "crates/platform/platform-net/src/rpc/state.rs").read_text()
    if "ASSERT_EXCEPTION_CODE: i64 = 10" not in state_rs:
        error_mapping_errors.append("ASSERT_EXCEPTION_CODE is not 10")
    if not re.search(r"RpcError::Assert\(_\)\s*=>\s*ASSERT_EXCEPTION_CODE", state_rs):
        error_mapping_errors.append("RpcError::Assert does not use assert_exception code")
    if not re.search(
        r"RpcError::InvalidParams\(_\)\s*\|\s*RpcError::Variant\(_\)\s*=>\s*-32602",
        state_rs,
    ):
        error_mapping_errors.append("RpcError::Variant/InvalidParams do not use -32602")
    if "fn next_arg" in database_rs:
        next_arg_text = between(database_rs, "fn next_arg", "\n}")
        if "ApiError::Variant" not in next_arg_text:
            error_mapping_errors.append("next_arg does not map conversion errors to ApiError::Variant")
    for helper in ("callback_arg", "bool_arg"):
        if f"fn {helper}" in database_rs:
            helper_text = between(database_rs, f"fn {helper}", "\n}")
            if "ApiError::assert" in helper_text:
                error_mapping_errors.append(
                    f"{helper} maps a parameter type error to assert_exception instead of invalid params"
                )

    arity_errors.extend(callback_errors)
    arity_errors.extend(return_errors)
    arity_errors.extend(error_mapping_errors)
    if arity_errors:
        print("ARITY MISMATCHES:")
        for error in arity_errors:
            print(f"  {error}")
        failures.extend(arity_errors)
    else:
        print(
            "parameter arity, optional tails, callback positions, return shapes "
            "and error codes match C++ declarations"
        )

    wallet_missing_cli = sorted(rust["wallet_api"] - wallet_cli)
    if wallet_missing_cli:
        failures.append(f"wallet CLI dispatch missing: {', '.join(wallet_missing_cli)}")
        print(f"wallet CLI dispatch missing: {', '.join(wallet_missing_cli)}")
    else:
        print("wallet CLI dispatch covers every documented wallet method")
    check_names = ["login_api", "database_api", "debug_api", "wallet_api"]
    for name in check_names:
        if not any(full.rsplit("::", 1)[-1] == name for full in cpp):
            failures.append(f"C++ table {name} was not parsed")

    if failures:
        print("\nAPI PARITY FAILED:")
        for failure in failures:
            print(f"  {failure}")
        return 1
    print(f"\nAPI parity OK: {total_cpp} C++ methods checked across {len(cpp)} API tables")
    return 0


if __name__ == "__main__":
    sys.exit(main())
