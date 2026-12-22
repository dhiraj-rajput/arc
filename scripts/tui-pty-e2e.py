#!/usr/bin/env python3
"""Drives the interactive interface in a real pseudo-terminal against two real daemons.

Linux and macOS only (it uses `pty`). Needs a built CLI (`bun run build`) and a built `arcd`.
Usage: ARC_DAEMON_BIN=target/debug/arcd python3 scripts/tui-pty-e2e.py
"""
import fcntl
import json
import os
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLI = os.path.join(ROOT, "packages", "arc-share", "dist", "cli.js")
ARCD = os.environ.get("ARC_DAEMON_BIN", os.path.join(ROOT, "target", "debug", "arcd"))
ANSI = re.compile(
    r"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]"
)
results = []


def check(name, ok, detail=""):
    results.append(ok)
    print(("PASS " if ok else "FAIL ") + name + (f" - {detail}" if detail and not ok else ""))


class Tui:
    """One interface process on a pseudo-terminal; `screen()` is what it printed since the last key."""

    def __init__(self, argv, env, cols=110, rows=36):
        self.closed = False
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvpe(argv[0], argv, env)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.buf = ""
        self.mark = 0

    def pump(self, seconds):
        end = time.time() + seconds
        while time.time() < end:
            ready, _, _ = select.select([self.fd], [], [], 0.1)
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    return
                if not data:
                    return
                self.buf += data.decode("utf-8", "replace")

    def press(self, keys, wait=1.0):
        self.mark = len(self.buf)
        if keys:
            os.write(self.fd, keys.encode())
        self.pump(wait)
        return self.screen()

    def screen(self):
        return ANSI.sub("", self.buf[self.mark :]).replace("\r", "\n")

    def wait_for(self, text, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            if text in ANSI.sub("", self.buf[self.mark :]):
                return True
            self.pump(0.3)
        return False

    def close(self):
        if self.closed:
            return
        self.closed = True
        try:
            os.write(self.fd, b"q")
            self.pump(0.5)
            os.kill(self.pid, signal.SIGTERM)
        except OSError:
            pass
        try:
            os.waitpid(self.pid, 0)
        except ChildProcessError:
            pass
        try:
            os.close(self.fd)
        except OSError:
            pass


def main():
    root = tempfile.mkdtemp(prefix="arc-pty-")
    base_env = {
        k: v
        for k, v in os.environ.items()
        if k
        not in (
            "CI",
            "GITHUB_ACTIONS",
            "TF_BUILD",
            "BUILDKITE",
            "CIRCLECI",
            "GITLAB_CI",
            "TRAVIS",
        )
    }
    envs = {}
    for name in ("alice", "bob"):
        base = os.path.join(root, name)
        os.makedirs(os.path.join(base, "work"))
        os.makedirs(os.path.join(base, "home"))
        envs[name] = dict(
            base_env,
            HOME=os.path.join(base, "home"),
            XDG_CONFIG_HOME=os.path.join(base, "config"),
            XDG_DATA_HOME=os.path.join(base, "xdg-data"),
            XDG_STATE_HOME=os.path.join(base, "state"),
            ARC_IPC_PATH=os.path.join(base, "sock"),
            ARC_DATA_DIR=os.path.join(base, "data"),
            ARC_DISPLAY_NAME=name,
            ARC_INSECURE_DEV_KEY="1",
            ARC_NO_UPDATE_CHECK="1",
            ARC_DAEMON_BIN=ARCD,
            TERM="xterm-256color",
        )

    def arc(name, *args, timeout=120):
        proc = subprocess.run(
            ["node", CLI, *args, "--json"],
            env=envs[name],
            cwd=os.path.join(root, name, "work"),
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        lines = [line for line in proc.stdout.splitlines() if line.startswith("{")]
        return proc.returncode, (json.loads(lines[-1]) if lines else {})

    def plain(name, *args):
        return subprocess.run(
            ["node", CLI, *args], env=envs[name], capture_output=True, text=True, timeout=60
        )

    bob = None
    game = None
    joined = None
    try:
        for name in ("alice", "bob"):
            rc, reply = arc(name, "daemon", "start", "--lan-only")
            check(f"{name} daemon starts", rc == 0, str(reply))
            if rc != 0:
                raise RuntimeError(f"{name} daemon failed to start: {reply}")

        _, bob_me = arc("bob", "whoami")
        addrs = bob_me.get("listenAddrs") or []
        peer_addr = next((a for a in addrs if a.startswith("127.")), addrs[0] if addrs else None)

        # --- pairing: Bob shows a code in the interface, Alice joins from the command line
        bob = Tui(["node", CLI], envs["bob"])
        bob.pump(3)
        bob.press("6")
        screen = bob.press("h", 2)
        code = re.search(r"Code\s+(\d{6})", screen)
        device = re.search(r"\b([0-9a-f]{64})\b", screen)
        check("pair screen shows a code and a device id", bool(code and device), screen[-300:])
        if code and device:
            pair_cmd = ["node", CLI, "pair", code.group(1), "--peer", device.group(1), "--json"]
            if peer_addr:
                pair_cmd.extend(["--peer-addr", peer_addr])
            joined = subprocess.Popen(
                pair_cmd,
                env=envs["alice"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            check(
                "bob's screen shows the security words",
                bob.wait_for("Do both screens show these words?", 60),
            )
            out, _ = joined.communicate(timeout=60)
            joined = None
            json_lines = [line for line in out.splitlines() if line.startswith("{")]
            join = json.loads(json_lines[-1]) if json_lines else {}
            sas_words = join.get("sasWords", [])
            check(
                "both sides show the same words",
                bool(sas_words) and all(w in ANSI.sub("", bob.buf) for w in sas_words),
                " ".join(sas_words),
            )
            arc("alice", "pair", "confirm", join["sessionId"])
            bob.press("y", 4)
            check(
                "bob's screen reports the pairing",
                bob.wait_for("Paired with", 15) or "Paired with" in ANSI.sub("", bob.buf),
                bob.screen()[-200:],
            )

            # --- contacts and an offer
            screen = bob.press("5", 2)
            check("bob lists alice as a contact", "@" in screen and "ask" in screen, screen[-200:])
            _, contacts = arc("alice", "contacts", "ls")
            handle = contacts["contacts"][0]["handle"]
            photo = os.path.join(root, "alice", "work", "photo.bin")
            with open(photo, "wb") as handle_file:
                handle_file.write(os.urandom(300_000))
            with open(os.path.join(root, "alice", "work", "notes.txt"), "w") as note_file:
                note_file.write("hello")
            bob.press("4", 1)
            arc("alice", "send", "photo.bin", "notes.txt", "--to", handle, "--lan-only", timeout=60)
            check(
                "the offer reaches bob's Offers screen",
                bob.wait_for("offers 2 files", 30),
                bob.screen()[-200:],
            )
            screen = bob.press("s", 2)
            check(
                "the file chooser lists the files",
                "photo.bin" in screen and "notes.txt" in screen,
                screen[-300:],
            )
            bob.press(" ", 0.5)  # unmark the first file
            bob.press("\r", 2)
            end = time.time() + 40
            found = []
            while time.time() < end:
                found = [
                    f
                    for _, _, files in os.walk(os.path.join(root, "bob"))
                    for f in files
                    if f in ("photo.bin", "notes.txt")
                ]
                if found:
                    break
                time.sleep(1)
            check("only the marked file was received", found == ["notes.txt"], str(found))

            # --- the shell commands
            _, history = arc("bob", "history", "--search", "notes")
            check(
                "history --search finds it",
                len(history.get("entries", [])) == 1,
                str(history)[:200],
            )
            done = plain("bob", "completions", "bash")
            check(
                "completions bash prints a script",
                "complete -o filenames -F _arc arc" in done.stdout,
            )
            arc("bob", "config", "set", "ui.show-hidden", "true")
            _, cfg = arc("bob", "config", "get", "ui.show-hidden")
            check("config set and get round-trip", cfg.get("value") is True, str(cfg))
            logs = plain("bob", "daemon", "logs", "-n", "5")
            check(
                "daemon logs prints something",
                logs.returncode == 0 and logs.stdout.strip() != "",
            )

            # --- the Waiting Room, on its own and from Transfers
            game = Tui(["node", CLI, "games", "snake"], envs["bob"])
            game.pump(2.5)
            check("arc games draws the game", len(ANSI.sub("", game.buf).strip()) > 20)
            game.press("\x1b", 0.4)
            game.press("q", 0.5)
            game.close()
            game = None

            bob.press("3", 1)
            bob.press("g", 3)
            check("Transfers hands the terminal to the game", len(bob.screen().strip()) > 20)
            bob.press("\x1b", 0.4)
            bob.press("q", 1.0)
            check(
                "leaving the game returns to Transfers",
                "Transfers" in ANSI.sub("", bob.buf[bob.mark :]),
            )
    finally:
        if joined is not None:
            try:
                joined.kill()
                joined.wait(timeout=5)
            except Exception:
                pass
        if game is not None:
            game.close()
        if bob is not None:
            bob.close()
        for name in ("alice", "bob"):
            try:
                arc(name, "daemon", "stop")
            except Exception:
                pass
        shutil.rmtree(root, ignore_errors=True)

    passed = sum(results)
    print(f"{passed}/{len(results)} checks passed")
    sys.exit(0 if results and passed == len(results) else 1)


if __name__ == "__main__":
    main()
