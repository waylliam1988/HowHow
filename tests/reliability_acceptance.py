"""Large histories, service metadata, and the reported UI regressions in disposable projects."""
import json
import sqlite3
import threading
import uuid
import time
from contextlib import closing
from pathlib import Path
from urllib.request import Request,urlopen
from playwright.sync_api import sync_playwright
from acceptance import MockModel
from mutation_acceptance import MutationFixture


class LargeModel(MockModel):
    def do_POST(self):
        request=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        f=self.server.fixture;f.requests.append(request);number=len(f.requests)
        self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
        def emit(delta,finish=None):
            self.wfile.write(('data: '+json.dumps({'choices':[{'index':0,'delta':delta,'finish_reason':finish}]})+'\n\n').encode());self.wfile.flush()
        if number==1:
            emit({'tool_calls':[{'index':i,'id':f'large-{i}','type':'function','function':{'name':'read_file','arguments':json.dumps({'path':f'large{i}.txt','limit':2000})}} for i in range(24)]})
            emit({},'tool_calls')
        else:
            f.at_final.set()
            for i in range(20):emit({'content':f'STREAM_PROBE {i}\n'});time.sleep(.06)
            f.release.wait(20);emit({},'stop')
        self.wfile.write(b'data: [DONE]\n\n')


def event(response):
    kind='';lines=[]
    while True:
        line=response.readline().decode().rstrip('\r\n')
        if not line and lines:return kind,json.loads('\n'.join(lines))
        if line.startswith('event:'):kind=line[6:].strip()
        if line.startswith('data:'):lines.append(line[5:].strip())


def large_history():
    f=MutationFixture(model_handler=LargeModel,port=47844)
    try:
        for index in range(24): (f.project/f'large{index}.txt').write_text('// fixture\n'+'x'*32700,encoding='utf-8')
        connection=f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection',{**connection,'context_capacity':1048576,'input_limit':900000},'PUT')
        with closing(sqlite3.connect(f.data/'howhow.sqlite3')) as db:
            db.executescript('CREATE TABLE audit(count INTEGER); INSERT INTO audit VALUES(0); CREATE TRIGGER updates AFTER UPDATE ON messages BEGIN UPDATE audit SET count=count+1; END;')
        request=Request(f.client.url+f'/api/sessions/{f.sid}/events',headers={'X-HowHow-Token':f.client.token})
        sizes=[];writes=[]
        with urlopen(request,timeout=20) as response:
            assert event(response)[0]=='snapshot';f.start()
            while len(sizes)<5:
                kind,value=event(response)
                if kind=='patch' and any('STREAM_PROBE' in json.dumps(change['message']) for change in value['messages']):
                    sizes.append(len(json.dumps(value).encode()))
                    with closing(sqlite3.connect(f.data/'howhow.sqlite3')) as db:writes.append(db.execute('SELECT count FROM audit').fetchone()[0])
        assert len(set(writes))==1,('stream wrote SQLite',writes)
        assert max(sizes)<8192,sizes
        snapshot=f.finish();full=len(json.dumps(snapshot).encode());assert full>750000,full
        assert len([b for m in snapshot['messages'] for b in m['blocks'] if b['kind']=='tool' and b['state']=='ok'])==24
        with closing(sqlite3.connect(f.data/'howhow.sqlite3')) as db:
            metadata=len(db.execute('SELECT document FROM sessions WHERE id=?',(f.sid,)).fetchone()[0])
        assert metadata<16384,metadata
        return {'full_snapshot_bytes':full,'stream_patch_bytes':sizes,'sqlite_writes_during_stream':max(writes)-min(writes),'session_metadata_bytes':metadata,'ordered_file_results':24}
    finally:f.close()


class MetadataModel(MockModel):
    def do_GET(self):
        mode=self.server.fixture.mode
        row={'id':'mock'};values={}
        if mode=='vllm':row.update(max_model_len=8192,max_output_tokens=768,supported_reasoning_efforts=['none','low','high'])
        if mode=='llama':values['/props']={'chat_template':'{{enable_thinking}}','default_generation_settings':{'n_ctx':8192}}
        if mode=='ollama':values['/api/ps']={'models':[{'name':'mock','context_length':4096}]}
        if mode.startswith('kobold'):values.update({'/api/v1/model':{'result':'mock'},'/api/extra/version':{'result':'KoboldCpp','version':'1.118.0','jinja':True},'/props':{'model_path':'mock','chat_template':'{{content}}' if mode=='kobold_plain' else '{{enable_thinking}}'},'/api/extra/true_max_context_length':{'value':65536}})
        values['/v1/models']={'data':[row]}
        self.send_response(200 if self.path in values else 404);self.send_header('Content-Type','application/json');self.end_headers();self.wfile.write(json.dumps(values.get(self.path,{})).encode())


