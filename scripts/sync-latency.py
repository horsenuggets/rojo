#!/usr/bin/env python3
"""Opt-in live Studio benchmark. Requires Python 3.8+, release Rojo and Studio.

Uses only the Python standard library. Run --self-test without launching Studio.
Driver protocol: __BRIDGE_URL__ expands to the token-prefixed HTTP base URL;
__TOKEN__ expands to the session marker. Results use case, success, elapsedMs.
Other result fields are preserved verbatim. No Studio or build runs in --self-test.
"""

import argparse
import base64
import copy
import hashlib
import json
import math
import os
import queue
import re
import secrets
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path, PurePosixPath
from unittest import mock


def bounded_path(root, relative):
    """Reject ambiguous paths and all symlinks, including dangling symlinks."""
    if (not isinstance(relative, str) or not relative or "\\" in relative
            or "\0" in relative or ":" in relative):
        raise ValueError("Expected a nonempty relative POSIX path.")
    parts = relative.split("/")
    if PurePosixPath(relative).is_absolute() or any(p in ("", ".", "..") for p in parts):
        raise ValueError("Path traversal and root operations are forbidden.")
    root = root.resolve()
    target = root
    for part in parts:
        target /= part
        if target.is_symlink():
            raise ValueError("Symlinks are forbidden.")
    target.resolve().relative_to(root)
    return target


def summarize(records):
    """Use nearest-rank p95; failed or malformed timings never enter distributions."""
    groups = {}
    for record in records:
        name = str(record.get("case", "unknown"))
        if record.get("direction"):
            name = str(record["direction"]) + "/" + name
        group = groups.setdefault(name, {"values": [], "settled": [], "failures": 0})
        value = record.get("elapsedMs")
        if (record.get("success") is True and type(value) in (int, float)
                and math.isfinite(value) and value >= 0):
            group["values"].append(value)
            settled = record.get("settledMs")
            if type(settled) in (int, float) and math.isfinite(settled) and settled >= value:
                group["settled"].append(settled)
        else:
            group["failures"] += 1
    result = {}
    for name, group in sorted(groups.items()):
        values = sorted(group["values"])
        result[name] = {
            "n": len(values), "failures": group["failures"],
            "medianMs": statistics.median(values) if values else None,
            "p95Ms": values[math.ceil(len(values) * 0.95) - 1] if values else None,
            "maxMs": max(values) if values else None,
            "within2000Ms": sum(value <= 2000 for value in values),
        }
        if group["settled"]:
            result[name].update({"settledN": len(group["settled"]),
                                 "medianSettledMs": statistics.median(group["settled"]),
                                 "maxSettledMs": max(group["settled"])})
    return result


def mutate(root, body):
    path = bounded_path(root, body["path"])
    operation = body["operation"]
    if operation == "write":
        if "contentBase64" in body:
            path.write_bytes(base64.b64decode(body["contentBase64"], validate=True))
        else:
            path.write_text(body["content"], encoding="utf-8")
    elif operation == "mkdir":
        path.mkdir(parents=True, exist_ok=True)
    elif operation == "remove":
        if path.is_dir():
            shutil.rmtree(path)
        else:
            path.unlink()
    elif operation in ("rename", "rename-script", "copy"):
        destination = bounded_path(root, body["destination"])
        if destination == path or path in destination.parents:
            raise ValueError("Destination must not be the source or inside it.")
        if operation in ("rename", "rename-script"):
            path.rename(destination)
            if operation == "rename-script":
                def sidecar(source, extension):
                    stem = source.stem
                    for suffix in (".server", ".client", ".legacy", ".plugin"):
                        if stem.endswith(suffix):
                            stem = stem[:-len(suffix)]
                            break
                    return source.with_name(stem + extension)
                for extension in (".meta.json", ".meta.jsonc"):
                    metadata = sidecar(path, extension)
                    if metadata.exists():
                        metadata.rename(sidecar(destination, extension))
        elif path.is_dir():
            if any(child.is_symlink() for child in path.rglob("*")):
                raise ValueError("Cannot copy a tree containing symlinks.")
            shutil.copytree(path, destination)
        else:
            shutil.copyfile(path, destination)
    else:
        raise ValueError("Unknown filesystem operation.")
    return {"success": True}


