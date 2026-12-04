"""Stage-one HTTP checks. Python is verification tooling, not an application dependency."""

import json
import os
import re
import subprocess
import tempfile
import threading
import time
import unittest
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen


ROOT = Path(__file__).resolve().parents[1]


class Client:
    def __init__(self, url):
        self.url = url
        html = urlopen(url, timeout=5).read().decode()
        self.token = re.search(r'name="howhow-operator-token" content="([^"]+)"', html)[1]

    def call(self, path, body=None, method=None):
        request = Request(self.url + path, method=method or ("POST" if body is not None else "GET"),
            data=None if body is None else json.dumps(body).encode(),
            headers={"X-HowHow-Token": self.token, "Content-Type": "application/json"})
        with urlopen(request, timeout=30) as response:
            return json.load(response)

    def snapshot(self, session_id):
        return self.call(f"/api/sessions/{session_id}")

    def wait_finished(self, session_id, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            snapshot = self.snapshot(session_id)
            if snapshot["runs"] and snapshot["runs"][-1]["state"]["kind"] == "finished":
                return snapshot
            time.sleep(0.03)
        raise AssertionError("Run did not finish")


class MockModel(BaseHTTPRequestHandler):
    requests = []
    first_request = threading.Event()
    release = threading.Event()
    mode = "steering"

    def log_message(self, *_):
        pass

    def do_GET(self):
        value = {"data": [{"id": "mock"}]} if self.path == "/v1/models" else {}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(value).encode())

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.requests.append(request)
        number = len(self.requests)
        mode = self.mode
        self.first_request.set()
        if mode == "steering" and number == 1:
            self.release.wait(10)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(delta, finish=None):
            value = {"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
            self.wfile.write(("data: " + json.dumps(value) + "\r\n\r\n").encode())
            self.wfile.flush()

        try:
            if mode == "browser" and number == 1:
                emit({"reasoning_content": "先检查读取计划。\n\n" + "这段思考用于测试展开后的阅读位置。\n\n" * 35})
                for index in range(10):
                    emit({"content": f"第 {index + 1} 段流式内容。\n\n" + "这是保留阅读位置的长文本。" * 12 + "\n\n"})
                    time.sleep(0.04)
                emit({"content": '```rust\nfn main() { println!("hello"); }\n```\n'})
                self.release.wait(20)
                emit({"tool_calls": [{"index": 0, "id": "browser-read", "function": {
                    "name": "read_file", "arguments": '{"path":"sample.rs"}'}}]})
                emit({}, "tool_calls")
            elif number == 1 and mode in ("reverse_tool_chunks", "reverse_tool_chunks_eof"):
                emit({"reasoning_content": "需要查看两个文件。"})
                emit({"tool_calls": [{"index": 1, "id": "second", "function": {
                    "name": "read_file", "arguments": '{"path":'}}]})
                emit({"content": "正在读取文件。"})
                emit({"tool_calls": [{"index": 0, "id": "first", "function": {
                    "name": "read_file", "arguments": '{"path":"sample.rs"}'}}]})
                emit({"tool_calls": [{"index": 1, "function": {"arguments": '"other.rs"}'}}]})
                emit({}, "tool_calls")
                if mode == "reverse_tool_chunks_eof":
                    return
            elif number == 1:
                emit({"reasoning_content": "先读取文件。\n\n保留顺序。"})
                emit({"tool_calls": [{"index": 0, "id": "call-one", "function": {
                    "name": "read_file", "arguments": '{"pa'}}]})
                emit({"reasoning_content": "工具参数继续到达。"})
                emit({"tool_calls": [{"id": "call-one", "function": {"arguments": 'th":"sample.rs"}'}}]})
                emit({}, "length" if mode == "truncated" else "tool_calls")
            else:
                emit({"content": "已继续，真实读取结果已带入。"})
                emit({}, "stop")
            self.wfile.write(b"data: [DONE]\n\n")
        except OSError:
            pass


class HttpAcceptance(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.project = Path(cls.temp.name) / "项目 空格"
        cls.project.mkdir()
        (cls.project / "sample.rs").write_text('fn main() { println!("中文"); }\n', encoding="utf-8")
        (cls.project / "other.rs").write_text("const OTHER: bool = true;\n", encoding="utf-8")
        cls.model = ThreadingHTTPServer(("127.0.0.1", 0), MockModel)
        threading.Thread(target=cls.model.serve_forever, daemon=True).start()
        cls.process = subprocess.Popen([os.environ.get("HOWHOW_TEST_BIN", str(ROOT / "target/debug/howhow.exe")),
            "--ui-dir", str(ROOT / "ui"), "--data-dir", str(Path(cls.temp.name) / "data"), "--port", "47839"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        for _ in range(100):
            try:
                cls.client = Client("http://127.0.0.1:47839")
                break
            except OSError:
                time.sleep(0.05)
        else:
            raise AssertionError("HowHow failed to start")
        cls.client.call("/api/connection", {"base_url": f"http://127.0.0.1:{cls.model.server_port}/v1",
            "model": "mock", "context_capacity": 16384, "max_output_tokens": 1024,
            "input_limit": 8192, "chat_template": None}, "PUT")

    @classmethod
    def tearDownClass(cls):
        cls.process.terminate()
        cls.process.wait(timeout=10)
        cls.model.shutdown()
        cls.temp.cleanup()

    def setUp(self):
        MockModel.requests.clear()
        MockModel.first_request.clear()
        MockModel.release.clear()
        MockModel.mode = "steering"
        self.sid = self.client.call("/api/sessions", {"project": str(self.project)})["id"]

    def start(self):
        self.initial_id = str(uuid.uuid4())
        result = self.client.call(f"/api/sessions/{self.sid}/runs", {
            "client_message_id": self.initial_id, "text": "先读 sample.rs；任务尚未完成。"})
        self.assertTrue(MockModel.first_request.wait(5))
        return result["run_id"]

    def test_steering_boundary_withdrawal_history_and_output(self):
        run = self.start()
        withdrawn, included = str(uuid.uuid4()), str(uuid.uuid4())
        for identity, text in [(withdrawn, "撤回原文"), (included, "继续检查，保留路径 sample.rs")]:
            self.client.call(f"/api/runs/{run}/steering", {"client_message_id": identity, "text": text})
        for _ in range(2):
            state = self.client.call(f"/api/runs/{run}/steering/{withdrawn}/withdraw", {}, "POST")
            self.assertEqual(state["delivery"]["kind"], "withdrawn")
        self.client.call(f"/api/sessions/{self.sid}/draft", {"text": "已有草稿"}, "PUT")
        for _ in range(2):
            restored = self.client.call(f"/api/sessions/{self.sid}/restore-draft/{withdrawn}", {}, "POST")
            self.assertEqual(restored["text"], "已有草稿\n\n撤回原文")
        self.assertEqual(self.client.call(f"/api/runs/{run}/steering/{included}")["delivery"]["kind"], "pending")
        MockModel.release.set()
        result = self.client.wait_finished(self.sid)
        self.assertEqual(result["runs"][-1]["state"]["outcome"], "completed")
        self.assertEqual(len(MockModel.requests), 2)
        second = MockModel.requests[-1]["messages"]
        self.assertNotIn("撤回原文", json.dumps(second, ensure_ascii=False))
        self.assertEqual(second[-1]["content"], "继续检查，保留路径 sample.rs")
        assistant = next(message for message in result["messages"] if message["role"] == "assistant")
        self.assertEqual([block["kind"] for block in assistant["blocks"]], ["reasoning", "tool", "reasoning"])
        tool = assistant["blocks"][1]
        self.assertEqual(tool["state"], "ok")
        reference_count = len(result["read_references"])
        page = self.client.call(f"/api/sessions/{self.sid}/outputs", {"output_id": tool["output_id"], "offset": 0, "limit": 32})
        self.assertIsNotNone(page["next"])
        self.assertEqual(len(self.client.snapshot(self.sid)["read_references"]), reference_count)
        with self.assertRaises(HTTPError) as error:
            self.client.call(f"/api/runs/{run}/steering/{included}/withdraw", {}, "POST")
        self.assertEqual(error.exception.code, 409)
        self.client.call(f"/api/sessions/{self.sid}/runs", {"client_message_id": self.initial_id,
            "text": "先读 sample.rs；任务尚未完成。"})
        self.assertEqual(len(MockModel.requests), 2)

    def test_truncated_tool_arguments_never_execute(self):
        MockModel.mode = "truncated"
        self.start()
        result = self.client.wait_finished(self.sid)
        self.assertEqual(result["runs"][-1]["state"]["outcome"], "failed")
        self.assertEqual(result["read_references"], [])
        self.assertEqual(len(MockModel.requests), 1)

    def test_out_of_order_tool_chunks_execute_by_index(self):
        for mode in ("reverse_tool_chunks", "reverse_tool_chunks_eof"):
            with self.subTest(mode=mode):
                self.setUp()
                MockModel.mode = mode
                self.start()
                result = self.client.wait_finished(self.sid)
                self.assertEqual(result["runs"][-1]["state"]["outcome"], "completed")
                self.assertEqual([ref["path"] for ref in result["read_references"]],
                                 ["sample.rs", "other.rs"])
                assistant = next(message for message in result["messages"] if message["role"] == "assistant")
                self.assertEqual([block["kind"] for block in assistant["blocks"]],
                                 ["reasoning", "tool", "text", "tool"])
                self.assertEqual(assistant["blocks"][0]["text"], "需要查看两个文件。")
                self.assertEqual(assistant["blocks"][2]["text"], "正在读取文件。")
                self.assertEqual(len(MockModel.requests), 2)
                messages = MockModel.requests[-1]["messages"]
                calls = next(message["tool_calls"] for message in messages if "tool_calls" in message)
                self.assertEqual([(call["id"], json.loads(call["function"]["arguments"])["path"])
                                  for call in calls], [("first", "sample.rs"), ("second", "other.rs")])
                receipts = [message for message in messages if message["role"] == "tool"]
                self.assertEqual([message["tool_call_id"] for message in receipts], ["first", "second"])
                self.assertIn('println!("中文")', receipts[0]["content"])
                self.assertIn("const OTHER", receipts[1]["content"])

    def test_session_index_orders_user_input_not_completion(self):
        run = self.start()
        initial = self.client.snapshot(self.sid)['summary']['updated_ms']
        time.sleep(0.01)
        other = self.client.call('/api/sessions', {'project': str(self.project)})['id']
        rows = self.client.call('/api/sessions')['sessions']
        self.assertEqual(rows[0]['id'], other)
        running = next(row for row in rows if row['id'] == self.sid)
        self.assertEqual(running['status'], {'kind': 'running', 'run_id': run})
        self.assertNotIn('messages', running)
        time.sleep(0.01)
        self.client.call(f'/api/runs/{run}/steering', {
            'client_message_id': str(uuid.uuid4()), 'text': '检查最新文件后继续'})
        rows = self.client.call('/api/sessions')['sessions']
        self.assertEqual(rows[0]['id'], self.sid)
        changed = rows[0]['updated_ms']
        self.assertGreater(changed, initial)
        # A newer blank session must stay ahead even when the older run completes later.
        time.sleep(0.01)
        newest = self.client.call('/api/sessions', {'project': str(self.project)})['id']
        MockModel.release.set()
        self.client.wait_finished(self.sid)
        rows = self.client.call('/api/sessions')['sessions']
        self.assertEqual(rows[0]['id'], newest)
        finished = next(row for row in rows if row['id'] == self.sid)
        self.assertEqual(finished['updated_ms'], changed)
        self.assertEqual(finished['status'], {
            'kind': 'finished', 'run_id': run, 'outcome': 'completed'})

    def test_stop_preserves_pending_and_never_resubmits(self):
        run = self.start()
        identity = str(uuid.uuid4())
        self.client.call(f"/api/runs/{run}/steering", {"client_message_id": identity, "text": "尚未发送的原文"})
        self.client.call(f"/api/runs/{run}/stop", {}, "POST")
        result = self.client.wait_finished(self.sid)
        self.assertEqual(result["runs"][-1]["state"]["outcome"], "cancelled")
        message = next(message for message in result["messages"] if message["id"] == identity)
        self.assertEqual(message["delivery"]["kind"], "not_sent")
        MockModel.release.set()
        self.assertEqual(len(MockModel.requests), 1)

    def test_static_reload_authentication_and_source_boundary(self):
        with urlopen(self.client.url, timeout=5) as response:
            policy = response.headers["Content-Security-Policy"]
        self.assertIn("img-src 'self' data: blob:", [item.strip() for item in policy.split(';')])
        with self.assertRaises(HTTPError) as error:
            urlopen(self.client.url + "/api/sessions")
        self.assertEqual(error.exception.code, 401)
        request = Request(self.client.url + "/api/sessions", headers={
            "X-HowHow-Token": self.client.token, "Origin": "https://example.com"})
        with self.assertRaises(HTTPError) as error:
            urlopen(request)
        self.assertEqual(error.exception.code, 403)
        for path in ["/icons.js", "/main.js", "/assets/shiki/rust.mjs"]:
            with urlopen(self.client.url + path) as response:
                self.assertEqual(response.headers["Cache-Control"], "no-store")
                self.assertEqual(response.status, 200)

    def test_cloud_model_endpoint_explains_the_local_address_requirement(self):
        with self.assertRaises(HTTPError) as error:
            self.client.call('/api/models', {'base_url': 'https://api.anthropic.com/v1'})
        payload = json.load(error.exception)['error']
        self.assertEqual(payload['code'], 'LocalModelOnly')
        self.assertIn('本机或局域网代理地址', payload['message'])

    def test_file_documents_never_grant_model_read_authority(self):
        before = self.client.snapshot(self.sid)
        page = self.client.call(f'/api/sessions/{self.sid}/file', {'path': 'sample.rs', 'limit': 16})
        self.assertIn('fn main()', page['content'])
        self.assertNotIn('read_reference', page)
        self.assertEqual(self.client.snapshot(self.sid)['read_references'], before['read_references'])
        self.assertEqual(MockModel.requests, [])
        self.assertIsNotNone(page['next'])
        next_page = self.client.call(f'/api/sessions/{self.sid}/file', page['next'])
        self.assertEqual(next_page['version'], page['version'])
        with self.assertRaises(HTTPError):
            self.client.call(f'/api/sessions/{self.sid}/file', {'path': '../outside'})

    def test_navigation_metadata_and_search_preserve_raw_history(self):
        self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'rename', 'title': '手动命名 中文'})
        run = self.start()
        with self.assertRaises(HTTPError) as blocked:
            self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'archive'})
        self.assertEqual(blocked.exception.code, 409)
        MockModel.release.set()
        before = self.client.wait_finished(self.sid)
        self.assertEqual(before['title'], '手动命名 中文')
        self.client.call(f'/api/sessions/{self.sid}/draft', {'text': '保留草稿'}, 'PUT')
        self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'pin', 'pinned': True})
        archived = self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'archive'})
        self.assertTrue(archived['navigation']['pinned'])
        self.assertEqual(archived['navigation']['visibility'], 'archived')
        self.assertEqual(archived['messages'], before['messages'])
        self.assertEqual(archived['runs'], before['runs'])
        self.assertEqual(archived['draft']['text'], '保留草稿')
        with self.assertRaises(HTTPError):
            self.client.call(f'/api/sessions/{self.sid}/runs', {'client_message_id':str(uuid.uuid4()),'text':'归档期间不应启动'})
        self.assertEqual(self.client.snapshot(self.sid)['runs'],before['runs'])
        self.assertEqual(self.client.call('/api/sessions/search', {'query': '手动命名', 'archived_filter': 'default'})['hits'], [])
        hits = self.client.call('/api/sessions/search', {'query': '手动命名', 'archived_filter': 'only'})['hits']
        self.assertEqual(hits[0]['session_id'], self.sid)
        restored = self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'restore'})
        self.assertEqual(restored['navigation']['visibility'], 'active')
        hits = self.client.call('/api/sessions/search', {'query': '真实读取结果', 'archived_filter': 'default'})['hits']
        self.assertTrue(any(hit['session_id'] == self.sid for hit in hits))
        self.assertTrue(all(len(hit['snippet']) <= 140 for hit in hits))

    def test_navigation_rejects_invalid_names_queries_and_cross_project_order(self):
        original = self.client.snapshot(self.sid)['title']
        for title in ['', 'a\nb', 'x' * 161]:
            with self.assertRaises(HTTPError) as invalid:
                self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'rename', 'title': title})
            self.assertEqual(invalid.exception.code, 422)
        self.assertEqual(self.client.snapshot(self.sid)['title'], original)
        for query in ['', 'x' * 501, '\0']:
            with self.assertRaises(HTTPError):
                self.client.call('/api/sessions/search', {'query': query, 'archived_filter': 'default'})
        for key, order in [('$flat', [self.sid, self.sid]), ('another-project', [self.sid]), ('$flat', [str(uuid.uuid4())])]:
            with self.assertRaises(HTTPError):
                self.client.call('/api/navigation', {'action': 'reorder', 'key': key, 'order': order})
        with self.assertRaises(HTTPError):
            self.client.call('/api/navigation', {'action': 'add_project', 'project': 'relative/path'})

    def test_navigation_settings_and_metadata_survive_restart(self):
        path = self.client.snapshot(self.sid)['project']
        self.client.call('/api/navigation', {'action': 'add_project', 'project': str(self.project)})
        self.client.call('/api/navigation', {'action': 'view', 'group_by': 'workspace_tree', 'order_by': 'manual', 'archived_filter': 'show'})
        self.client.call('/api/navigation', {'action': 'collapse', 'project': path, 'collapsed': True})
        self.client.call('/api/navigation', {'action': 'reorder', 'key': path, 'order': [self.sid]})
        self.client.call(f'/api/sessions/{self.sid}/navigation', {'action': 'rename', 'title': '重启保留'})
        old = self.client.call('/api/navigation')
        args = self.process.args
        self.process.terminate(); self.process.wait(timeout=10)
        type(self).process = subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        for _ in range(100):
            try:
                type(self).client = Client('http://127.0.0.1:47839'); break
            except OSError:
                time.sleep(.05)
        self.assertEqual(self.client.call('/api/navigation'), old)
        self.assertEqual(self.client.snapshot(self.sid)['title'], '重启保留')


    def test_workspace_remove_restart_readd_preserves_chat_and_disk(self):
        path=self.client.snapshot(self.sid)['project']
        remaining=[p for p in self.client.call('/api/navigation')['projects'] if p!=path]
        self.client.call('/api/navigation',{'action':'rename_project','project':path,'title':'新显示名'})
        self.client.call(f'/api/sessions/{self.sid}/draft',{'text':'原草稿'},'PUT')
        before=self.client.snapshot(self.sid)
        self.client.call('/api/navigation',{'action':'remove_project','project':path})
        self.assertEqual(self.client.call('/api/navigation')['projects'],remaining)
        self.assertEqual(self.client.snapshot(self.sid),before)
        self.assertTrue((self.project/'sample.rs').exists())
        self.client.call('/api/sessions',{'project':str(self.project),'register_project':False})
        self.assertEqual(self.client.call('/api/navigation')['projects'],remaining)
        args=self.process.args;self.process.terminate();self.process.wait(timeout=10)
        type(self).process=subprocess.Popen(args,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,creationflags=getattr(subprocess,'CREATE_NO_WINDOW',0))
        for _ in range(100):
            try:type(self).client=Client('http://127.0.0.1:47839');break
            except OSError:time.sleep(.05)
        self.assertEqual(self.client.call('/api/navigation')['projects'],remaining)
        self.client.call('/api/navigation',{'action':'add_project','project':f'  "{self.project}"  '})
        self.assertEqual(self.client.call('/api/navigation')['projects'],remaining+[path])

    def test_operator_messages_have_codes_but_no_code_prefixes(self):
        for value,code in [('relative','InvalidProject'),(str(self.project/'missing'),'ProjectNotFound'),(str(self.project/'sample.rs'),'ProjectIsFile')]:
            with self.assertRaises(HTTPError) as caught:self.client.call('/api/navigation',{'action':'add_project','project':value})
            self.assertEqual(caught.exception.code,404 if code=='ProjectNotFound' else 422)
            error=json.load(caught.exception)['error'];self.assertEqual(error['code'],code)
            self.assertFalse(error['message'].startswith(code));self.assertNotIn('InvalidProject:',error['message'])

    def test_names_order_and_duplicate_rejection(self):
        path=self.client.snapshot(self.sid)['project'];second=self.project/'第二项目';second.mkdir()
        nav=self.client.call('/api/navigation',{'action':'add_project','project':str(second)})
        path2=next(p for p in nav['projects'] if p!=path)
        self.client.call('/api/navigation',{'action':'rename_project','project':path,'title':'保留名称'})
        with self.assertRaises(HTTPError):self.client.call('/api/navigation',{'action':'rename_project','project':path2,'title':'保留名称'})
        value=self.client.call('/api/navigation',{'action':'reorder_projects','order':[path2,path]})
        self.assertEqual(value['projects'],[path2,path]);self.assertTrue(second.is_dir())

    def test_model_choice_is_per_chat_and_run_snapshot_is_frozen(self):
        original=MockModel.do_GET
        def metadata(handler):
            values={'/api/extra/version':{'result':'KoboldCpp','version':'1.117.1','jinja':True},'/props':{'model_path':'mock','chat_template':'{{ enable_thinking }}'}}
            if handler.path not in values:return original(handler)
            data=json.dumps(values[handler.path]).encode();handler.send_response(200);handler.send_header('Content-Type','application/json');handler.end_headers();handler.wfile.write(data)
        with patch.object(MockModel,'do_GET',metadata):
            value=self.client.call(f'/api/sessions/{self.sid}/model',{'model':'mock','reasoning':'medium'},'PUT')
            self.assertEqual(value['model_selection']['reasoning'],'medium')
            other=self.client.call('/api/sessions',{'project':str(self.project)})
            self.assertIsNone(other['model_selection'])
            run=self.start();self.assertTrue(MockModel.first_request.wait(5))
            self.client.call(f'/api/sessions/{self.sid}/model',{'model':'mock','reasoning':'low'},'PUT')
            frozen=self.client.snapshot(self.sid)['runs'][-1]['connection']
            self.assertEqual(frozen['reasoning'],'medium')
            MockModel.release.set();snapshot=self.client.wait_finished(self.sid)
            self.assertTrue(all(r['reasoning_effort']=='medium' for r in MockModel.requests))
            self.assertIsNotNone(snapshot['runs'][-1]['final_message_id'])
        with self.assertRaises(HTTPError):self.client.call(f'/api/sessions/{self.sid}/model',{'model':'mock','reasoning':'high'},'PUT')

if __name__ == "__main__":
    unittest.main(verbosity=2)
