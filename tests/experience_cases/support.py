"""Shared service fixture and simulated model for the integration cases."""
import json
import time
import uuid
from urllib.error import HTTPError
from acceptance import MockModel, Client
from mutation_acceptance import MutationFixture
import unittest


def identity():
    return str(uuid.uuid4())


def wait_for(fn, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = fn()
        if value:
            return value
        time.sleep(.04)
    raise AssertionError('condition did not become true')


class ExperienceModel(MockModel):
    def auth_ok(self):
        key = getattr(self.server.fixture, 'required_key', None)
        if not key or self.headers.get('Authorization') == f'Bearer {key}' or self.headers.get('x-api-key') == key:
            return True
        self.send_response(401)
        self.end_headers()
        return False

    def do_GET(self):
        if self.path.endswith('/models') and not self.auth_ok():
            return
        super().do_GET()

    def do_POST(self):
        if not self.auth_ok():
            return
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(request)
        fixture.at_final.set()
        mode = fixture.mode
        if mode == 'messages':
            if len(fixture.requests) == 1:
                self.send_response(503)
                self.end_headers()
                return
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            events = [
                {'type':'message_start','message':{'usage':{'input_tokens':15}}},
                {'type':'content_block_start','index':0,'content_block':{'type':'text','text':''}},
                {'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':'Messages protocol proof'}},
                {'type':'content_block_stop','index':0},
                {'type':'message_delta','delta':{'stop_reason':'end_turn'},'usage':{'output_tokens':4}},
                {'type':'message_stop'},
            ]
            for event in events:
                self.wfile.write(('data: '+json.dumps(event)+'\r\n\r\n').encode())
                self.wfile.flush()
                time.sleep(.02)
            fixture.last_route = (self.path, self.headers.get('anthropic-version'))
            return
        if mode == 'server-failure':
            self.send_response(503)
            self.end_headers()
            return
        last_user=max((i for i,m in enumerate(request['messages']) if m['role']=='user'),default=0)
        tools = [m for m in request['messages'][last_user:] if m['role'] == 'tool']
        if mode == 'question-live' and tools:
            fixture.timed_continued.set()
            fixture.release.wait(20)
        if mode == 'hold':
            fixture.release.wait(20)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        def emit(delta, finish=None, usage=None):
            data = {'choices':[{'index':0,'delta':delta,'finish_reason':finish}]}
            if usage: data['usage'] = usage
            self.wfile.write(('data: '+json.dumps(data)+'\n\n').encode())
            self.wfile.flush()
        try:
            calls=[]
            if mode == 'command' and not tools:
                calls=[('command','run',{'command':"Write-Output 'permission-proof'",'cwd':'.','timeout_seconds':10})]
            elif mode == 'interactive' and not tools:
                calls=[('terminal','run',{'command':"$answer = Read-Host 'take over'; Write-Output ('ANSWER-' + $answer); exit 0",
                                          'mode':'interactive','cwd':'.','timeout_seconds':30})]
            elif mode == 'question' and not tools:
                calls=[('q', 'ask_user', {'question':'使用哪个名称？','options':['甲','乙']})]
            elif mode in ('question-batch', 'question-timed', 'question-live', 'question-windows') and not tools and not any(
                    'answer_to_pending_question' in str(message.get('content')) for message in request['messages']):
                questions = [
                    {'id': 'name', 'header': '项目名称', 'question': '使用哪个名称？',
                     'detail': '选择用于 **示例项目** 的名称。',
                     'options': [{'label': '甲 (Recommended)', 'description': '保留现有名称。'}, {'label': '乙'}]},
                    {'id': 'features', 'header': '项目选项', 'question': '启用哪些选项？', 'multi_select': True,
                     'options': [{'label': '日志 (Recommended)'}, {'label': '预览（推荐）'}, {'label': '其他'}]},
                    {'id': 'notes', 'question': '还有其他要求吗？'},
                ]
                calls = [('q', 'ask_user_question', {'questions': questions, 'timeout':
                          {'question-batch': 30, 'question-timed': 2, 'question-live': 2, 'question-windows': 8}[mode]})]
            elif mode == 'taskguard' and not tools:
                calls=[('w','write_file',{'path':'must-not-exist.txt','content':'bad'}),
                       ('r','run',{'command':'Write-Output bad','cwd':'.'})]
            elif mode == 'mutation' and not tools:
                calls=[('read','read_file',{'path':'sample.py'})]
            elif mode == 'mutation' and len(tools)==1:
                calls=[('edit','edit',{'path':'sample.py','replacements':[{'old_string':'return 1','new_string':'return 2'}]})]
            if calls:
                emit({'reasoning_content':'先检查当前资料，再执行下一步。'})
                if mode == 'mutation':
                    emit({'content': '\n  \n'})
                emit({'tool_calls':[{'index':i,'id':id,'type':'function','function':{'name':name,'arguments':json.dumps(args)}} for i,(id,name,args) in enumerate(calls)]})
                emit({},'tool_calls')
            elif mode in ('rail-short', 'rail-stream'):
                emit({'content': '短回答。'})
                if mode == 'rail-stream':
                    fixture.release.wait(20)
                    emit({'content': '\n\n新增的长回答。\n\n' * 60})
                emit({}, 'stop')
            else:
                emit({'reasoning_content':'资料已经检查，给出结论。'})
                emit({'content':('正文段落，供阅读与导航测试。\n\n'*12)+'```rust\nfn done() { println!("ok"); }\n```\n\n```diff\n--- a/sample.py\n+++ b/sample.py\n@@ -1 +1 @@\n-return 1\n+return 2\n```\n'})
                emit({},'stop',{'prompt_tokens':420,'completion_tokens':80,'total_tokens':500,'prompt_tokens_details':{'cached_tokens':100},'completion_tokens_details':{'reasoning_tokens':20}})
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


class ExperienceCase(unittest.TestCase):
    def setUp(self):
        self.f=MutationFixture(mode='simple',model_handler=ExperienceModel,port=47848)
        self.c=self.f.client;self.sid=self.f.sid
        (self.f.project/'folder').mkdir()
        (self.f.project/'folder'/'data.txt').write_text('immutable reference body\n',encoding='utf-8')

    def tearDown(self):
        self.f.close()

    def start(self,text='temporary task', sid=None):
        return self.c.call(f'/api/sessions/{sid or self.sid}/runs',{'client_message_id':identity(),'text':text})['run_id']

    def error(self,path,body,method='POST',code=None):
        with self.assertRaises(HTTPError) as error:
            self.c.call(path,body,method)
        value=json.load(error.exception)['error']
        if code:self.assertEqual(value['code'],code)
        self.assertFalse(value['message'].startswith(value['code']+':'))
        return value
