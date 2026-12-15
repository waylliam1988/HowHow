"""Line reads, progress guards and Stop reconciliation; all work stays in temporary projects."""
import json
import re
import sqlite3
import threading
import time
import uuid
from contextlib import closing
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright
from acceptance import MockModel
from mutation_acceptance import MutationFixture


def emit(handler, delta, finish=None):
    handler.wfile.write(('data: ' + json.dumps({'choices': [{'index': 0, 'delta': delta,
        'finish_reason': finish}]}) + '\n\n').encode())
    handler.wfile.flush()


class ReadModel(MockModel):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        f = self.server.fixture
        f.requests.append(request)
        number = len(f.requests)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        calls = []
        if f.mode == 'position':
            if number == 1:
                calls = [('grep', {'path': 'src', 'pattern': 'pub fn measure_request'})]
            elif number == 2:
                calls = [('read_file', {'path': 'src/context.rs', 'offset': 92, 'limit': 80})]
        elif f.mode == 'grep-options':
            if number == 1:
                calls = [('grep', {'path': 'src', 'pattern': r'marker\.|fallback', 'ignore_case': True,
                                   'glob': './**/*.rs', 'context': '1', 'limit': 1})]
            elif number == 2:
                result = next(m['content'] for m in request['messages']
                              if m.get('tool_call_id') == 'call-1-0')
                next_page = re.search(r'^\[续页：grep (\{.*\})\]$', result, re.MULTILINE)
                if next_page:
                    calls = [('grep', json.loads(next_page.group(1)))]
            elif number == 3:
                calls = [('grep', {'path': 'src/b.rs', 'pattern': 'call(a, b)'})]
            elif number == 4:
                calls = [('grep', {'path': 'src/b.rs', 'pattern': 'call(a, b)', 'regex': False})]
        elif f.mode == 'instruction-replay':
            if number <= len(f.instruction_calls):
                calls = [f.instruction_calls[number - 1]]
        elif f.mode == 'repeat':
            calls = [('read_file', {'path': 'sample.py'})]
        elif f.mode == 'batch_progress':
            if number <= 6:
                calls = [('read_file', {'path': 'sample.py'})]
            if number == 6:
                calls.append(('read_file', {'path': 'pages.txt'}))
        else:
            results = [m['content'] for m in request['messages'] if m['role'] == 'tool']
            if not results:
                calls = [('read_file', {'path': 'pages.txt', 'limit': 1})]
            elif next_page := re.search(r'\[续读(?:（字节上限）)?：同一路径，offset=(\d+)，limit=(\d+)\]$', results[-1]):
                offset, limit = map(int, next_page.groups())
                calls = [('read_file', {'path': 'pages.txt', 'offset': offset, 'limit': limit})]
        if calls:
            emit(self, {'tool_calls': [
                {'index': index, 'id': f'call-{number}-{index}', 'function': {
                    'name': name, 'arguments': json.dumps(args)}}
                for index, (name, args) in enumerate(calls)
            ]})
            emit(self, {}, 'tool_calls')
        else:
            emit(self, {'content': '读取完成，目标函数的实现已取得。'})
            emit(self, {}, 'stop')
        self.wfile.write(b'data: [DONE]\n\n')