def wait_for(root, body, deadline, stop):
    started = time.monotonic()
    timeout = float(body.get("timeout", 60))
    if not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("Wait timeout must be positive and finite (seconds).")
    end = min(deadline, started + timeout)
    conditions = body.get("checks", [body])
    if not isinstance(conditions, list) or not 0 < len(conditions) <= 10000:
        raise ValueError("Expected a nonempty list of at most 10000 conditions.")
    for condition in conditions:
        bounded_path(root, condition["path"])
        if not isinstance(condition.get("exists", True), bool):
            raise ValueError("exists must be a boolean.")
    error = "Filesystem condition timed out."
    while not stop.is_set() and time.monotonic() < end:
        try:
            matches = True
            for condition in conditions:
                path = bounded_path(root, condition["path"])
                if path.exists() != condition.get("exists", True):
                    matches = False
                    break
                if "content" in condition or "contains" in condition:
                    text = path.read_text(encoding="utf-8")
                    if (("content" in condition and text != condition["content"]) or
                            ("contains" in condition and condition["contains"] not in text)):
                        matches = False
                        break
            if matches:
                return {"success": True, "elapsedMs": (time.monotonic() - started) * 1000}
        except (OSError, UnicodeError) as exc:
            error = str(exc)
        stop.wait(0.01)
    return {"success": False, "elapsedMs": (time.monotonic() - started) * 1000,
            "error": error}


def bridge(root, config, report, deadline, finished, stop):
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_GET(self):
            self.handle_request("GET")

        def do_POST(self):
            self.handle_request("POST")

        def handle_request(self, method):
            prefix = "/" + config["token"] + "/"
            if not self.path.startswith(prefix):
                self.send_error(404)
                return
            route = self.path[len(prefix):]
            try:
                body = {}
                if method == "POST":
                    self.connection.settimeout(10)
                    length = int(self.headers.get("Content-Length", "0"))
                    if not 0 < length <= 4 * 1024 * 1024:
                        raise ValueError("Expected a JSON object under 4 MiB.")
                    body = json.loads(self.rfile.read(length))
                    if not isinstance(body, dict):
                        raise ValueError("Expected a JSON object.")
                    json.dumps(body, allow_nan=False)
                if method == "GET" and route == "config":
                    response = config
                elif method == "POST" and route == "fs":
                    with lock:
                        response = mutate(root, body)
                elif method == "POST" and route == "read":
                    path = bounded_path(root, body["path"])
                    try:
                        response = {"exists": True,
                                    "contentBase64": base64.b64encode(path.read_bytes()).decode("ascii")}
                    except FileNotFoundError:
                        response = {"exists": False}
                elif method == "POST" and route == "wait":
                    response = wait_for(root, body, deadline, stop)
                elif method == "POST" and route == "result":
                    with lock:
                        report["records"].append(body)
                        print(json.dumps({key: body[key] for key in
                              ("case", "direction", "success", "elapsedMs", "error") if key in body}), flush=True)
                    response = {"success": True}
                elif method == "POST" and route == "finish":
                    with lock:
                        report["finish"] = body
                    response = {"success": True}
                else:
                    self.send_error(404)
                    return
                status = 200
            except (KeyError, OSError, TypeError, ValueError) as exc:
                status, response = 400, {"success": False, "error": str(exc)}
            encoded = json.dumps(response, allow_nan=False).encode("utf-8")
            try:
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(encoded)))
                self.end_headers()
                self.wfile.write(encoded)
                self.wfile.flush()
                if status == 200 and method == "POST" and route == "finish":
                    finished.set()
            except (BrokenPipeError, ConnectionResetError):
                pass

    return ThreadingHTTPServer(("127.0.0.1", 0), Handler)


def fixture(directory, size, token, plugin_project):
    content = directory / "content"
    left = content / "Left"
    (left / "Move").mkdir(parents=True)
    (content / "Right").mkdir()
    (left / "Source.luau").write_text("return 0\n", encoding="utf-8")
    for name, model in (
        ("Value", {"className": "StringValue", "properties": {"Value": "baseline"}}),
        ("Part", {"className": "Part", "properties": {"Anchored": True}}),
    ):
        (left / (name + ".model.json")).write_text(json.dumps(model), encoding="utf-8")
    for index in range(1, size + 1):
        (left / "Move" / f"Item{index:05d}.luau").write_text(
            f"return {index}\n", encoding="utf-8")
    project = {"name": "SyncLatencyLab", "tree": {
        "$className": "DataModel",
        "HttpService": {"$className": "HttpService", "$properties": {"HttpEnabled": True}},
        "ReplicatedStorage": {
            "$className": "ReplicatedStorage", "$ignoreUnknownInstances": True,
            "SyncLatencyLab": {"$path": str(content)},
            "SyncLatencyToken": {"$className": "StringValue", "$properties": {"Value": token}},
        },
    }}
    served = directory / "served.project.json"
    served.write_text(json.dumps(project), encoding="utf-8")
    built = copy.deepcopy(project)
    built["tree"]["ReplicatedStorage"]["Rojo"] = {"$path": str(plugin_project)}
    build = directory / "build.project.json"
    build.write_text(json.dumps(built), encoding="utf-8")
    return content, served, build


