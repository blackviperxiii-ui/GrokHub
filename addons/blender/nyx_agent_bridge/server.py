# SPDX-License-Identifier: GPL-3.0-or-later
"""The live bridge's loopback server. No bpy import, so it runs in plain tests.

One request a connection: the app sends one line of JSON, gets one line back,
and the socket closes. The rules that keep it closed to anything else:

- It listens on 127.0.0.1 only, on a port the system picks, and only after a
  person presses Start in Blender.
- Every start makes a new secret. It is in the session file, which only this
  user can read, and a request without it gets no answer at all, so a web page
  or another program that finds the port learns nothing.
- Blender's data is only touched by `pump`, which Blender's own timer calls on
  its main thread.
"""

import hmac
import json
import os
import queue
import secrets
import socket
import threading
import time
from pathlib import Path

SESSION_FILE = "nyx_agent_bridge_session.json"
MAX_REQUEST = 1024 * 1024
# Room for the app while others hold connections open without the secret.
MAX_CONNECTIONS = 32
READ_SECONDS = 2
POLL_SECONDS = 0.1
MAX_WAIT_SECONDS = 600


class _Job:
    """A request on its way to the main thread and back."""

    def __init__(self, ask, conn):
        self.ask = ask
        self.conn = conn
        self.answer = None
        self.done = threading.Event()
        self._lock = threading.Lock()
        self._taken = False

    def take(self):
        """True once, for whoever gets there first: the work, or giving up."""
        with self._lock:
            first, self._taken = not self._taken, True
            return first


def _hung_up(conn):
    try:
        conn.setblocking(False)
        return conn.recv(1, socket.MSG_PEEK) == b""
    except BlockingIOError:
        return False
    except OSError:
        return True


class Bridge:
    """`work(ask)` runs on the thread that calls `pump` and returns a dict.
    `hello()` answers at once, on any thread, even while `work` is busy."""

    def __init__(self, folder, hello, work):
        self.session = Path(folder) / SESSION_FILE
        self._hello = hello
        self._work = work
        self._jobs = queue.Queue()
        self._slots = threading.BoundedSemaphore(MAX_CONNECTIONS)
        self._token = secrets.token_hex(32)
        self._socket = None

    @property
    def running(self):
        return self._socket is not None

    def start(self):
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            sock.bind(("127.0.0.1", 0))
            sock.listen(MAX_CONNECTIONS)
            self._write_session(sock.getsockname()[1])
        except BaseException:
            sock.close()
            raise
        self._socket = sock
        threading.Thread(target=self._accept, args=(sock,), daemon=True).start()

    def stop(self):
        sock, self._socket = self._socket, None
        if sock is None:
            return
        # A blocked accept() only wakes on shutdown on Linux, on close elsewhere.
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        sock.close()
        if self._owns_session():
            self.session.unlink(missing_ok=True)

    def pump(self):
        """Do the waiting requests. Call this on Blender's main thread."""
        while True:
            try:
                job = self._jobs.get_nowait()
            except queue.Empty:
                return
            # Checked again here: the app may have hung up a moment ago. It
            # comes before `take`, since what is taken has to run.
            if _hung_up(job.conn) or not job.take():
                continue
            try:
                job.answer = self._work(job.ask)
            except Exception as err:  # the app must hear about any failure
                job.answer = {"ok": False, "error": f"{type(err).__name__}: {err}"}
            job.done.set()

    def _write_session(self, port):
        self.session.parent.mkdir(parents=True, exist_ok=True)
        text = json.dumps({"v": 1, "pid": os.getpid(), "port": port, "token": self._token})
        # Made private before the secret goes in, then moved over any old one.
        fresh = self.session.with_name(f"{SESSION_FILE}.{os.getpid()}.tmp")
        fresh.unlink(missing_ok=True)
        handle = os.open(fresh, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(handle, "w", encoding="utf-8") as out:
            out.write(text)
        os.replace(fresh, self.session)

    def _owns_session(self):
        """Another Blender window may have started its own bridge since."""
        try:
            saved = json.loads(self.session.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        return isinstance(saved, dict) and saved.get("token") == self._token

    def _accept(self, sock):
        while True:
            try:
                conn, _ = sock.accept()
            except OSError:
                if self._socket is not sock:
                    return  # stopped
                time.sleep(POLL_SECONDS)  # one bad connection, or too many open files
                continue
            if not self._slots.acquire(blocking=False):
                conn.close()
                continue
            threading.Thread(target=self._serve, args=(conn,), daemon=True).start()

    def _serve(self, conn):
        try:
            with conn:
                ask = self._read(conn)
                if ask is None:
                    return
                conn.settimeout(READ_SECONDS)
                conn.sendall(json.dumps(self._answer(ask, conn)).encode("utf-8") + b"\n")
        except OSError:
            pass  # the app went away; there is nobody to tell
        finally:
            self._slots.release()

    def _read(self, conn):
        """The request, or None for anything that isn't one of ours."""
        data = bytearray()
        until = time.monotonic() + READ_SECONDS
        while b"\n" not in data:
            left = until - time.monotonic()
            if left <= 0 or len(data) > MAX_REQUEST:
                return None
            conn.settimeout(left)
            chunk = conn.recv(65536)
            if not chunk:
                return None
            data += chunk
        try:
            ask = json.loads(bytes(data).split(b"\n", 1)[0])
        except ValueError:
            return None
        if not isinstance(ask, dict):
            return None
        token = ask.pop("token", None)
        if not isinstance(token, str):
            return None
        if not hmac.compare_digest(token.encode("utf-8"), self._token.encode("utf-8")):
            return None
        return ask

    def _answer(self, ask, conn):
        if ask.get("op") == "hello":
            return {"ok": True, **self._hello()}
        wait = ask.get("wait")
        wait = wait if isinstance(wait, (int, float)) and wait > 0 else 60
        job = _Job(ask, conn)
        self._jobs.put(job)
        until = time.monotonic() + min(wait, MAX_WAIT_SECONDS)
        # An app that hangs up, as Stop makes it do, takes its request back.
        while time.monotonic() < until and not _hung_up(conn):
            if job.done.wait(POLL_SECONDS):
                return job.answer
        if job.take():
            return {"ok": False, "error": "Blender was busy, so nothing ran."}
        if job.done.is_set():
            return job.answer
        return {"ok": False, "running": True, "error": "Blender is still working on it."}