def reads():
    reports = []
    for mode in ['position', 'repeat', 'batch_progress', 'pages']:
        f = MutationFixture(mode=mode, model_handler=ReadModel, port=47845)
        try:
            (f.project/'src').mkdir()
            (f.project/'src/.git').mkdir()
            (f.project/'src/picture.bin').write_bytes(b'\0\xff')
            source = ''.join('pub fn measure_request() { /* target */ }\r\n' if i == 92 else f'// line {i}\r\n'
                for i in range(1, 181))
            (f.project/'src/context.rs').write_bytes(source.encode())
            (f.project/'AGENTS.md').write_text('ROOT_RULE\n'+'所有检查保留真实证据。\n'*100, encoding='utf-8')
            (f.project/'src/AGENTS.md').write_text('CHILD_RULE: 先检查再给出结论。', encoding='utf-8')
            (f.project/'pages.txt').write_text(''.join(f'page {i}\n' for i in range(12)), encoding='utf-8')
            f.start()
            snapshot = f.client.wait_finished(f.sid)
            tools = [b for m in snapshot['messages'] for b in m['blocks'] if b['kind'] == 'tool']
            if mode == 'position':
                assert snapshot['runs'][-1]['state']['outcome'] == 'completed'
                assert tools[0]['result']['matches'][0]['line'] == 92
                assert tools[0]['result']['complete'] is True
                assert tools[0]['result']['skipped'] == {
                    'excluded_directory': 1, 'binary_or_non_utf8': 1,
                }
                result = tools[1]['result']
                assert result['content'].startswith('pub fn measure_request') and len(result['content'].splitlines()) == 80
                assert result['range']['end_line'] == 171 and result['next']['offset'] == 172
                assert result['unit'] == 'lines'
                forwarded = next(message['content'] for message in f.requests[-1]['messages']
                                 if message['role'] == 'tool' and message['tool_call_id'] == 'call-2-0')
                assert forwarded == ('src/context.rs · 第 92–171 行，共 180 行\n\n'
                                     + result['content'] + '\n\n[续读：同一路径，offset=172，limit=80]')
                assert 'read_scope' not in forwarded and 'read_scope' in result
                assert f.requests[-1]['messages'][0]['content'].count('ROOT_RULE') == 1
                assert 'CHILD_RULE' not in f.requests[-1]['messages'][0]['content']
                assert sum(m['content'].count('CHILD_RULE') for m in f.requests[-1]['messages']
                           if m['role'] == 'user') == 1
                for request in f.requests:
                    for m in request['messages']:
                        if m['role'] == 'tool':
                            assert 'ROOT_RULE' not in m['content'] and 'CHILD_RULE' not in m['content']
                assert tools[1]['metadata']['instruction_paths'] == ['src/AGENTS.md']
                preview = f.client.call(f'/api/sessions/{f.sid}/file', {'path': 'src/context.rs', 'offset': 0, 'limit': 80})
                assert len(preview['content'].encode()) == 80 and 'read_reference' not in preview
                reports.append({'case': mode, 'tools': len(tools), 'lines': [92, 171], 'instructions_once': True})
            elif mode == 'repeat':
                run = snapshot['runs'][-1]
                assert run['state']['outcome'] == 'failed' and run['error'].startswith('RepeatedRead:'), run
                assert len(tools) == 6 and all(b['state'] == 'ok' for b in tools)
                assert any('read_notice' in b['result'] for b in tools)
                forwarded = [message['content'] for request in f.requests
                             for message in request['messages'] if message['role'] == 'tool']
                assert any('[提示：' in result for result in forwarded)
                assert all(result.startswith('sample.py · 第 1–2 行，共 2 行\n\n') and '[续读' not in result
                           for result in forwarded)
                reports.append({'case': mode, 'successful_reads_before_guard': len(tools)})
            elif mode == 'batch_progress':
                assert '连续 5 次' in tools[-2]['result']['read_notice']
                assert tools[-1]['state'] == 'ok' and tools[-1]['result']['path'] == 'pages.txt'
                run = snapshot['runs'][-1]
                assert run['state']['outcome'] == 'completed', run
                final_request = f.requests[-1]
                assert any(m['role'] == 'tool' and m['tool_call_id'] == tools[-1]['call_id']
                           and 'page 11' in m['content']
                           for m in final_request['messages'])
                reports.append({'case': mode, 'continued_after_fifth_repeat': True})
            else:
                assert snapshot['runs'][-1]['state']['outcome'] == 'completed'
                assert len(tools) == 12 and all(b['state'] == 'ok' for b in tools)
                assert not any('read_notice' in b['result'] for b in tools)
                last = next(message['content'] for message in f.requests[-1]['messages']
                            if message['role'] == 'tool' and message['tool_call_id'] == 'call-12-0')
                assert tools[-1]['result']['complete'] is False
                assert last == 'pages.txt · 第 12–12 行，共 12 行\n\n' + tools[-1]['result']['content']
                reports.append({'case': mode, 'advancing_pages': len(tools)})
        finally:
            f.close()
    return reports