def spawn(command, name, logs, threads, ports=None):
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True, errors="replace")

    def drain(stream, label):
        for line in stream:
            logs.append({"stream": label, "text": line.rstrip("\n"),
                         "observedUnixMs": time.time() * 1000})
            if name == "build" or "completed." in line or "[ERROR" in line:
                print(f"[{name}/{label}] {line.rstrip()}", file=sys.stderr, flush=True)
            if ports is not None:
                match = re.search(r"Rojo\+ server listening on localhost:(\d+)\.?", line)
                if match:
                    ports.put(int(match.group(1)))
        stream.close()

    for stream, label in ((process.stdout, "stdout"), (process.stderr, "stderr")):
        thread = threading.Thread(target=drain, args=(stream, label), daemon=True)
        thread.start()
        threads.append(thread)
    return process


def terminate(process, force=False):
    if process.poll() is None:
        if force:
            process.kill()
        else:
            process.terminate()
        try:
            process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
    if process.stdin:
        process.stdin.close()


def resolve_executable(value):
    return shutil.which(os.path.expanduser(value))


def execute(args, report):
    repo = Path(__file__).resolve().parents[1]
    deadline = time.monotonic() + args.timeout
    processes, threads = [], []
    server = server_thread = None
    plugin_file = studio_process = None
    stop, finished = threading.Event(), threading.Event()
    with tempfile.TemporaryDirectory(prefix="rojo-sync-latency-") as temporary:
        try:
            revision = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"],
                                      capture_output=True, text=True, timeout=10, check=True)
            report["revision"] = revision.stdout.strip()
            rojo = resolve_executable(args.rojo)
            studio = resolve_executable(args.studio)
            if not rojo or not studio:
                raise RuntimeError("Both supplied Rojo and Studio executables must exist.")
            if not args.plugins.is_dir():
                raise RuntimeError("The Studio plugins directory must already exist.")
            rojo = str(Path(rojo).resolve())
            report["rojoExecutable"] = rojo
            report["rojoSha256"] = hashlib.sha256(Path(rojo).read_bytes()).hexdigest()
            version = subprocess.run([rojo, "--version"], capture_output=True, text=True,
                                     timeout=15, check=True)
            report["rojoVersion"] = version.stdout.strip()
            directory = Path(temporary).resolve()
            token = secrets.token_hex(24)
            content, served, build = fixture(directory, args.size, token, args.plugin_project)
            place = directory / "SyncLatencyLab.rbxl"
            build_process = spawn([rojo, "build", str(build), "--output", str(place)],
                                  "build", report["logs"]["build"], threads)
            processes.append(build_process)
            if build_process.wait(timeout=max(0.01, deadline - time.monotonic())):
                raise RuntimeError("Rojo place build failed.")
            ports = queue.Queue()
            serve = spawn([rojo, "--color", "never", *(["-v"] if args.diagnostics else []), "serve", str(served),
                           "--address", "127.0.0.1", "--port", "0",
                           "--sync-direction", "bidirectional"],
                          "server", report["logs"]["server"], threads, ports)
            processes.append(serve)
            while True:
                if serve.poll() is not None:
                    raise RuntimeError("Rojo exited before reporting its bound port.")
                if time.monotonic() >= deadline:
                    raise TimeoutError("Rojo startup timed out.")
                try:
                    port = ports.get(timeout=0.1)
                    break
                except queue.Empty:
                    pass
            config = {"rojoPort": port, "samples": args.samples, "size": args.size,
                      "token": token, "diagnostics": args.diagnostics, "scenario": args.scenario}
            server = bridge(content, config, report, deadline, finished, stop)
            server_thread = threading.Thread(target=server.serve_forever, daemon=True)
            server_thread.start()
            url = f"http://127.0.0.1:{server.server_port}/{token}"
            driver = args.driver.read_text(encoding="utf-8")
            report["driverSha256"] = hashlib.sha256(driver.encode("utf-8")).hexdigest()
            if "__BRIDGE_URL__" not in driver or "__TOKEN__" not in driver:
                raise ValueError("Driver must contain __BRIDGE_URL__ and __TOKEN__ placeholders.")
            generated = directory / "driver.plugin.luau"
            guard = ('local marker = game:GetService("ReplicatedStorage"):FindFirstChild("SyncLatencyToken")\n'
                     f'if not marker or marker.Value ~= "{token}" then return end\n')
            generated.write_text(guard + driver.replace("__BRIDGE_URL__", url).replace("__TOKEN__", token),
                                 encoding="utf-8")
            plugin_project = directory / "driver.project.json"
            plugin_project.write_text(json.dumps({"name": "SyncLatencyDriver", "tree": {
                "$className": "Folder", "Driver": {"$path": str(generated)}}}), encoding="utf-8")
            staged_plugin = directory / "Driver.rbxm"
            plugin_build = spawn([rojo, "build", str(plugin_project), "--output", str(staged_plugin)],
                                 "build", report["logs"]["build"], threads)
            processes.append(plugin_build)
            if plugin_build.wait(timeout=max(0.01, deadline - time.monotonic())):
                raise RuntimeError("Benchmark driver plugin build failed.")
            plugin_target = args.plugins / f"SyncLatency_{token}.rbxm"
            with plugin_target.open("xb") as output:
                plugin_file = plugin_target
                output.write(staged_plugin.read_bytes())
            print(f"Launching owned disposable Studio at {place}.", flush=True)
            run = spawn([studio, str(place)], "studio", report["logs"]["runner"], threads)
            studio_process = run
            processes.append(run)
            while not finished.wait(0.05):
                if serve.poll() is not None or run.poll() is not None:
                    raise RuntimeError("An owned process exited before the driver finished.")
                if time.monotonic() >= deadline:
                    raise TimeoutError("Live benchmark timed out.")
            if report.get("finish", {}).get("success") is False:
                raise RuntimeError("Studio driver reported failure.")
            if not report["records"] or any(g["failures"] for g in summarize(report["records"]).values()):
                raise RuntimeError("Benchmark returned missing or failed samples.")
            report["success"] = True
        finally:
            stop.set()
            if plugin_file is not None:
                try:
                    plugin_file.unlink(missing_ok=True)
                except OSError as exc:
                    report.setdefault("cleanupErrors", []).append(str(exc))
                    report["success"] = False
            # Only terminate children created here, never other Studio sessions.
            for process in reversed(processes):
                try:
                    terminate(process, force=process is studio_process)
                except (OSError, subprocess.TimeoutExpired) as exc:
                    report.setdefault("cleanupErrors", []).append(str(exc))
                    report["success"] = False
            if server:
                server.shutdown()
                server.server_close()
                server_thread.join(timeout=5)
            for thread in threads:
                thread.join(timeout=5)


