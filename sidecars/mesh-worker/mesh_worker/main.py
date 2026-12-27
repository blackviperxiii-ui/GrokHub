"""Line-delimited stdio JSON-RPC 2.0 server for nyx-mesh-worker."""

from __future__ import annotations

import json
import signal
import sys
import traceback
from typing import Any

from .cad_brep import compile_brep, probe_build123d
from .ops import check_mesh, inspect_mesh, plane_split_mesh, repair_mesh
from .split_fit import K2_PLUS_VOLUME_MM, split_to_fit


def _send(obj: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def _tuple3(value: Any, default: tuple[float, float, float]) -> tuple[float, float, float]:
    if value is None:
        return default
    if not isinstance(value, (list, tuple)) or len(value) != 3:
        raise ValueError("expected a 3-element numeric array")
    return (float(value[0]), float(value[1]), float(value[2]))


def _dispatch(method: str, params: dict[str, Any]) -> tuple[Any, bool]:
    if method == "ping":
        return {"ok": True}, False
    if method == "shutdown":
        return {"ok": True}, True
    if method == "inspect":
        return (
            inspect_mesh(
                params["path"],
                build_volume_mm=_tuple3(params.get("build_volume_mm"), (250.0, 250.0, 250.0)),
                overhang_deg=float(params.get("overhang_deg", 45.0)),
            ),
            False,
        )
    if method == "repair":
        return (
            repair_mesh(
                params["input_path"],
                params["output_path"],
                build_volume_mm=_tuple3(params.get("build_volume_mm"), (250.0, 250.0, 250.0)),
                overhang_deg=float(params.get("overhang_deg", 45.0)),
            ),
            False,
        )
    if method == "plane_split":
        return (
            plane_split_mesh(
                params["input_path"],
                params["output_dir"],
                plane_origin=_tuple3(params["plane_origin"], (0.0, 0.0, 0.0)),
                plane_normal=_tuple3(params["plane_normal"], (0.0, 0.0, 1.0)),
                add_dowels=bool(params.get("add_dowels", True)),
                dowel_diameter_mm=float(params.get("dowel_diameter_mm", 4.0)),
                dowel_depth_mm=float(params.get("dowel_depth_mm", 6.0)),
                dowel_clearance_mm=float(params.get("dowel_clearance_mm", 0.2)),
                dowel_count=int(params.get("dowel_count", 2)),
                file_format=str(params.get("format", "stl")),
                build_volume_mm=_tuple3(params.get("build_volume_mm"), (250.0, 250.0, 250.0)),
                overhang_deg=float(params.get("overhang_deg", 45.0)),
            ),
            False,
        )
    if method == "split_to_fit":
        return (
            split_to_fit(
                params["input_path"],
                params["output_dir"],
                build_volume_mm=_tuple3(params.get("build_volume_mm"), K2_PLUS_VOLUME_MM),
                add_dowels=bool(params.get("add_dowels", True)),
                dowel_diameter_mm=float(params.get("dowel_diameter_mm", 4.0)),
                dowel_depth_mm=float(params.get("dowel_depth_mm", 6.0)),
                dowel_clearance_mm=float(params.get("dowel_clearance_mm", 0.2)),
                dowel_count=int(params.get("dowel_count", 2)),
                file_format=str(params.get("format", "stl")),
                overhang_deg=float(params.get("overhang_deg", 45.0)),
            ),
            False,
        )
    if method == "check":
        return (
            check_mesh(
                params["path"],
                build_volume_mm=_tuple3(params.get("build_volume_mm"), (250.0, 250.0, 250.0)),
                overhang_deg=float(params.get("overhang_deg", 45.0)),
            ),
            False,
        )
    if method == "cad_capabilities":
        return probe_build123d(), False
    if method == "compile_brep":
        raw_params = params.get("params")
        if raw_params is not None and not isinstance(raw_params, dict):
            raise ValueError("params must be an object")
        return (
            compile_brep(
                params["script"],
                params["stl_path"],
                step_path=params.get("step_path"),
                params=raw_params,
                tolerance_mm=float(params.get("tolerance_mm", 0.05)),
                angular_tolerance_deg=float(params.get("angular_tolerance_deg", 5.0)),
            ),
            False,
        )
    raise KeyError(f"unknown method: {method}")


def main() -> int:
    stopping = False

    def _handle_stop(_signum: int, _frame: Any) -> None:
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, _handle_stop)
    signal.signal(signal.SIGINT, _handle_stop)

    _send({"jsonrpc": "2.0", "method": "ready", "params": {"version": "0.1.0"}})

    for line in sys.stdin:
        if stopping:
            break
        raw = line.strip()
        if not raw:
            continue
        req_id: Any = None
        try:
            msg = json.loads(raw)
            if not isinstance(msg, dict):
                raise ValueError("request must be a JSON object")
            req_id = msg.get("id")
            method = msg.get("method")
            params = msg.get("params") or {}
            if not isinstance(method, str):
                raise ValueError("missing method string")
            if not isinstance(params, dict):
                raise ValueError("params must be an object")
            result, should_stop = _dispatch(method, params)
            if req_id is not None:
                _send({"jsonrpc": "2.0", "id": req_id, "result": result})
            if should_stop:
                break
        except KeyError as exc:
            if req_id is not None:
                _send(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {"code": -32601, "message": str(exc)},
                    }
                )
        except Exception as exc:  # noqa: BLE001
            if req_id is not None:
                _send(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {"code": -32000, "message": str(exc)},
                    }
                )
            else:
                sys.stderr.write(traceback.format_exc() + "\n")
                sys.stderr.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