def instruction_snapshots():
    f = MutationFixture(mode='instruction-replay', model_handler=ReadModel, port=47845)
    try:
        for directory in ('src', 'other'):
            (f.project/directory).mkdir()
        root = f.project/'AGENTS.md'
        child = f.project/'src/AGENTS.md'
        root.write_text('BEFORE_FIRST_RUN', encoding='utf-8')
        f.client.call(f'/api/sessions/{f.sid}/context')
        root.write_text('ROOT_FIRST', encoding='utf-8')
        child.write_text('CHILD_FIRST', encoding='utf-8')
        for path in ('src/a.rs', 'src/b.rs', 'other/a.rs'):
            (f.project/path).write_text('const TARGET: i32 = 4;', encoding='utf-8')

        def run(calls):
            f.requests.clear()
            f.instruction_calls = calls
            f.start()
            result = f.client.wait_finished(f.sid)
            assert result['runs'][-1]['state']['outcome'] == 'completed', result['runs'][-1]
            assert len(f.requests) == len(calls) + 1
            for request in f.requests:
                assert 'ROOT_FIRST' in request['messages'][0]['content']
                assert 'ROOT_EDITED' not in request['messages'][0]['content']
                assert 'CHILD_FIRST' not in request['messages'][0]['content']
            assert all(marker not in json.dumps(result) for marker in
                       ('ROOT_FIRST', 'CHILD_FIRST', 'CHILD_EDITED', 'instruction_changes'))
            return result

        first_turn = run([('read_file', {'path': 'src/a.rs'}), ('read_file', {'path': 'src/b.rs'})])
        first_wire, discovered, continued = [request['messages'] for request in f.requests]
        assert discovered[:len(first_wire)] == first_wire
        assert continued[:len(discovered)] == discovered
        assert discovered[-2]['role'] == 'tool' and discovered[-1]['role'] == 'user'
        assert 'CHILD_FIRST' in discovered[-1]['content']
        assert json.dumps(continued).count('CHILD_FIRST') == 1
        old_boundary = first_turn['runs'][-1]['final_message_id']
        f.stop()
        root.write_text('ROOT_EDITED', encoding='utf-8')
        child.write_text('CHILD_EDITED', encoding='utf-8')
        f.launch()
        run([('glob', {'path': 'other', 'pattern': '*'}), ('read_file', {'path': 'src/a.rs'})])
        messages = [request['messages'] for request in f.requests]
        assert messages[0][:len(continued)] == continued
        assert 'CHILD_EDITED' not in json.dumps(messages[1])
        assert 'CHILD_EDITED' in messages[2][-1]['content']

        parent = f.sid
        f.sid = f.client.call(f'/api/sessions/{parent}/fork', {'message_id': old_boundary})['id']
        run([])
        branch = f.requests[0]['messages']
        assert 'CHILD_FIRST' in json.dumps(branch) and 'CHILD_EDITED' not in json.dumps(branch)
        f.sid = parent
        child.unlink()
        run([('glob', {'path': 'other', 'pattern': '*'}), ('grep', {'path': 'src', 'pattern': 'TARGET'})])
        assert '已移除' not in f.requests[1]['messages'][-1]['content']
        assert 'src/AGENTS.md 已移除' in f.requests[-1]['messages'][-1]['content']
        return {'append_only': True, 'restart_replays_original': True, 'fork': True,
                'scoped_removal': True, 'private_bodies': True}
    finally:
        f.close()


def legacy_instructions():
    f = MutationFixture(mode='instruction-replay', model_handler=ReadModel, port=47845)
    try:
        (f.project/'src').mkdir()
        (f.project/'src/main.rs').write_text('fn main() {}', encoding='utf-8')
        rule = f.project/'src/AGENTS.md'
        rule.write_text('OLD_SNAPSHOT', encoding='utf-8')
        f.instruction_calls = [('read_file', {'path': 'src/main.rs'})]
        f.start()
        assert f.client.wait_finished(f.sid)['runs'][-1]['state']['outcome'] == 'completed'
        f.stop()
        rule.write_text('RECOVERED_AT_UPGRADE', encoding='utf-8')
        database = f.data/'howhow.sqlite3'
        with closing(sqlite3.connect(database)) as db, db:
            raw, = db.execute('SELECT document FROM sessions WHERE id=?', (f.sid,)).fetchone()
            previous = json.loads(raw)
            previous.pop('project_instructions')
            db.execute('UPDATE sessions SET document=? WHERE id=?', (json.dumps(previous), f.sid))
            rows = db.execute('SELECT position,document FROM messages WHERE session_id=? ORDER BY position',
                              (f.sid,)).fetchall()
            for position, raw in rows:
                message = json.loads(raw)
                for block in message['blocks']:
                    if 'instruction_changes' in (block.get('metadata') or {}):
                        block['metadata'].pop('instruction_changes')
                        db.execute('UPDATE messages SET document=? WHERE session_id=? AND position=?',
                                   (json.dumps(message), f.sid, position))
            before = db.execute('SELECT document FROM messages WHERE session_id=? ORDER BY position',
                                (f.sid,)).fetchall()
        f.launch()
        f.requests.clear()
        f.instruction_calls = []
        f.start()
        assert f.client.wait_finished(f.sid)['runs'][-1]['state']['outcome'] == 'completed'
        wire = f.requests[0]['messages']
        assert 'RECOVERED_AT_UPGRADE' in wire[-1]['content']
        assert 'RECOVERED_AT_UPGRADE' not in json.dumps(wire[:-1])
        assert 'OLD_SNAPSHOT' not in json.dumps(wire)
        with closing(sqlite3.connect(database)) as db:
            after = db.execute('SELECT document FROM messages WHERE session_id=? ORDER BY position',
                               (f.sid,)).fetchall()
            assert after[:len(before)] == before
        return {'recovered_at_new_turn': True, 'old_messages_unchanged': True}
    finally:
        f.close()


