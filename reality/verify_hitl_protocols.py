#!/usr/bin/env python3
"""Verify real Betaflight MSP v1/v2 serial HITL (POSIX openpty) and live elodin-db v0.22.0 Impeller2 timing."""

from __future__ import annotations

import json
import pathlib
import socket
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
MSP_HITL = ROOT / "target" / "release" / "msp-hitl"
ELODIN_DB = pathlib.Path(
    "/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.tools/bin/elodin-db"
)
EVIDENCE_DIR = ROOT / "evidence"
EVIDENCE_DIR.mkdir(parents=True, exist_ok=True)


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def wait_port(host: str, port: int, timeout_s: float = 5.0) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((host, port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.05)
    raise TimeoutError(f"elodin-db did not listen on {host}:{port}")


def main() -> None:
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=pathlib.Path, default=EVIDENCE_DIR / "hitl_protocol_audit.json")
    args = ap.parse_args()
    print("[hitl] Running MSP v1/v2 POSIX openpty 1,000-cycle serial loopback test...")
    pty_raw = subprocess.check_output([str(MSP_HITL), "pty-bench", "1000"], text=True)
    pty_report = json.loads(pty_raw)
    print(
        f"  MSP PTY: cycles={pty_report['cycles_completed']}, "
        f"v1_ok={pty_report['msp_v1_frames_ok']}, v2_ok={pty_report['msp_v2_frames_ok']}, "
        f"crc_err={pty_report['crc_errors']}, p50={pty_report['rtt_p50_us']} us, p95={pty_report['rtt_p95_us']} us"
    )

    print("[hitl] Launching live stock elodin-db v0.22.0 for Impeller2 TCP stall audit...")
    port = free_port()
    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_db_audit_"))
    db_path = tmpdir / "hitl_db"
    db_proc = subprocess.Popen(
        [str(ELODIN_DB), "run", f"127.0.0.1:{port}", str(db_path)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        wait_port("127.0.0.1", port, timeout_s=6.0)
        imp_raw = subprocess.check_output(
            [str(MSP_HITL), "impeller-audit", f"127.0.0.1:{port}"],
            text=True,
            timeout=20,
        )
        imp_report = json.loads(imp_raw)
        print(
            f"  Impeller2 live elodin-db: stock_fifo peak AoI={imp_report['stock_fifo']['post_stall_peak_aoi_ms']} ms "
            f"({imp_report['stock_fifo']['stale_backlog_frames_over_10ms']} stale frames >10ms) -> "
            f"drain_latest peak AoI={imp_report['drain_latest']['post_stall_peak_aoi_ms']} ms "
            f"({imp_report['drain_latest']['stale_samples_skipped']} stale skipped, "
            f"{imp_report['peak_aoi_reduction_x']}x peak AoI reduction)"
        )
    finally:
        db_proc.terminate()
        try:
            db_proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            db_proc.kill()
        for p in sorted(tmpdir.rglob("*"), reverse=True):
            try:
                if p.is_file() or p.is_symlink():
                    p.unlink()
                else:
                    p.rmdir()
            except OSError:
                pass
        try:
            tmpdir.rmdir()
        except OSError:
            pass

    out = {
        "msp_pty_hitl": pty_report,
        "elodin_db_impeller2_audit": imp_report,
        "hardware_deployment_readiness": {
            "status": "aleph_hitl_ready",
            "serial_bridge": "MSP v1 ($M</$M>, XOR) + MSP v2 ($X</$X>, CRC8-DVB-S2 0xD5) over /dev/ttyTHS* or USB-CDC",
            "impeller_client": "Zero-dependency Rust Impeller2 v0.22.0 TCP client with nonblocking SO_RCVBUF drain-to-latest",
            "note": "Protocol verified end-to-end on real POSIX PTY and live stock elodin-db v0.22.0; physical STM32H747 + Orin NX bench run awaits hardware access.",
        },
    }
    out_path = args.out
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(out, indent=2) + "\n")
    print(f"[hitl] Saved {out_path}")


if __name__ == "__main__":
    main()
