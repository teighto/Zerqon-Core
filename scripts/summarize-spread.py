"""Validate and summarize a completed view-8 mob run without publishing per-client data."""

import argparse
import json
import math
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def summarize(directory):
    def read(name):
        return json.loads((directory / name).read_text(encoding="utf-8-sig"))

    report = read("load.json")
    process = read("process.json")
    ready = read("ready.json")
    server = (directory / "server.log").read_text(encoding="utf-8-sig")
    require("Stopped cleanly" in server and process["client_exit"] == 0, "unclean shutdown")
    require(process["scenario"] == "spread" and process["view_distance"] == 8
            and process["spawn_mobs"] and process["build"] == "release", "unexpected process settings")
    clients = report.pop("clients")
    report.pop("endpoint")
    report.pop("profile")
    total = report["requested_clients"]
    spread = report["spread"]
    require(total == report["joined"] == process["clients"] == len(clients)
            == spread["loaded_clients"] == ready["clients"] and total > 0, "incomplete join")
    require(report["all_connections_closed"] and not any(report[k] for k in (
        "interrupted", "unexpected_disconnects", "failed_clients", "workload_incomplete_clients",
        "foreign_player_observed", "connection_close_errors")), "client error")
    require(not spread["errors"] and not spread["aborted"] and not spread["unexpected_chunk_packets"]
            and spread["movement_start_utc"] and spread["require_mobs"] and spread["visible_mobs_at_start"]
            and spread["mob_observers_at_start"] and spread["view_distance"] == 8, "invalid movement phase")
    require(spread["cache_before_movement"] == spread["required_cached_chunks"] == ready["cached_chunks"]
            and ready["view_distance"] == 8 and ready["chunks_per_client"] == 289, "cache check failed")
    require(all(c["chunks"] == 289 and c["terrain_ready"] and c["movement_packets"] > 0
                and c["connection_closed"] and not c["disconnect"] and not c["join_or_workload_failure"]
                and not c["close_error"] and not c["unexpected_chunk_packets"] for c in clients),
            "invalid session")
    points = len({tuple(c["spawn"]) for c in clients})
    require(points == math.ceil(total / 20) and len({c["name"] for c in clients}) == total,
            "unexpected group count or duplicate player")
    joins = sorted(c["latencies_ms"]["join"]["median"] for c in clients)
    moves = [c["movement_packets"] for c in clients]
    require(sum(moves) == spread["movement_packets"], "movement count mismatch")
    ticks = [line.partition(" INFO ")[2] for line in server.splitlines() if " INFO TPS " in line]
    replies = next(c["tps_replies"] for c in clients if c["name"] == "ZLoad263_00")
    require(ticks and replies, "no TPS records")
    report.update(
        process=process,
        join_percentiles_ms={str(i): joins[math.ceil(i * total / 100) - 1] for i in (50, 95, 99)},
        movement_packets=sum(moves),
        keepalive_replies=sum(c["keepalives_answered"] for c in clients),
        received_position_sync=sum(c["packets_received"].get("play:35", 0) for c in clients),
        received_relative_movement=sum(c["packets_received"].get(f"play:{kind}", 0)
                                       for c in clients for kind in (54, 55, 57)),
        received_head_rotation=sum(c["packets_received"].get("play:85", 0) for c in clients),
        min_moves_per_session=min(moves), max_moves_per_session=max(moves),
        min_max_excursion_blocks=min(c["max_excursion_blocks"] for c in clients),
        total_chunks=sum(c["chunks"] for c in clients),
        ready=ready, n_points=points, tick_samples=ticks[-14:], tps_replies=replies,
    )
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory containing load.json and server.log")
    parser.add_argument("output", type=Path, help="new summary JSON")
    args = parser.parse_args()
    report = summarize(args.directory)
    with args.output.open("x", encoding="utf-8", newline="\n") as out:
        json.dump(report, out, ensure_ascii=False, indent=2)
        out.write("\n")
    print(report["tick_samples"][-1])


if __name__ == "__main__":
    main()