def grep_options():
    f = MutationFixture(mode='grep-options', model_handler=ReadModel, port=47845)
    try:
        (f.project/'src').mkdir()
        (f.project/'.gitignore').write_bytes(b'/src/ignored.rs\n')
        (f.project/'src/ignored.rs').write_bytes(b'MARKER.\n')
        (f.project/'src/notes.txt').write_bytes(b'MARKER.\n')
        (f.project/'src/a.rs').write_bytes(b'before\nMARKER.\nafter\n')
        (f.project/'src/b.rs').write_bytes(b'MARKERx\nMARKER.\ncall(a, b)\n')
        f.start()
        snapshot = f.client.wait_finished(f.sid)
        results = [b['result'] for m in snapshot['messages'] for b in m['blocks'] if b['kind'] == 'tool']
        assert snapshot['runs'][-1]['state']['outcome'] == 'completed'
        assert len(results) == 4, results
        first, last, miss, literal = results
        assert [r['matches'][0]['path'] for r in (first, last)] == ['src/a.rs', 'src/b.rs']
        assert last['matches'][0]['line'] == 2
        schema = next(tool['function']['parameters'] for tool in f.requests[0]['tools']
                      if tool['function']['name'] == 'grep')
        assert schema['properties']['regex']['default'] is True
        assert first['next'] == {'path':'src', 'pattern':r'marker\.|fallback', 'regex':True, 'ignore_case':True,
                                 'glob':'./**/*.rs', 'context':1, 'offset':1, 'limit':1}
        assert [line['content'] for line in first['context_windows'][0]['lines']] == ['before', 'after']
        assert last['complete'] and last['skipped'] == {'gitignore':1}
        assert miss['regex'] and miss['complete'] and miss['matches'] == []
        assert not literal['regex'] and literal['matches'][0]['content'] == 'call(a, b)'
        receipts = {m['tool_call_id']: m['content'] for m in f.requests[-1]['messages']
                    if m['role'] == 'tool'}
        assert 'regex=false' in receipts['call-3-0']
        assert 'regex=false' not in receipts['call-4-0']
        assert snapshot['read_references'] == []
        return {'pages': 2, 'paths': ['src/a.rs', 'src/b.rs'], 'read_authority': False,
                'default_regex': True, 'literal_recovery': True}
    finally:
        f.close()


class WaitingModel(MockModel):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        f = self.server.fixture
        f.requests.append(request)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        try:
            if f.mode == 'summary' and 'tools' in request:
                number = len(f.requests)
                if number == 1:
                    emit(self, {'reasoning_content': 'current evidence and why it matters. ' * 220})
                emit(self, {'tool_calls': [{'index': 0, 'id': f'large-{number}', 'function': {
                    'name': 'read_file', 'arguments': json.dumps({'path': f'large-{number}.txt'})}}]})
                emit(self, {}, 'tool_calls')
                self.wfile.write(b'data: [DONE]\n\n')
                return
            emit(self, {'reasoning_content': '等待停止，原文保留。'})
            f.at_final.set()
            f.release.wait(20)
            emit(self, {'content': '结束'})
            emit(self, {}, 'stop')
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