def model_metadata():
    results=[]
    for mode,capacity,kind in [('vllm',8192,'levels'),('llama',8192,'toggle'),('ollama',4096,'unknown'),('kobold',65536,'levels')]:
        f=MutationFixture(mode=mode,model_handler=MetadataModel,port=47844)
        try:
            connection=f.client.call('/api/bootstrap')['connection']
            catalog=f.client.call('/api/models',{'base_url':connection['base_url']})
            model=catalog['data'][0];assert model['context_capacity']==capacity,model
            assert model['capability']['kind']==kind,model
            assert connection['context_capacity']==capacity,connection
            assert connection['context_capacity_detected'],connection
            if mode == 'vllm':
                assert connection['max_output_tokens'] == 768, connection
            results.append({'service':mode,'capacity':capacity,'controls':model['capability']})
        finally:f.close()
    return results


class RepairModel(MockModel):
    def do_POST(self):
        request=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        f=self.server.fixture;f.requests.append(request);number=len(f.requests)
        self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
        if number<=3:
            delta={'tool_calls':[{'index':0,'id':f'repair-{number}','function':{'name':'read_file','arguments':json.dumps({'path':'missing.txt' if number<3 else 'sample.py'})}}]};finish='tool_calls'
        else:delta={'content':'已纠正路径并完成真实读取。'};finish='stop'
        for content,reason in [(delta,None),({},finish)]:self.wfile.write(('data: '+json.dumps({'choices':[{'index':0,'delta':content,'finish_reason':reason}]})+'\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')


def tool_repair():
    f=MutationFixture(model_handler=RepairModel,port=47844)
    try:
        f.start();snapshot=f.client.wait_finished(f.sid)
        assert snapshot['runs'][-1]['state']['outcome']=='completed',snapshot['runs'][-1]
        states=[b['state'] for m in snapshot['messages'] for b in m['blocks'] if b['kind']=='tool'];assert states==['error','error','ok'],states
        return {'model_corrected_on_third_attempt':True,'tool_states':states,'automatic_side_effect_retries':0}
    finally:f.close()


class CountModel(MetadataModel):
    def do_POST(self):
        body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        f=self.server.fixture
        if self.path=='/api/extra/tokencount':
            f.count_calls += 1
            f.count_requests.append(body)
            if f.count_calls >= f.count_block_at:
                f.count_entered.set()
                f.count_release.wait(10)
            self.send_response(200);self.send_header('Content-Type','application/json');self.end_headers()
            try:self.wfile.write(b'{"value":1234}')
            except OSError:pass
        else:
            f.requests.append(body);self.send_response(200);self.send_header('Content-Type','text/event-stream');self.end_headers()
            for delta,finish in [({'content':'完成'},None),({},'stop')]:
                self.wfile.write(('data: '+json.dumps({'choices':[{'index':0,'delta':delta,'finish_reason':finish}]})+'\n\n').encode())
            self.wfile.write(b'data: [DONE]\n\n')


def tokenizer_races():
    f=MutationFixture(mode='kobold',model_handler=CountModel,port=47844)
    f.count_calls = 0
    f.count_requests = []
    f.count_block_at = 1
    f.count_entered = threading.Event()
    f.count_release = threading.Event()
    try:
        run=f.start();assert f.count_entered.wait(5)
        identity=str(uuid.uuid4());f.client.call(f'/api/runs/{run}/steering',{'client_message_id':identity,'text':'计数期间撤回的补充'})
        withdrawn=f.client.call(f'/api/runs/{run}/steering/{identity}/withdraw',{})
        assert withdrawn['delivery']['kind']=='withdrawn',withdrawn
        f.count_release.set();snapshot=f.client.wait_finished(f.sid)
        assert snapshot['runs'][-1]['budget']['counting']=='koboldcpp_chat_template'
        assert snapshot['runs'][-1]['budget']['input_tokens']==1234
        assert f.count_calls>=2 and len(f.requests)==1
        assert '计数期间撤回的补充' not in json.dumps(f.requests[0],ensure_ascii=False)
        f.count_entered.clear();f.count_release.clear();run=f.start();assert f.count_entered.wait(5)
        identity=str(uuid.uuid4());f.client.call(f'/api/runs/{run}/steering',{'client_message_id':identity,'text':'停止后保留的原文'})
        f.client.call(f'/api/runs/{run}/stop',{});snapshot=f.client.wait_finished(f.sid)
        assert snapshot['runs'][-1]['state']['outcome']=='cancelled'
        message=next(m for m in snapshot['messages'] if m['id']==identity);assert message['delivery']['kind']=='not_sent'
        assert len(f.requests)==1
        f.count_entered.clear()
        f.count_release.clear()
        f.count_block_at = f.count_calls + 1
        f.start()
        assert f.count_entered.wait(5)
        stale_request = f.count_requests[-1]
        assert len(stale_request['tools']) == 8
        assert 'PowerShell' in stale_request['messages'][0]['content']
        f.client.call(f'/api/sessions/{f.sid}/permission', 'read_only', 'PUT')
        f.count_release.set()
        snapshot = f.client.wait_finished(f.sid)
        assert snapshot['runs'][-1]['state']['outcome'] == 'completed'
        assert len(f.requests) == 2
        fresh_request = f.requests[-1]
        assert fresh_request == f.count_requests[-1]
        assert {row['function']['name'] for row in fresh_request['tools']} == {
            'glob', 'grep', 'read_file', 'read_output',
        }
        assert 'PowerShell' not in fresh_request['messages'][0]['content']
        assert 'write_file' not in fresh_request['messages'][0]['content']
        return {'withdrawal_before_admission': True, 'stop_during_count_preserves_input': True,
                'permission_change_rebuilds_request': True, 'generation_requests': len(f.requests)}
    finally:f.count_release.set();f.close()


def plain_tokenizer():
    f=MutationFixture(mode='kobold_plain',model_handler=CountModel,port=47844)
    f.count_calls = 0
    f.count_requests = []
    f.count_block_at = 1
    f.count_entered = threading.Event()
    f.count_release = threading.Event()
    try:
        assert f.client.call('/api/bootstrap')['connection']['reasoning_capability']['kind']=='unknown'
        f.count_release.set();f.start();snapshot=f.client.wait_finished(f.sid)
        budget=snapshot['runs'][-1]['budget']
        assert budget['counting']=='koboldcpp_chat_template' and budget['input_tokens']==1234,budget
        assert f.count_calls == 1, f.count_calls
        assert f.requests == f.count_requests
        return {'no_thinking_capability':True,'actual_request_count':True,'counts_per_unchanged_step':f.count_calls}
    finally:f.count_release.set();f.close()


def browser_regressions():
    f=MutationFixture(port=47844);checks=[]
    try:
        with sync_playwright() as p:
            browser=p.chromium.launch(channel='msedge',headless=True)
            context=browser.new_context(viewport={'width':1440,'height':1000},reduced_motion='reduce')
            context.add_init_script(f"localStorage.setItem('howhow.last-session','{f.sid}')")
            page=context.new_page();errors=[];page.on('pageerror',lambda error:errors.append(str(error)))
            page.goto(f.client.url);page.wait_for_selector('#draft[contenteditable=true]');page.locator('#draft').fill('已有草稿，不能丢失')
            nav=f.client.call('/api/navigation');f.client.call('/api/navigation',{'action':'view','group_by':nav['group_by'],'order_by':nav['order_by'],'archived_filter':'only'})
            page.wait_for_function("()=>document.querySelector('#workspace-browser').dataset.archivedFilter==='only'")
            paths=[str(f.project/'missing'),str(f.project)]
            def picker(route):
                request=route.request.post_data_json;route.fulfill(json={'id':request['id'],'kind':'selected','path':paths.pop(0)})
            page.route('**/api/pickers',picker)
            page.locator('#add-workspace').click();page.wait_for_selector('#project-dialog[open]')
            assert page.locator('#notice').inner_text()=='这个目录不存在，请重新选择。'
            page.keyboard.press('Escape');page.locator('#add-workspace').click()
            page.wait_for_function("()=>document.querySelector('#workspace-browser').dataset.archivedFilter==='default'")
            page.wait_for_function("()=>document.querySelector('#notice').hidden")
            assert page.locator('[data-session-id][aria-selected=true]').count()==1
            assert f.client.snapshot(f.sid)['draft']['text']=='已有草稿，不能丢失'
            checks.append('失败目录提示后成功选择真实目录：旧错误清除、仅归档自动恢复、当前项目/新会话可见、原草稿保留')
            page.locator('#settings').click();page.get_by_role('button',name='模型',exact=True).click();page.get_by_role('button',name='当前连接与自动检测',exact=True).click()
            page.locator('#connection-form select option').wait_for(state='attached')
            page.route('**/api/models',lambda route:route.fulfill(json={'base_url':'http://127.0.0.1:8080/v1','data':[{'id':'mock','name':'短模型名','context_capacity':8192,'capability':{'kind':'unknown'}}]}))
            page.locator('#detect-models').click()
            page.locator('#connection-form [data-model-capacity] [role=status]').wait_for()
            assert '8,192 token' in page.locator('#connection-form [data-model-capacity]').inner_text()
            assert page.locator('[name=base_url]').input_value()=='http://127.0.0.1:8080/v1'
            assert page.locator('#connection-form [name=context_capacity], #connection-form [name=max_output_tokens], #connection-form [name=input_limit], #connection-form [name=chat_template]').count() == 0
            page.keyboard.press('Escape');page.unroute('**/api/models')
            page.locator('#settings').click();page.get_by_role('button',name='模型',exact=True).click();page.get_by_role('button',name='当前连接与自动检测',exact=True).click()
            page.locator('#connection-form [name=context_capacity]').wait_for()
            assert page.locator('#connection-form [name=context_capacity]').input_value() == '65536'
            page.keyboard.press('Escape')
            checks.append('自动检测只读显示容量，服务缺少容量时才提供手填入口')
            literal='````\n<script>window.injected=true</script>\n`````\n中文\n'
            (f.project/'fences.md').write_text(literal,encoding='utf-8')
            page.evaluate("async text=>{const {renderCode}=await import('/markdown.js');const host=document.createElement('div');host.id='literal-fixture';document.body.append(host);renderCode(host,text,'markdown')}",literal)
            page.wait_for_function("text=>document.querySelector('#literal-fixture code').textContent===text",arg=literal)
            assert not page.evaluate('()=>window.injected')
            checks.append('文件按原文展示四/五反引号、HTML 与末尾换行，不经过 Markdown 解析')
            storage=page.evaluate("""async()=>{
                localStorage.setItem('howhow.draft.protected','原草稿');
                localStorage.setItem('howhow.ui-state.index',JSON.stringify([['howhow.draft.protected',{used:0,bytes:2}]]));
                const {uiStorage}=await import('/ui-state.js?quota-test');
                for(let i=0;i<1400;i++)uiStorage.setItem('howhow.disclosure.test'+i,'x'.repeat(1000));
                const keys=Object.keys(localStorage).filter(key=>key.startsWith('howhow.disclosure.test'));
                const bytes=keys.reduce((n,key)=>n+(key.length+localStorage.getItem(key).length)*2,0);
                const before=localStorage.getItem('howhow.draft.protected');
                const real=Storage.prototype.setItem;Storage.prototype.setItem=function(){throw new DOMException('quota','QuotaExceededError')};
                let result;try{result=uiStorage.setItem('howhow.turn.quota','open');}finally{Storage.prototype.setItem=real;}
                return {count:keys.length,bytes,preserved:before===localStorage.getItem('howhow.draft.protected'),quiet:result===false};
            }""")
            assert storage['count']<=1024 and storage['bytes']<=512*1024 and storage['preserved'] and storage['quiet'],storage
            checks.append('UI 状态 LRU 上限与配额失败不抛异常；损坏索引也不能删除草稿')
            message=page.evaluate("async()=>{const {humanError}=await import('/errors.js');return humanError('SummaryStillNearTrigger: 整理后输入偏大，继续当前任务。')}")
            assert message=='整理后输入偏大，继续当前任务。'
            assert not errors,errors
            browser.close()
        return {'checks':checks,'storage':storage}
    finally:f.close()


def main():
    report={'user_projects_modified':False,'large_history':large_history(),'metadata':model_metadata(),'tokenizer_races':tokenizer_races(),'plain_tokenizer':plain_tokenizer(),'repair':tool_repair(),'browser':browser_regressions(),'outcome':'passed'}
    print(json.dumps(report,ensure_ascii=False,indent=2))

if __name__=='__main__':main()
