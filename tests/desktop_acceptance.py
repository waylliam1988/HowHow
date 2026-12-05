"""Exercise the real HowHow Windows window, WebView2, and native shutdown."""

import argparse
from contextlib import contextmanager, suppress
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
from urllib.error import URLError
from urllib.request import urlopen
import uuid

import psutil
from pywinauto import Desktop, keyboard
import win32con
import win32gui
import win32process

from acceptance import Client, ROOT
from native_picker import complete, dialog_for, select_file


def visible_window(pid, *, dialog=False):
    found = []

    def visit(hwnd, _):
        if win32process.GetWindowThreadProcessId(hwnd)[1] == pid and win32gui.IsWindowVisible(hwnd):
            if win32gui.GetWindowText(hwnd) == "HowHow" and (win32gui.GetClassName(hwnd) == "#32770") == dialog:
                found.append(hwnd)
        return True

    win32gui.EnumWindows(visit, None)
    return next(iter(found), None)


def post(hwnd, message, value=0):
    win32gui.PostMessage(hwnd, message, value, 0)


def wait_for(check, label, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        with suppress(OSError, URLError):
            if result := check():
                return result
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {label}")


def free_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


@contextmanager
def launch(exe, data, port, dev_ui):
    args = [str(exe), "--port", str(port)]
    env = os.environ.copy()
    env["LOCALAPPDATA"] = str(data.parent / "local-app-data")
    if dev_ui:
        args += ["--ui-dir", str(dev_ui), "--data-dir", str(data)]
    proc = subprocess.Popen(args, cwd=exe.parent, env=env)
    try:
        hwnd = wait_for(lambda: visible_window(proc.pid), "native HowHow window")
        yield proc, hwnd
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)


def check_picker(proc, client, session, project):
    request = {"id": str(uuid.uuid4()), "kind": "directory", "session_id": session}
    assert client.call("/api/pickers", request)["kind"] == "selecting"
    post(dialog_for(proc.pid), win32con.WM_CLOSE)
    assert complete(client, request["id"])["kind"] == "cancelled"

    request["id"] = str(uuid.uuid4())
    assert client.call("/api/pickers", request)["kind"] == "selecting"
    chooser = dialog_for(proc.pid)
    post(win32gui.GetDlgItem(chooser, win32con.IDOK), win32con.BM_CLICK)
    selected = complete(client, request["id"])
    assert selected["kind"] == "selected" and Path(selected["path"]).samefile(project), selected

    sample = project / "示例 文本.txt"
    sample.write_text("用于桌面选择器验收", encoding="utf-8")
    request.update(id=str(uuid.uuid4()), kind="file")
    assert client.call("/api/pickers", request)["kind"] == "selecting"
    select_file(dialog_for(proc.pid), sample)
    selected = complete(client, request["id"])
    assert selected["kind"] == "selected" and selected["path"] == sample.name, selected


def verify(exe, dev_ui):
    with tempfile.TemporaryDirectory(prefix="HowHow 桌面 ", ignore_cleanup_errors=True) as directory:
        root = Path(directory)
        if dev_ui is None:
            package = root / "发布 目录"
            package.mkdir()
            exe = Path(shutil.copy2(exe, package / "HowHow.exe"))
        data = root / "profile" if dev_ui else exe.parent / "data"
        project = root / "空格 项目"
        project.mkdir()
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        with launch(exe, data, port, dev_ui) as (proc, hwnd):
            assert (data / "howhow.sqlite3").is_file()
            assert (data / "webview").is_dir()
            assert not (data.parent / "local-app-data" / "HowHow").exists()
            client = Client(url)
            session = client.call("/api/sessions", {"project": str(project)})["id"]
            check_picker(proc, client, session, project)
            with urlopen(url + "/assets/pdfjs/pdf.worker.mjs", timeout=5) as asset:
                assert asset.headers.get_content_type() == "text/javascript"
                assert len(asset.read()) > 10_000
            post(hwnd, 0x0010)
            assert proc.wait(timeout=15) == 0

        if dev_ui is None:
            sibling = exe.parent / "ui"
            sibling.mkdir()
            (sibling / "index.html").write_text("Old UI from a prior installation", encoding="utf-8")

        with launch(exe, data, port, dev_ui) as (proc, hwnd):
            client = Client(url)
            window = Desktop(backend="uia").window(handle=hwnd)
            draft = window.child_window(title="消息", control_type="Edit").wait("ready", timeout=15)
            terminal = client.call(f"/api/sessions/{session}/terminals", {"shell": "cmd"})["id"]
            post(hwnd, 0x0010)  # WM_CLOSE
            prompt = wait_for(lambda: visible_window(proc.pid, dialog=True), "active terminal confirmation")
            post(prompt, 0x0111, 7)  # IDNO
            wait_for(lambda: not visible_window(proc.pid, dialog=True), "dismissed confirmation")
            assert proc.poll() is None
            assert client.call(f"/api/sessions/{session}/terminals")["terminals"][0]["state"]["kind"] == "running"
            client.call(f"/api/terminals/{terminal}/close", {})
            wait_for(lambda: client.call(f"/api/sessions/{session}/terminals")["terminals"][0]["state"]["kind"] == "exited", "exited terminal")
            draft.set_focus()
            keyboard.send_keys("关窗前刚输入的草稿", pause=0)
            wait_for(lambda: draft.get_value() == "关窗前刚输入的草稿", "typed draft in WebView2")
            post(hwnd, 0x0010)
            assert proc.wait(timeout=15) == 0, "Exited terminals must not trigger a confirmation"

        with launch(exe, data, port, dev_ui) as (proc, hwnd):
            client = Client(url)
            assert client.snapshot(session)["draft"]["text"] == "关窗前刚输入的草稿"
            window = Desktop(backend="uia").window(handle=hwnd)
            draft = window.child_window(auto_id="draft", control_type="Edit").wait("ready", timeout=15)
            wait_for(lambda: draft.get_value() == "关窗前刚输入的草稿", "restored draft")
            client.call(f"/api/sessions/{session}/terminals", {"shell": "cmd"})
            children = [child for child in psutil.Process(proc.pid).children(recursive=True)
                        if child.name().lower() == "cmd.exe"]
            assert children, "The test terminal did not start a cmd.exe child"
            post(hwnd, 0x0010)
            prompt = wait_for(lambda: visible_window(proc.pid, dialog=True), "terminal exit confirmation")
            post(prompt, 0x0111, 6)  # IDYES
            assert proc.wait(timeout=15) == 0
            wait_for(lambda: all(not child.is_running() for child in children), "terminated shell children")
        with socket.socket() as listener:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("127.0.0.1", port))
    print("Desktop acceptance passed: WebView2, native picker, terminal close, draft and port reuse")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--dev-ui", action="store_const", const=ROOT / "ui")
    args = parser.parse_args()
    verify(args.exe.resolve(), args.dev_ui)