def summary_stop():
    f = MutationFixture(mode='summary', model_handler=WaitingModel, port=47845)
    try:
        (f.project/'large-1.txt').write_text('let value = 1;\n'*400, encoding='utf-8')
        (f.project/'large-2.txt').write_text('let value = 2;\n'*1100, encoding='utf-8')
        connection = f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection', {**connection, 'context_capacity': 16384}, 'PUT')
        rid = f.start()
        assert f.at_final.wait(10)
        assert f.client.snapshot(f.sid)['runs'][-1]['state']['kind'] == 'compacting'
        identity = str(uuid.uuid4())
        f.client.call(f'/api/runs/{rid}/steering', {'client_message_id': identity, 'text': '整理期间的未发送原文'})
        started = time.monotonic()
        reply = f.client.call(f'/api/runs/{rid}/stop', {})
        snapshot = f.client.wait_finished(f.sid)
        elapsed = time.monotonic()-started
        assert elapsed < 2 and reply['state']['kind'] in ['stopping', 'finished']
        assert snapshot['runs'][-1]['state']['outcome'] == 'cancelled'
        assert next(m for m in snapshot['messages'] if m['id'] == identity)['delivery']['kind'] == 'not_sent'
        return {'cancelled_while_compacting_seconds': round(elapsed, 4), 'pending_preserved': True}
    finally:
        f.close()


class CompactionModel(MockModel):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(request)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        try:
            if 'tools' not in request:
                text = ('Merged notes retain both verified markers A and B.' if fixture.mode == 'merge'
                        else 'The search was verified. The active task retains the observed file paths.')
                emit(self, {'content': text})
                emit(self, {}, 'stop')
            elif fixture.mode == 'receipt_reduction':
                number = len(fixture.requests)
                if number <= 4:
                    emit(self, {'tool_calls': [{'index': 0, 'id': f'report-{number}', 'function': {
                        'name': 'read_file', 'arguments': json.dumps({'path': f'report-{number}.txt'})}}]})
                    emit(self, {}, 'tool_calls')
                else:
                    emit(self, {'content': 'REPORTS_OK'})
                    emit(self, {}, 'stop')
            elif fixture.mode == 'idle' and len(fixture.requests) >= 9:
                emit(self, {'content': 'COMPACTION_OK'})
                emit(self, {}, 'stop')
            elif any(str(message.get('content', '')).startswith('Current project state:')
                     for message in request['messages']):
                emit(self, {'content': 'COMPACTION_OK'})
                emit(self, {}, 'stop')
            else:
                number = len(fixture.requests)
                emit(self, {'reasoning_content': f'Observation {number}. ' + 'examined ordered source evidence ' * 265})
                emit(self, {'tool_calls': [{'index': 0, 'id': f'compaction-{number}', 'function': {
                    'name': 'glob', 'arguments': '{"pattern":"*.py"}'}}]})
                emit(self, {}, 'tool_calls')
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


def serial_summary(window, mode='over_limit'):
    f = MutationFixture(mode=mode, model_handler=CompactionModel, port=47845)
    try:
        connection = f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection', {**connection, 'context_capacity': window}, 'PUT')
        f.start()
        snapshot = f.client.wait_finished(f.sid)
        run = snapshot['runs'][-1]
        assert run['state']['outcome'] == 'completed', run
        committed = snapshot['projection']['last_attempt']
        assert any(block.get('text') == 'COMPACTION_OK'
                   for message in snapshot['messages'] for block in message['blocks'])
        if mode == 'idle':
            assert run['budget']['input_tokens'] >= run['budget']['hard_input_limit'] * .8
            time.sleep(.4)
            assert all('tools' in request for request in f.requests)
            assert committed['kind'] == 'none', committed
            return {'input_tokens': run['budget']['input_tokens'], 'summary_requests': 0}
        assert committed['kind'] == 'committed', committed
        assert committed['input_after'] <= committed['trigger'] < committed['input_before'], committed
        assert any(message['id'] == committed['summary_id'] and message['role'] == 'summary'
                   for message in snapshot['messages'])
        assert any(checkpoint['summary_id'] == committed['summary_id']
                   for checkpoint in snapshot['projection']['checkpoints'])
        summaries = [index for index, request in enumerate(f.requests) if 'tools' not in request]
        assert len(summaries) == 1 and summaries[0] == len(f.requests) - 2, summaries
        return {'input_before': committed['input_before'], 'input_after': committed['input_after'],
                'trigger': committed['trigger'], 'continued_with_summary': True}
    finally:
        f.close()


