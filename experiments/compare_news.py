#!/usr/bin/env python3
"""Compare a closed cold recording against the same market events with news replaced by ticks.

Usage: python3 experiments/compare_news.py runs/RUN [--binary target/release/semantic-leverage-engine]
Requires Python 3.11+. Prints JSON to stdout. Only temporary copies are modified.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import tomllib


MODES = ("Technical", "Semantic", "Combined")
DEFAULT_BINARY = Path(__file__).resolve().parents[1] / "target/release/semantic-leverage-engine"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_header(tape):
    with tape.open("rb") as stream:
        header = json.loads(stream.readline())
    require(header.keys() == {"format", "engine_version", "configuration"} and header["format"] == 1,
            "a format-1 cold recording without a training seed or other initial state is required")
    saved_config = tape.parent / "config.toml"
    if saved_config.exists():
        require(saved_config.read_bytes() == header["configuration"].encode(),
                "saved run configuration and recording header differ")
    audit = tape.parent / "events.jsonl"
    if audit.exists():
        with audit.open("rb") as stream:
            session = json.loads(stream.readline())
        data = session["data"]
        require(session["kind"] == "session" and data["recording"] and data["paper_only"]
                and data["resumed_from"] is None and data["warm_start"] is None,
                "session audit is not a recorded cold paper run")
    return header


def change_config(text, news_off, min_samples):
    """Edit the two scalar lines used in engine configs, then validate the entire parsed tree."""
    expected = tomllib.loads(text)
    require(isinstance(expected["news"]["enabled"], bool) and type(expected["min_samples"]) is int,
            "missing or invalid news.enabled/min_samples")
    updates = {}
    if news_off:
        expected["news"]["enabled"] = False
        updates[("news", "enabled")] = "false"
    if min_samples is not None:
        expected["min_samples"] = min_samples
        updates[("", "min_samples")] = str(min_samples)
    section = ""
    output = []
    replaced = set()
    for line in text.splitlines(keepends=True):
        table = re.fullmatch(r"\s*\[([^\[\]]+)\]\s*(?:#.*)?", line.rstrip("\r\n"))
        if table:
            section = table.group(1).strip()
        match = re.fullmatch(r"(\s*(\w+)\s*=\s*)(true|false|[0-9_]+)(\s*(?:#[^\r\n]*)?)(\r?\n)?",
                             line)
        if match and (key := (section, match[2])) in updates:
            require(key not in replaced, f"duplicate scalar {key}")
            replaced.add(key)
            line = match[1] + updates[key] + match[4]
            if match[5]:
                line += match[5]
        output.append(line)
    result = "".join(output)
    require(replaced == updates.keys() and tomllib.loads(result) == expected,
            "cannot patch these scalar lines without changing other TOML settings")
    return result


def line_json(value):
    return json.dumps(value, separators=(",", ":"), allow_nan=False).encode() + b"\n"


def scan(tape, destination=None, *, header=None, news_off=False):
    """Clock and raw market-frame digests independently verify the ablation inputs."""
    clocks = hashlib.sha256()
    market = hashlib.sha256()
    neutral = hashlib.sha256()
    counts = dict.fromkeys(("market", "economic", "news_status", "tick"), 0)
    events = 0
    last = None
    with tape.open("rb") as src:
        src.readline()
        if destination:
            destination.write(line_json(header))
        for line in src:
            frame = json.loads(line)
            if frame["type"] == "end":
                require(frame["events"] == events and not src.read(1), "invalid recording footer")
                if destination:
                    destination.write(line)
                break
            require(frame["type"] == "event", "unexpected recording frame")
            clock = frame["clock_ms"]
            require(type(clock) is int and (last is None or last <= clock), "invalid event clock")
            last = clock
            clocks.update(struct.pack(">q", clock))
            kind = frame["event"]["kind"]
            counts[kind] += 1
            events += 1
            if kind == "market":
                market.update(line)
                neutral.update(line)
            else:
                # This also binds the positions of market frames among several
                # events sharing a clock. News and regular ticks have one encoding.
                neutral.update(line_json({"type": "event", "clock_ms": clock, "event": {"kind": "tick"}}))
            if destination:
                if news_off and kind in ("economic", "news_status"):
                    frame["event"] = {"kind": "tick"}
                    line = line_json(frame)
                destination.write(line)
        else:
            raise ValueError("recording has no completion footer")
    return {"events": events, "clocks_sha256": clocks.hexdigest(), "market_frames_sha256": market.hexdigest(),
            "news_neutral_trace_sha256": neutral.hexdigest(), "frame_counts": counts}


def variant(src, directory, name, original_header, original_stats, *, news_off, minimum):
    header = dict(original_header)
    header["configuration"] = change_config(header["configuration"], news_off, minimum)
    path = directory / (name + ".jsonl")
    with path.open("xb") as dst:
        scan(src, dst, header=header, news_off=news_off)
    expected = copy.deepcopy(original_stats)
    if news_off:
        counts = expected["frame_counts"]
        counts["tick"] += counts["economic"] + counts["news_status"]
        counts["economic"] = counts["news_status"] = 0
    require(scan(path) == expected, "transformation changed clocks, market input or event counts")
    return path


def replay(binary, tape, input_stats):
    process = subprocess.run([binary, "--replay", tape], check=True, stdout=subprocess.PIPE)
    report = json.loads(process.stdout)
    require(report["warm_start"] is None and report["recording"]["events"] == input_stats["events"],
            "replay initial state or number of events differs")
    r = report["result"]
    by_mode = {item["mode"]: item for item in r["evaluation"]}
    portfolios = {item["mode"]: item for item in r["portfolios"]}
    require(set(by_mode) == set(portfolios) == set(MODES), "missing portfolio or evaluation")
    arms = {}
    for mode in MODES:
        portfolio = portfolios[mode]
        scores = by_mode[mode]
        arms[mode] = {
            "portfolio": {k: portfolio[k] for k in ("balance", "equity", "trades", "wins", "fees",
                                                    "funding", "liquidations", "max_drawdown")},
            "all": scores["all"], "paired": scores["paired"], "vs_zero_drift": scores["vs_zero_drift"],
        }
    paired_n = arms["Technical"]["paired"]["count"]
    reference = r["baseline_evaluation"]
    require(all(v["paired"]["count"] == paired_n for v in arms.values())
            and reference["paired"]["count"] == paired_n, "paired score counts differ")
    return {
        "evaluation_engine_version": report["evaluation_engine_version"],
        "min_samples": r["calibration"]["min_samples"],
        "completed_windows": r["calibration"]["completed"],
        "retained_distinct_dominant_events": r["calibration"]["semantic_events"],
        "jointly_scored_windows": paired_n,
        "arms": arms, "zero_drift_reference": reference,
        "paired_brier_minus_technical": {
            mode: (arms[mode]["paired"]["brier"] - arms["Technical"]["paired"]["brier"]) if paired_n else None
            for mode in ("Semantic", "Combined")
        },
    }


def compare(tape, binary):
    original_hash = sha256(tape)
    binary_hash = sha256(binary)
    header = read_header(tape)
    config = tomllib.loads(header["configuration"])
    stats = scan(tape)
    require(config["news"]["enabled"] or not stats["frame_counts"]["economic"],
            "a news-disabled source contains Economic frames")
    primary = replay(binary, tape, stats)
    require(primary["min_samples"] == config["min_samples"], "original replay threshold differs")
    with tempfile.TemporaryDirectory(prefix="hebel-news-") as tmp:
        def pair(label, original, minimum=None):
            off_tape = variant(tape, Path(tmp), label + "-off", header, stats, news_off=True, minimum=minimum)
            off = replay(binary, off_tape, stats)
            require(off["retained_distinct_dominant_events"] == 0 and off["jointly_scored_windows"] == 0
                    and off["arms"]["Semantic"]["all"]["count"] == 0,
                    "news-off control retained semantic evidence")
            require(off["min_samples"] == original["min_samples"], "comparison thresholds differ")
            return {
                "recorded_news_input": original, "news_off_control": off,
                "recorded_minus_control": {
                    m: {"equity": original["arms"][m]["portfolio"]["equity"] - off["arms"][m]["portfolio"]["equity"],
                        "closed_trades": original["arms"][m]["portfolio"]["trades"] - off["arms"][m]["portfolio"]["trades"],
                        "scored_windows": original["arms"][m]["all"]["count"] - off["arms"][m]["all"]["count"]}
                    for m in MODES
                },
            }

        result = {
            "recording_path": str(tape), "recording_sha256": original_hash, "evaluation_binary_sha256": binary_hash,
            "recorded_config_sha256": hashlib.sha256(header["configuration"].encode()).hexdigest(),
            "recording_engine_version": header["engine_version"], "symbol": config["symbol"],
            "input_news_enabled": config["news"]["enabled"], "input": stats,
            "control": "Economic and NewsStatus replaced by Tick at the same clock, news.enabled=false.",
            "score_windows": "All-arm counts and Brier averages may use different windows across "
                             "replays. Within each replay, paired Brier differences use the same windows.",
            "primary": pair("primary", primary),
        }
        if primary["retained_distinct_dominant_events"] < 30 and primary["min_samples"] != 2:
            exploratory = variant(tape, Path(tmp), "exploratory", header, stats, news_off=False, minimum=2)
            result["exploratory_min_samples_2"] = pair("exploratory", replay(binary, exploratory, stats), 2)
            result["exploratory_reason"] = (
                "Fewer than 30 distinct dominant events retained. Both arms of this sensitivity comparison "
                "use min_samples=2 for matching and fill eligibility."
            )
    require(sha256(tape) == original_hash and sha256(binary) == binary_hash,
            "original recording or evaluation binary changed during replay")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path)
    parser.add_argument("--binary", type=Path, default=DEFAULT_BINARY)
    args = parser.parse_args()
    tape = args.recording.resolve()
    if tape.is_dir():
        tape /= "replay.jsonl"
    try:
        summary = compare(tape, args.binary.resolve())
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"compare_news: {error}\n")
    json.dump(summary, sys.stdout, ensure_ascii=False, allow_nan=False, indent=2)
    print()


if __name__ == "__main__":
    main()
