"""Offline scorer. Interpret only a small bounded arithmetic language, never eval."""
import ast
import json
import operator
import sys
from pathlib import Path

BINARY = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul,
          ast.FloorDiv: operator.floordiv, ast.Mod: operator.mod}
COMPARE = {ast.Eq: operator.eq, ast.NotEq: operator.ne, ast.Lt: operator.lt,
           ast.LtE: operator.le, ast.Gt: operator.gt, ast.GtE: operator.ge}
CALL = {"min": min, "max": max, "abs": abs}


def arithmetic(node, n):
    def value(x):
        result = arithmetic(x, n)
        if type(result) is not int or result.bit_length() > 128:
            raise ValueError("outside integer bounds")
        return result

    if isinstance(node, ast.Name) and node.id == "n":
        return n
    if isinstance(node, ast.Constant) and type(node.value) is int:
        return node.value
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub):
        return -value(node.operand)
    if isinstance(node, ast.BinOp):
        a, b = value(node.left), value(node.right)
        if isinstance(node.op, ast.Pow) and 0 <= b <= 30:
            return a ** b
        return BINARY[type(node.op)](a, b)
    if isinstance(node, ast.IfExp):
        return value(node.body if arithmetic(node.test, n) else node.orelse)
    if isinstance(node, ast.Compare) and len(node.ops) == 1:
        return COMPARE[type(node.ops[0])](value(node.left), value(node.comparators[0]))
    if (isinstance(node, ast.Call) and isinstance(node.func, ast.Name)
            and not node.keywords):
        return CALL[node.func.id](*(value(arg) for arg in node.args))
    raise ValueError("unsupported expression")


CASES = [*range(-100, 101), -1000000, -999995, 999984, 999995, 1000000]
EXPECTED = {
    "cents": lambda n: (-1 if n < 0 else 1) * ((abs(n) + 5) // 10),
    "page": lambda n: 0 if n < 0 else 1 + n // 24,
    "delay": lambda n: 0 if n <= 0 else (125, 250, 500, 1000, 2000)[n-1] if n <= 5 else 3000,
}


def score(answer):
    results = {}
    for name, reference in EXPECTED.items():
        try:
            expr = answer[name]
            if not isinstance(expr, str) or len(expr) > 512:
                raise ValueError("invalid body")
            tree = ast.parse(expr, mode="eval").body
            if len(list(ast.walk(tree))) > 100:
                raise ValueError("too complex")
            misses = 0
            for n in CASES:
                got = arithmetic(tree, n)
                misses += int(type(got) is not int or got != reference(n))
            results[name] = misses
        except (ArithmeticError, KeyError, ValueError, TypeError, SyntaxError, RecursionError):
            results[name] = "invalid"
    return results


if __name__ == "__main__":
    baseline = score(dict(cents="n//10", page="n//20", delay="n*250"))
    assert all(type(count) is int and count > 0 for count in baseline.values())
    print("original failures", baseline, "inputs per function", len(CASES))
    directory = Path(__file__).with_name("team-pair")
    usage = json.loads((directory / "usage.json").read_text())
    expected_files = {f"{provider}-{arm}.json" for provider in ("claude", "gemini")
                      for arm in ("full", "selected")}
    if len(usage) != 4 or {row["file"] for row in usage} != expected_files:
        sys.exit("Incomplete paired run")
    failed = False
    for row in usage:
        data = json.loads((directory / row["file"]).read_text())
        results = score(data)
        successes = sum(count == 0 for count in results.values())
        total = row["input"] + row["output"]
        ratio = round(total / successes, 1) if successes else "undefined"
        print(row["file"], results, "tokens/success", ratio)
        failed |= successes != len(EXPECTED)
    sys.exit(int(failed))