def receipt_reduction(overflow, with_previous_summary=False):
    f = MutationFixture(mode='receipt_reduction', model_handler=CompactionModel, port=47845)
    try:
        connection = f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection', {**connection, 'context_capacity': 24576}, 'PUT')
        # In the overflow case, the fourth receipt takes the request directly over the hard limit.
        reports = [f'REPORT_MARKER_{number}\n' + 'Observed build and test outcomes for this component.\n'
                   * (540 if overflow and number == 4 else 205)
                   for number in range(1, 5)]
        for number, report in enumerate(reports, 1):
            (f.project/f'report-{number}.txt').write_bytes(report.encode())
        expected_attempt = {'kind': 'none'}
        if with_previous_summary:
            f.stop()
            previous_run = str(uuid.uuid4())
            summary = {'id': str(uuid.uuid4()), 'run_id': previous_run, 'role': 'summary',
                       'delivery': None, 'step': 1, 'finish_reason': 'stop', 'blocks': [
                           {'id': str(uuid.uuid4()), 'kind': 'text', 'text': 'Previous verified checkpoint.'}]}
            expected_attempt = {'kind': 'committed', 'run_id': previous_run, 'summary_id': summary['id'],
                                'covered_messages': 6, 'input_before': 18000, 'input_after': 5000, 'trigger': 16384}
            pinned = {**summary, 'id': str(uuid.uuid4()), 'role': 'user',
                      'blocks': [{'id': str(uuid.uuid4()), 'kind': 'text', 'text': 'PINNED_OLD_INPUT'}]}
            source = {**summary, 'id': str(uuid.uuid4()), 'role': 'assistant',
                      'blocks': [{'id': str(uuid.uuid4()), 'kind': 'text', 'text': 'COVERED_OLD_BODY'}]}
            with closing(sqlite3.connect(f.data / 'howhow.sqlite3')) as db, db:
                stored = json.loads(db.execute('SELECT document FROM sessions WHERE id=?', (f.sid,)).fetchone()[0])
                stored['projection'].update(
                    checkpoints=[{'summary_id': summary['id'], 'source_ids': [source['id']]}],
                    last_attempt=expected_attempt,
                )
                db.execute('UPDATE sessions SET document=? WHERE id=?', (json.dumps(stored), f.sid))
                db.executemany('INSERT INTO messages(session_id,position,document) VALUES (?,?,?)',
                               [(f.sid, index, json.dumps(item))
                                for index, item in enumerate((pinned, source, summary))])
            f.launch()
        f.start()
        snapshot = f.client.wait_finished(f.sid)
        run = snapshot['runs'][-1]
        assert run['state']['outcome'] == 'completed', run
        assert len(f.requests) == 5 and all('tools' in request for request in f.requests)
        projection = snapshot['projection']
        if with_previous_summary:
            assert projection['checkpoints'] == [{'summary_id': summary['id'], 'source_ids': [source['id']]}]
            assert [message['id'] for message in snapshot['messages'][:3]] == [pinned['id'], source['id'], summary['id']]
            old_wire = [message['content'] for message in f.requests[0]['messages']]
            assert 'PINNED_OLD_INPUT' in old_wire and 'COVERED_OLD_BODY' not in old_wire
            assert any('Previous verified checkpoint.' in content for content in old_wire)
        expected = [f'REPORT_MARKER_{number}' for number in range(1, 5)]
        rendered = [message['content'] for message in f.requests[-1]['messages'] if message['role'] == 'tool']
        assert len(rendered) == 4
        first_visible = 2 if overflow else 0
        for marker, content in zip(expected[first_visible:], rendered[first_visible:]):
            assert marker in content
        if overflow:
            assert all(json.loads(content)['reduced'] for content in rendered[:2])
            assert len(projection['reduced_output_ids']) == 2
            original = f.client.call(f'/api/sessions/{f.sid}/outputs', {
                'output_id': projection['reduced_output_ids'][0], 'offset': 0, 'limit': 32768})
            assert json.loads(original['content'])['content'] == reports[0]
        else:
            assert projection['reduced_output_ids'] == []
            assert run['budget']['input_tokens'] * 5 >= run['budget']['hard_input_limit'] * 3
            for before, after in zip(f.requests, f.requests[1:]):
                previous = before['messages']
                assert after['messages'][:len(previous)] == previous
        assert run['budget']['input_tokens'] <= run['budget']['hard_input_limit']
        assert projection['last_attempt'] == expected_attempt, projection['last_attempt']
        return {'input_tokens': run['budget']['input_tokens'],
                'reduced_outputs': len(projection['reduced_output_ids']),
                'summary_requests': 0, 'last_attempt': projection['last_attempt']['kind']}
    finally:
        f.close()


