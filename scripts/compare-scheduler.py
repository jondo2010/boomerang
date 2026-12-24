"""Compare sequential legacy and generated scheduler execution times."""
import argparse
import json
import math
import statistics
import sys
from pathlib import Path

CASES = [
    (payload, family, size)
    for payload in ("u64", "owned32", "move-only32")
    for family in ("chain", "fanout")
    for size in (4, 16)
]
GENERATED = {f"{p}/{f}/{n}/execution": (p, f, n) for p, f, n in CASES}
SEQUENTIAL = {f"{p}/legacy/sequential/{f}/{n}/execution": (p, f, n) for p, f, n in CASES}


def read_cases(root: Path, legacy: bool) -> dict[tuple[str, str, int], float]:
    expected = SEQUENTIAL if legacy else GENERATED
    cases = {}
    for path in root.glob("**/new/benchmark.json"):
        try:
            identity = json.loads(path.read_text())["full_id"]
            if legacy and identity in GENERATED:
                continue
            if identity not in expected:
                raise ValueError(f"unexpected benchmark {identity!r}")
            key = expected[identity]
            if key in cases:
                raise ValueError(f"duplicate benchmark {identity}")
            estimates = json.loads(path.with_name("estimates.json").read_text())
            mean = estimates["mean"]["point_estimate"]
            if type(mean) not in (float, int) or not math.isfinite(mean) or mean <= 0:
                raise ValueError(f"invalid mean for {identity}: {mean!r}")
            cases[key] = float(mean)
        except (KeyError, TypeError, ValueError, OverflowError) as error:
            raise ValueError(f"{path}: {error}") from error
    missing = [name for name, key in expected.items() if key not in cases]
    if missing:
        raise ValueError(f"{root} lacks {', '.join(missing)}")
    return cases


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args(argv)
    try:
        base = read_cases(args.base, legacy=True)
        candidate = read_cases(args.candidate, legacy=False)
        ratios = {key: candidate[key] / base[key] for key in CASES}
        if any(not math.isfinite(r) or r <= 0 for r in ratios.values()):
            raise ValueError("ratio outside numeric range")
    except (OSError, ValueError) as error:
        print(f"invalid evidence: {error}", file=sys.stderr)
        return 2

    print("case base_ns candidate_ns decision ratio")
    for key, ratio in ratios.items():
        name = "/".join(map(str, key))
        decision = "PASS" if ratio <= 1.10 else "FAIL"
        print(name, base[key], candidate[key], decision, ratio)
    print("geometric mean", statistics.geometric_mean(ratios.values()))
    return int(max(ratios.values()) > 1.10)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