def self_test():
    class Helpers(unittest.TestCase):
        def test_boundary(self):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                self.assertEqual(bounded_path(root, "Left/file"), root / "Left/file")
                for path in ("", ".", "..", "../escape", "/tmp/escape", "Left/../x", "a\\b", "a//b",
                             "C:", "C:.", "C:relative", "C:/escape", "Left/C:", "file:stream"):
                    with self.assertRaises(ValueError):
                        mutate(root, {"operation": "remove", "path": path})
                    self.assertTrue(root.is_dir())
                (root / "link").symlink_to(root / "missing")
                with self.assertRaises(ValueError):
                    bounded_path(root, "link/file")
                (root / "outside").symlink_to(root.parent, target_is_directory=True)
                with self.assertRaises(ValueError):
                    bounded_path(root, "outside/escape")

        def test_executable_resolution(self):
            previous = Path.cwd()
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory).resolve()
                local = root / "tool.exe"
                other = root / "other"
                other.mkdir()
                installed = other / "tool.exe"
                for executable in (local, installed):
                    executable.write_text("test executable", encoding="utf-8")
                    executable.chmod(0o700)
                try:
                    os.chdir(root)
                    with mock.patch.dict(os.environ, {"PATH": str(other)}):
                        self.assertEqual(Path(resolve_executable("./tool.exe")).resolve(), local)
                        self.assertEqual(Path(resolve_executable(str(local))).resolve(), local)
                        local.unlink()
                        self.assertEqual(Path(resolve_executable("tool.exe")).resolve(), installed)
                        self.assertIsNone(resolve_executable("./tool.exe"))
                finally:
                    os.chdir(previous)

        def test_script_asset_rename(self):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "Old.server.luau").write_text("print(1)\n")
                (root / "Old.meta.json").write_text('{"properties":{"Disabled":true}}')
                mutate(root, {"operation": "rename-script", "path": "Old.server.luau",
                              "destination": "New.client.luau"})
                self.assertTrue((root / "New.client.luau").is_file())
                self.assertTrue((root / "New.meta.json").is_file())
                self.assertFalse((root / "Old.meta.json").exists())

        def test_all_wait_conditions(self):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "First").write_text("ready")
                (root / "Second").write_text("pending")
                checks = [{"path": "First", "content": "ready"},
                          {"path": "Second", "content": "ready"}]
                body = {"checks": checks, "timeout": 0.02}
                stop = threading.Event()
                self.assertFalse(wait_for(root, body, time.monotonic() + 1, stop)["success"])
                (root / "Second").write_text("ready")
                self.assertTrue(wait_for(root, body, time.monotonic() + 1, stop)["success"])

        def test_directions_stay_separate(self):
            rows = [{"case": "source", "direction": direction, "success": True, "elapsedMs": value}
                    for direction, value in (("disk", 10), ("studio", 100))]
            self.assertEqual(summarize(rows)["disk/source"]["medianMs"], 10)
            self.assertEqual(summarize(rows)["studio/source"]["medianMs"], 100)

        def test_summary(self):
            rows = [{"case": "write", "success": True, "elapsedMs": v} for v in (1, 2, 3000)]
            rows += [{"case": "write", "success": False, "elapsedMs": 999999}]
            group = summarize(rows)["write"]
            self.assertEqual(group, {"n": 3, "failures": 1, "medianMs": 2,
                                     "p95Ms": 3000, "maxMs": 3000, "within2000Ms": 2})
            self.assertEqual(summarize([{"case": "failed"}])["failed"]["medianMs"], None)
            self.assertEqual(summarize([]), {})
            rows = [{"case": "rank", "success": True, "elapsedMs": i * 100}
                    for i in range(1, 22)]
            self.assertEqual(summarize(rows)["rank"]["p95Ms"], 2000)
            self.assertEqual(summarize(rows)["rank"]["within2000Ms"], 20)
            for value in (True, -1, float("nan"), float("inf"), "1"):
                group = summarize([{"success": True, "elapsedMs": value}])["unknown"]
                self.assertEqual((group["n"], group["failures"]), (0, 1))

    return unittest.TextTestRunner().run(unittest.defaultTestLoader.loadTestsFromTestCase(Helpers)).wasSuccessful()