def checkpoint_merge():
    f = MutationFixture(mode='merge', model_handler=CompactionModel, port=47845)
    try:
        connection = f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection', {**connection, 'context_capacity': 32768}, 'PUT')
        f.stop()
        prior_run = str(uuid.uuid4())

        def message(role, text):
            return {'id': str(uuid.uuid4()), 'role': role, 'run_id': prior_run,
                    'delivery': None, 'step': 1, 'finish_reason': 'stop',
                    'blocks': [{'id': str(uuid.uuid4()), 'kind': 'text', 'text': text}]}

        raw = [message('assistant', f'ORIGINAL_{name} ' + 'Archived raw observation. ' * 2800)
               for name in ('A', 'B')]
        summaries = [message('summary', f'Checkpoint {name}. ' * 100) for name in ('A', 'B')]
        # Cross the input limit with two checkpoints and leave room for the merged one.
        latest = message('assistant', 'x' * 86600)
        latest['blocks'][0]['kind'] = 'reasoning'
        latest['finish_reason'] = 'tool_calls'
        latest['blocks'].append({
            'id': str(uuid.uuid4()), 'kind': 'tool', 'name': 'glob', 'arguments': '{}',
            'call_id': 'latest-tool', 'state': 'ok', 'result': {'status': 'ok', 'paths': []},
            'output_id': 'latest-tool',
        })
        with closing(sqlite3.connect(f.data / 'howhow.sqlite3')) as db, db:
            stored = json.loads(db.execute('SELECT document FROM sessions WHERE id=?', (f.sid,)).fetchone()[0])
            stored['projection']['checkpoints'] = [
                {'summary_id': summary['id'], 'source_ids': [original['id']]}
                for original, summary in zip(raw, summaries)
            ]
            db.execute('UPDATE sessions SET document=? WHERE id=?', (json.dumps(stored), f.sid))
            db.executemany('INSERT INTO messages(session_id,position,document) VALUES (?,?,?)',
                           [(f.sid, index, json.dumps(item))
                            for index, item in enumerate([*raw, latest, *summaries])])
        f.launch()
        f.start()
        snapshot = f.client.wait_finished(f.sid)
        run = snapshot['runs'][-1]
        assert run['state']['outcome'] == 'completed', run
        requests = [request for request in f.requests if 'tools' not in request]
        assert len(requests) == 1, len(requests)
        summary = requests[0]
        source = summary['messages'][-1]['content']
        assert 'Checkpoint A.' in source and 'Checkpoint B.' in source
        assert 'ORIGINAL_' not in source
        assert summary['max_tokens'] == 1536, summary['max_tokens']
        [checkpoint] = snapshot['projection']['checkpoints']
        assert checkpoint['source_ids'] == [item['id'] for item in raw]
        committed = snapshot['projection']['last_attempt']
        assert committed['input_after'] <= committed['trigger'] < committed['input_before']
        return {'input_before': committed['input_before'], 'input_after': committed['input_after'],
                'summary_requests': 1, 'source_ids_preserved': True}
    finally:
        f.close()


