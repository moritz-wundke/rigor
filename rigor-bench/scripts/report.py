#!/usr/bin/env python3
"""Aggregates rigor-bench JSON results into Markdown & CSV summaries."""

import argparse
import csv
import json
import statistics
from collections import defaultdict
from pathlib import Path


def summarize(results):
    by_arm = defaultdict(list)
    for row in results:
        by_arm[row["arm"]].append(row)

    summaries = []
    for arm, rows in sorted(by_arm.items()):
        total = len(rows)
        passed = [r for r in rows if r["passed_oracle"]]
        pass_rate = (len(passed) / total * 100.0) if total else 0.0
        avg_attempts = sum(r["attempts"] for r in rows) / total if total else 0.0
        escalations = sum(1 for r in rows if r["escalated_to_frontier"])
        esc_pct = (escalations / total * 100.0) if total else 0.0
        total_cost = sum(r["estimated_cost_usd"] for r in rows)
        cost_per_1k = (total_cost / len(passed) * 1000.0) if passed else float("inf")
        overheads = [r["rigor_overhead_us"] for r in rows]
        p50_overhead = statistics.median(overheads) if overheads else 0.0

        summaries.append({
            "arm": arm,
            "tasks": total,
            "passed": len(passed),
            "pass_rate_pct": round(pass_rate, 1),
            "avg_attempts": round(avg_attempts, 2),
            "escalation_pct": round(esc_pct, 1),
            "cost_per_1k_verified_usd": round(cost_per_1k, 4) if passed else None,
            "p50_overhead_us": round(p50_overhead, 1),
        })
    return summaries


def main():
    parser = argparse.ArgumentParser(description="Render rigor-bench summary report")
    parser.add_argument("input", type=Path, help="Path to rigor-bench JSON output")
    parser.add_argument("--csv", type=Path, default=None, help="Optional CSV output path")
    args = parser.parse_args()

    results = json.loads(args.input.read_text(encoding="utf-8"))
    rows = summarize(results)

    print("| Arm | Tasks | Pass Rate | Avg Attempts | Escalation % | Cost / 1k Verified (USD) | p50 Overhead (µs) |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for r in rows:
        cost_str = f"${r['cost_per_1k_verified_usd']:.4f}" if r["cost_per_1k_verified_usd"] is not None else "N/A"
        print(
            f"| {r['arm']} | {r['tasks']} | {r['pass_rate_pct']}% | "
            f"{r['avg_attempts']} | {r['escalation_pct']}% | {cost_str} | {r['p50_overhead_us']} |"
        )

    if args.csv is not None and rows:
        with args.csv.open("w", newline="", encoding="utf-8") as fh:
            writer = csv.DictWriter(fh, fieldnames=list(rows[0].keys()))
            writer.writeheader()
            writer.writerows(rows)


if __name__ == "__main__":
    main()
