import json
import os
import socket
import stat
import tempfile
import threading
import time
import unittest
from pathlib import Path

import server
from server import MAX_REQUEST, SESSION_FILE, Bridge


class BridgeTest(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.seen = []
        self.bridge = Bridge(self.folder.name, lambda: {"blender": "5.2.0"}, self.work)
        self.bridge.start()
        self.session = json.loads((Path(self.folder.name) / SESSION_FILE).read_text())

    def tearDown(self):
        self.bridge.stop()
        self.folder.cleanup()

    def work(self, ask):
        self.seen.append(ask)
        if ask["op"] == "break":
            raise ValueError("no such thing")
        return {"ok": True, "op": ask["op"]}

    def send(self, line, host="127.0.0.1"):
        with socket.create_connection((host, self.session["port"]), timeout=5) as conn:
            conn.sendall(line)
            return b"".join(iter(lambda: conn.recv(65536), b""))

    def ask(self, **ask):
        return json.loads(self.send(json.dumps({"token": self.session["token"], **ask}).encode() + b"\n"))

    def pumped(self, **ask):
        """Ask from another thread while this one plays Blender's main thread."""
        got = []
        asker = threading.Thread(target=lambda: got.append(self.ask(**ask)))
        asker.start()
        until = time.monotonic() + 5
        while asker.is_alive() and time.monotonic() < until:
            self.bridge.pump()
            time.sleep(0.01)
        asker.join(1)
        return got[0]

    def test_a_request_without_the_secret_gets_no_answer(self):
        for line in (
            b'{"op":"hello"}\n',
            b'{"op":"hello","token":""}\n',
            b'{"op":"hello","token":7}\n',
            json.dumps({"op": "run", "token": "0" * 64, "script": "x"}).encode() + b"\n",
            # What a web page can send to a port on this computer.
            b"POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: text/plain\r\n\r\n"
            b'{"op":"hello"}\n',
            b"[]\n",
            b"\xff\xfe\n",
        ):
            self.assertEqual(self.send(line), b"", line)
        self.bridge.pump()
        self.assertEqual(self.seen, [])

    def test_an_oversized_request_is_dropped(self):
        big = json.dumps({"token": self.session["token"], "op": "x" * (MAX_REQUEST + 200_000)})
        try:
            self.assertEqual(self.send(big.encode() + b"\n"), b"")
        except ConnectionError:
            pass  # closed while the rest was still on its way
        self.assertEqual(self.seen, [])

    def test_work_runs_only_when_pumped_and_never_sees_the_secret(self):
        self.assertEqual(self.pumped(op="inspect"), {"ok": True, "op": "inspect"})
        self.assertEqual(self.seen, [{"op": "inspect"}])

    def test_a_failure_comes_back_as_an_answer(self):
        answer = self.pumped(op="break")
        self.assertEqual(answer, {"ok": False, "error": "ValueError: no such thing"})

    def test_hello_answers_while_blender_is_busy(self):
        self.assertEqual(self.ask(op="hello"), {"ok": True, "blender": "5.2.0"})

    def test_a_request_nobody_picked_up_never_runs_later(self):
        answer = self.ask(op="run", wait=0.05)
        self.assertEqual(answer, {"ok": False, "error": "Blender was busy, so nothing ran."})
        self.bridge.pump()
        self.assertEqual(self.seen, [])

    def test_a_request_whose_app_hung_up_never_runs(self):
        line = json.dumps({"token": self.session["token"], "op": "run", "wait": 30}).encode()
        with socket.create_connection(("127.0.0.1", self.session["port"]), timeout=5) as conn:
            conn.sendall(line + b"\n")
            time.sleep(0.3)
        # At once, before the thread that waits for the answer can notice.
        self.bridge.pump()
        self.assertEqual(self.seen, [])

    def test_a_request_that_timed_out_and_closed_does_not_break_the_pump(self):
        closed = socket.socket()
        closed.close()
        self.bridge._jobs.put(server._Job({"op": "run"}, closed))
        self.bridge.pump()
        self.assertEqual(self.seen, [])

    def test_idle_connections_leave_room_for_the_app(self):
        address = ("127.0.0.1", self.session["port"])
        idle = [socket.create_connection(address, timeout=5) for _ in range(8)]
        try:
            self.assertEqual(self.ask(op="hello")["ok"], True)
        finally:
            for conn in idle:
                conn.close()

    def test_a_failed_accept_does_not_end_the_bridge(self):
        real, calls = self.bridge._socket, []

        class Once:
            def accept(self):
                calls.append(1)
                if len(calls) == 1:
                    raise OSError("too many open files")
                return real.accept()

        once = Once()
        other = Bridge(self.folder.name, dict, self.work)
        other._socket = once
        threading.Thread(target=other._accept, args=(once,), daemon=True).start()
        until = time.monotonic() + 5
        while len(calls) < 2 and time.monotonic() < until:
            time.sleep(0.01)
        other._socket = None
        self.assertGreaterEqual(len(calls), 2)

    def test_it_listens_on_loopback_only(self):
        self.assertEqual(self.bridge._socket.getsockname()[0], "127.0.0.1")

    @unittest.skipIf(os.name == "nt", "Windows keeps the profile folder's own rights")
    def test_only_this_user_can_read_the_secret(self):
        mode = (Path(self.folder.name) / SESSION_FILE).stat().st_mode
        self.assertEqual(stat.S_IMODE(mode), 0o600)

    def test_stop_takes_the_session_file_and_closes_the_port(self):
        self.bridge.stop()
        self.assertFalse((Path(self.folder.name) / SESSION_FILE).exists())
        with self.assertRaises(OSError):
            self.send(b"{}\n")

    def test_stop_leaves_the_session_of_a_newer_window(self):
        newer = Bridge(self.folder.name, dict, self.work)
        newer.start()
        self.bridge.stop()
        self.assertTrue((Path(self.folder.name) / SESSION_FILE).exists())
        newer.stop()
        self.assertFalse((Path(self.folder.name) / SESSION_FILE).exists())


if __name__ == "__main__":
    unittest.main()