def main():
    if sys.argv[1:] == ["--self-test"]:
        return 0 if self_test() else 1
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rojo", required=True, help="Release executable path or command.")
    parser.add_argument("--studio", required=True, help="Studio executable path.")
    parser.add_argument("--plugins", type=Path, required=True, help="Existing Studio local plugins directory.")
    parser.add_argument("--diagnostics", action="store_true", help="Enable additional plugin timing logs.")
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--scenario", choices=("full", "deletion", "unit-tests"), default="full")
    parser.add_argument("--plugin-project", type=Path,
                        default=Path(__file__).resolve().parents[1] / "plugin.project.json",
                        help="Matching plugin project or prebuilt plugin model.")
    parser.add_argument("--size", type=int, default=100)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--driver", type=Path, default=Path(__file__).resolve().parents[1] / "plugin/sync-latency.lua")
    parser.add_argument("--timeout", type=float, default=900, help="Overall timeout in seconds.")
    args = parser.parse_args()
    args.output = args.output.expanduser().absolute()
    args.plugins = args.plugins.expanduser().resolve()
    args.plugin_project = args.plugin_project.expanduser().resolve()
    if not args.output.parent.is_dir():
        parser.error("Output parent directory must already exist.")
    if args.samples <= 0 or args.size <= 0 or not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("Samples, size and timeout must be positive and finite.")
    report = {"success": False, "records": [], "logs": {"build": [], "server": [], "runner": []},
              "samples": args.samples, "size": args.size, "caveats": [
                  "Filesystem observation polls every 10 ms; it does not force a flush.",
                  "Lua measures mutation through observation response using its monotonic clock.",
                  "Bridge HTTP overhead makes latency a conservative upper bound.",
                  "Settled timings include a deliberate 300 ms verification interval and known queue drainage.",
                  "Script filesystem moves include existing metadata companions.",
                  "Actual editor open/closed cases are controlled by the Studio driver.",
                  "Only the owned Studio process is closed; the token-guarded temporary plugin is removed."]}
    try:
        execute(args, report)
    except (Exception, KeyboardInterrupt) as exc:
        report["error"] = str(exc) or type(exc).__name__
        print(report["error"], file=sys.stderr)
    finally:
        report = {"summary": summarize(report["records"]), **report}
        args.output.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    return 0 if report["success"] else 1


if __name__ == "__main__":
    sys.exit(main())