def browser_stops():
    reports = []
    with sync_playwright() as p:
        browser = p.chromium.launch(channel='msedge', headless=True)
        try:
            for mode in ['delayed', 'lost', 'stale', 'unconfirmed', 'switch']:
                f = MutationFixture(model_handler=WaitingModel, port=47845)
                held = []
                stop_response = []
                context = browser.new_context(viewport={'width': 1440, 'height': 1000}, reduced_motion='reduce')
                context.add_init_script(f"localStorage.setItem('howhow.last-session','{f.sid}')")
                page = context.new_page()
                errors = []
                page.on('pageerror', lambda e: errors.append(str(e)))
                try:
                    rid = f.start()
                    assert f.at_final.wait(10)
                    pending_id = str(uuid.uuid4())
                    f.client.call(f'/api/runs/{rid}/steering', {'client_message_id': pending_id, 'text': '停止后应标为未发送'})
                    before_stop = f.client.snapshot(f.sid)
                    page.route(re.compile(r'/api/sessions(?:/[^/?]+)?/events(?:\?|$)'), lambda route: held.append(route))
                    def intercept(route):
                        if mode == 'unconfirmed':
                            held.append(route)
                            return
                        response = route.fetch()
                        if mode == 'lost':
                            route.abort()
                        else:
                            stop_response.append((route, response))
                    page.route('**/api/runs/*/stop', intercept)
                    page.goto(f.client.url)
                    page.wait_for_selector('#send[aria-label="停止"]')
                    page.locator('#send').click()
                    if mode in ['delayed', 'switch', 'stale']:
                        page.wait_for_function("()=>document.querySelector('#send').getAttribute('aria-label')==='正在请求停止'")
                        assert page.locator('#send').is_disabled()
                        page.locator('#draft').fill('停止等待时输入，不能丢失')
                        assert len(stop_response) == 1
                        if mode == 'switch':
                            page.locator('#new-chat').click()
                            page.wait_for_function("()=>document.querySelector('#title').textContent==='新对话'")
                            page.locator('#draft').fill('新对话的原草稿')
                        route, response = stop_response.pop()
                        route.fulfill(response=response)
                    if mode == 'unconfirmed':
                        page.wait_for_function("()=>document.querySelector('#notice').textContent.includes('停止尚未确认')", timeout=17000)
                        assert page.locator('#send').is_enabled()
                        assert f.client.snapshot(f.sid)['runs'][-1]['state']['kind'] != 'finished'
                        reports.append({'case': mode, 'bounded_feedback_and_retry': True})
                    elif mode == 'switch':
                        page.wait_for_timeout(600)
                        assert page.locator('#title').inner_text() == '新对话'
                        assert page.locator('#draft').inner_text() == '新对话的原草稿'
                        reports.append({'case': mode, 'late_reply_keeps_new_chat': True})
                    else:
                        page.wait_for_function("()=>document.querySelector('.turn-label')?.textContent==='已停止'")
                        page.wait_for_function("()=>[...document.querySelectorAll('.pending-caption')].some(e=>e.textContent.includes('未发送'))")
                        if mode == 'stale':
                            stream = next(route for route in held if urlsplit(route.request.url).path == f'/api/sessions/{f.sid}/events')
                            held.remove(stream)
                            stream.fulfill(content_type='text/event-stream', body='event: snapshot\ndata: '+json.dumps(before_stop)+'\n\n')
                            page.wait_for_timeout(300)
                            assert page.locator('.turn-label').inner_text() == '已停止'
                            assert any('未发送' in value for value in page.locator('.pending-caption').all_text_contents())
                        control = page.locator('[data-turn-process]')
                        assert control.is_disabled()
                        assert control.locator('svg').get_attribute('hidden') is not None
                        assert control.locator('svg').is_hidden()
                        assert page.locator('#send').get_attribute('aria-label') == '发送'
                        if mode == 'delayed':
                            assert page.locator('#draft').inner_text() == '停止等待时输入，不能丢失'
                        reports.append({'case': mode, 'terminal_without_sse': True, 'disabled_svg_hidden': True})
                    assert not errors, errors
                finally:
                    # HTTP 204 tells EventSource not to reconnect during teardown.
                    for route in held:
                        try:
                            route.fulfill(status=204)
                        except Exception:
                            pass
                    page.wait_for_timeout(30)
                    context.close()
                    f.close()
        finally:
            browser.close()
    return reports


def main():
    result = {'reads': reads(), 'instruction_snapshots': instruction_snapshots(),
        'legacy_instructions': legacy_instructions(),
        'grep_options': grep_options(), 'summary_stop': summary_stop(),
        'serial_summary': [serial_summary(window) for window in (16384, 24576, 32768)],
        'idle_summary': serial_summary(32768, mode='idle'),
        'preserved_receipts': receipt_reduction(False),
        'reduced_at_hard_limit': receipt_reduction(True),
        'previous_summary_preserved': receipt_reduction(True, with_previous_summary=True),
        'checkpoint_merge': checkpoint_merge(),
        'browser': browser_stops(),
        'outcome': 'passed', 'user_projects_modified': False}
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
