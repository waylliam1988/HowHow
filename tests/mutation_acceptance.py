"""Stage-two tools through real HTTP/model batches; all project files are isolated fixtures."""

import json
import os
import sqlite3
import subprocess
import tempfile
import threading
import time
import unittest
import uuid
from contextlib import closing
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError

from acceptance import Client, MockModel, ROOT


ORIGINAL = '\ufeffdef value():\r\n    return 1  \r\n'.encode()
DELETED = '待删除的中文原文\r\n'.encode()


class EditModel(MockModel):
    final_text = '文件工具已完成；请检查真实 diff。'

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(request)
        number = len(fixture.requests)
        calls = []
        if fixture.mode == 'repeat-unchanged':
            calls = {
                1: [('original', 'read_file', {'path': 'sample.py'})],
                2: [('unchanged-1', 'edit', {'path': 'sample.py', 'old_string': 'return 1',
                                            'new_string': 'return 1'})],
                3: [('reread', 'read_file', {'path': './sample.py'})],
                4: [('unchanged-2', 'edit', {'filePath': './sample.py', 'replacements': [
                    {'old_string': 'return 1', 'new_string': 'return 1'}]})],
                5: [('unchanged-3', 'edit', {'path': 'sample.py', 'old_string': 'return 1',
                                            'new_string': 'return 1'}),
                    ('must-stop', 'write_file', {'path': 'unexpected.txt', 'content': 'unexecuted'})],
            }.get(number, [])
        elif fixture.mode == 'protected-data':
            if number == 1:
                profile = 'RUNTIME-PROFILE' if os.name == 'nt' else 'runtime-profile'
                internal = f'{profile}/backups/internal.txt'
                calls = [
                    ('project-glob', 'glob', {'pattern': '**/*.txt'}),
                    ('project-grep', 'grep', {'path': '.', 'pattern': 'protection-marker', 'include_ignored': True}),
                    ('data-glob', 'glob', {'path': profile}),
                    ('data-grep', 'grep', {'path': internal, 'pattern': 'protection-marker'}),
                    ('data-read', 'read_file', {'path': internal}),
                    ('data-write', 'write_file', {'path': f'{profile}/new.txt', 'content': 'blocked'}),
                    ('data-edit', 'edit', {'path': internal, 'content': 'blocked'}),
                    ('data-delete', 'delete_file', {'path': internal}),
                ]
        elif fixture.mode == 'recover-range':
            old = ''.join(f'行 {line:02d} before\n' for line in range(50, 62))
            edit = {'path': 'target.txt', 'old_string': old, 'new_string': 'updated\n'}
            if number == 1:
                calls = [('head', 'read_file', {'path': 'target.txt', 'limit': 3})]
            elif number in (2, 4):
                calls = [('attempt', 'edit', edit)]
            elif number == 3:
                error = json.loads(request['messages'][-1]['content'])['error']
                calls = [('recover', 'read_file', error['next_action']['arguments'])]
        elif fixture.mode == 'path-recovery':
            if number == 1:
                calls = [
                    ('typo', 'read_file', {'path': 'src/conifg.ts'}),
                    ('directory', 'read_file', {'path': 'src'}),
                    ('parent-typo', 'edit', {'path': 'src/Componets/ui.ts', 'content': 'forbidden'}),
                    ('grep-typo', 'grep', {'path': 'src/config.js', 'pattern': 'enabled'}),
                    ('parent-read', 'read_file', {'path': 'src/Componets/ui.ts'}),
                ]
            elif number == 2:
                errors = {message['tool_call_id']: json.loads(message['content'])['error']
                          for message in request['messages'] if message['role'] == 'tool'}
                candidate = errors['typo']['candidates'][0]
                action = errors['directory']['next_action']
                calls = [('correct', 'read_file', {'path': candidate}),
                         ('list', action['tool'], action['arguments']),
                         ('premature', 'edit', {'path': candidate, 'content': 'forbidden'})]
            elif number == 3:
                calls = [('edit-correct', 'edit', {'path': 'src/config.ts',
                          'old_string': 'enabled = false', 'new_string': 'enabled = true'})]
        elif fixture.mode == 'guards' and number == 1:
            calls = [('first', 'read_file', {'path': 'sample.py', 'offset': 1, 'limit': 1}),
                     ('last', 'read_file', {'path': 'sample.py', 'offset': 3, 'limit': 1}),
                     ('early-edit', 'edit', {'path': 'sample.py', 'replacements': [
                         {'old_string': 'first', 'new_string': 'too early'}]}),
                     ('read-delete', 'read_file', {'path': 'delete.txt', 'limit': 1}),
                     ('early-delete', 'delete_file', {'path': 'delete.txt'})]
        elif fixture.mode == 'guards' and number == 2:
            calls = [('gap', 'edit', {'path': 'sample.py', 'replacements': [
                         {'old_string': 'first\nunread\nlast', 'new_string': 'must not write'}]}),
                     ('incomplete', 'edit', {'path': 'sample.py', 'content': 'must not write'}),
                     ('separate', 'edit', {'path': './sample.py', 'replacements': [
                         {'old_string': 'first', 'new_string': 'FIRST'},
                         {'old_string': 'last', 'new_string': 'LAST'}]}),
                     ('delete', 'delete_file', {'path': 'delete.txt'})]
        elif fixture.mode == 'guards':
            fixture.at_final.set()
            fixture.release.wait(20)
        elif fixture.mode == 'write-credentials':
            calls = {
                1: [('head', 'read_file', {'path': 'sample.py', 'offset': 1, 'limit': 1}),
                    ('last', 'read_file', {'path': 'sample.py', 'offset': 3, 'limit': 1}),
                    ('create', 'write_file', {'path': 'nested/fresh.txt', 'content': 'first'}),
                    ('same-create', 'edit', {'path': 'nested/fresh.txt', 'content': 'forbidden'})],
                2: [('grow', 'edit', {'path': 'sample.py', 'old_string': 'head', 'new_string': 'header-long\nextra'}),
                    ('same-edit', 'edit', {'path': 'sample.py', 'old_string': 'header-long', 'new_string': 'forbidden'}),
                    ('delete-unread', 'delete_file', {'path': 'nested/fresh.txt'})],
                3: [('tail', 'read_file', {'path': 'sample.py', 'offset': 5, 'limit': 1}),
                    ('overwrite-created', 'edit', {'path': 'nested/fresh.txt', 'content': 'second'})],
                4: [('unread-gap', 'edit', {'path': 'sample.py', 'old_string': 'unread', 'new_string': 'forbidden'}),
                    ('mixed', 'edit', {'path': 'sample.py', 'replacements': [
                        {'old_string': 'header-long', 'new_string': 'h'},
                        {'old_string': 'last', 'new_string': 'bottom'},
                        {'old_string': 'tail', 'new_string': 'end'}]}),
                    ('after-overwrite', 'edit', {'path': 'nested/fresh.txt', 'old_string': 'second', 'new_string': 'third'})],
                5: [('after-shrink', 'edit', {'path': 'sample.py', 'old_string': 'bottom', 'new_string': 'bottom-final'}),
                    ('delete-stale', 'delete_file', {'path': 'sample.py'})],
            }.get(number, [])
            if not calls:
                fixture.at_final.set()
                fixture.release.wait(20)
        elif fixture.mode == 'new-run-credentials':
            if number == 1:
                calls = [('cross-run', 'edit', {'path': 'nested/fresh.txt', 'content': 'forbidden'})]
            else:
                fixture.at_final.set()
                fixture.release.wait(20)
        elif number == 1:
            calls = [('read', 'read_file', {'path': 'sample.py'}),
                     ('read-delete', 'read_file', {'path': 'delete.txt'})]
        elif number == 2:
            calls = [('edit', 'edit', {'path': 'sample.py', 'replacements': [
                         {'old_string': '  return 1\n', 'new_string': '  return 2\n'}]}),
                     ('delete', 'delete_file', {'path': 'delete.txt'}),
                     ('create', 'write_file', {'path': 'created.txt', 'content': ''.join(f'新建内容 {index}\n' for index in range(35))})]
        elif fixture.mode == 'external' and number == 3:
            (fixture.project / 'sample.py').write_bytes('\ufeffdef value():\r\n    return 20\r\n'.encode())
            calls = [('reread', 'read_file', {'path': 'sample.py'}),
                     ('stale', 'edit', {'path': 'sample.py', 'content': 'must not write'})]
        elif number == 3:
            calls = [('reread', 'read_file', {'path': 'sample.py'})]
        elif number == 4:
            old, new = ('return 20', 'return 30') if fixture.mode == 'external' else ('return 2', 'return 3')
            calls = [('edit-again', 'edit', {'path': 'sample.py',
                     'replacements': [{'old_string': old, 'new_string': new}]})]
        else:
            fixture.at_final.set()
            fixture.release.wait(20)

        def emit(delta, finish=None):
            value = {'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
            self.wfile.write(('data: ' + json.dumps(value) + '\n\n').encode())
            self.wfile.flush()

        try:
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            if calls:
                emit({'reasoning_content': f'执行第 {number} 批真实文件工具。'})
                emit({'tool_calls': [{'index': index, 'id': identity, 'type': 'function',
                     'function': {'name': name, 'arguments': json.dumps(args)}}
                     for index, (identity, name, args) in enumerate(calls)]})
                emit({}, 'length' if fixture.mode == 'truncated' and number == 2 else 'tool_calls')
            else:
                emit({'content': self.final_text})
                emit({}, 'stop')
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


class MutationFixture:
    def __init__(self, mode='cycle', *, model_handler=EditModel, port=47840, powershell=None, data_in_project=False):
        self.temp = tempfile.TemporaryDirectory(prefix='howhow-mutation-')
        self.project = Path(self.temp.name) / '项目 空格'
        self.project.mkdir()
        self.data = self.project / 'runtime-profile' if data_in_project else Path(self.temp.name) / 'data'
        (self.project / 'sample.py').write_bytes(ORIGINAL)
        (self.project / 'delete.txt').write_bytes(DELETED)
        self.mode = mode
        self.port = port
        self.powershell = powershell
        self.requests = []
        self.at_final = threading.Event()
        self.release = threading.Event()
        self.model = ThreadingHTTPServer(('127.0.0.1', 0), model_handler)
        self.model.fixture = self
        threading.Thread(target=self.model.serve_forever, daemon=True).start()
        self.launch()
        try:
            self.client.call('/api/connection', {'base_url': f'http://127.0.0.1:{self.model.server_port}/v1',
                'model': 'mock', 'context_capacity': 65536, 'max_output_tokens': 1024,
                'input_limit': 32768, 'chat_template': None}, 'PUT')
            self.sid = self.client.call('/api/sessions', {'project': str(self.project)})['id']
        except Exception:
            self.close()
            raise

    def launch(self):
        self.process = subprocess.Popen([os.environ.get('HOWHOW_TEST_BIN', str(ROOT / 'target/debug/howhow.exe')),
            '--ui-dir', str(ROOT / 'ui'), '--data-dir', str(self.data), '--port', str(self.port),
            *(['--powershell', str(self.powershell)] if self.powershell else [])],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        for _ in range(100):
            try:
                self.client = Client(f'http://127.0.0.1:{self.port}')
                return
            except OSError:
                time.sleep(0.05)
        raise AssertionError('HowHow failed to start')

    def stop(self):
        self.process.terminate()
        self.process.wait(timeout=10)

    def start(self):
        self.run = self.client.call(f'/api/sessions/{self.sid}/runs', {
            'client_message_id': str(uuid.uuid4()), 'text': '读取、修改、新建并删除测试文件。'})['run_id']
        return self.run

    def finish(self):
        assert self.at_final.wait(10), 'model did not receive final file results'
        self.release.set()
        return self.client.wait_finished(self.sid)

    def close(self):
        self.release.set()
        self.stop()
        self.model.shutdown()
        self.model.server_close()
        self.temp.cleanup()


class ProtectedDataAcceptance(unittest.TestCase):
    def test_project_tools_exclude_internal_data(self):
        f = MutationFixture('protected-data', data_in_project=True)
        self.addCleanup(f.close)
        internal = f.data / 'backups' / 'internal.txt'
        internal.parent.mkdir(exist_ok=True)
        internal.write_bytes(b'protection-marker')
        source_paths = {'data/source.txt', 'runtime-profile-sibling/source.txt'}
        for name in source_paths:
            path = f.project / name
            path.parent.mkdir()
            path.write_bytes(b'protection-marker')

        f.start()
        final = f.client.wait_finished(f.sid)
        results = {b['call_id']: b['result'] for m in final['messages'] for b in m['blocks']
                   if b['kind'] == 'tool'}
        for call, field in [('project-glob', 'entries'), ('project-grep', 'matches')]:
            result = results[call]
            self.assertTrue(result['complete'])
            self.assertEqual(result['skipped']['app_data'], 1)
            paths = {entry['path'] for entry in result[field]}
            self.assertEqual(paths, source_paths | ({'delete.txt'} if call == 'project-glob' else set()))
        for call in ['data-glob', 'data-grep', 'data-read', 'data-write', 'data-edit', 'data-delete']:
            self.assertEqual(results[call]['error']['code'], 'ProtectedDataDirectory')
        self.assertEqual(internal.read_bytes(), b'protection-marker')
        self.assertFalse((f.data / 'new.txt').exists())


class MutationAcceptance(unittest.TestCase):
    def test_repeated_unchanged_edits_stop_after_saving_the_third_result(self):
        f = self.fixture
        f.mode = 'repeat-unchanged'
        f.start()
        final = f.client.wait_finished(f.sid)
        run = final['runs'][-1]
        self.assertEqual(run['state']['outcome'], 'failed')
        self.assertTrue(run['error'].startswith('RepeatedEdit:'), run)
        tools = {b['call_id']: b for m in final['messages'] for b in m['blocks']
                 if b['kind'] == 'tool'}
        unchanged = [tools[f'unchanged-{i}']['result'] for i in range(1, 4)]
        self.assertTrue(all(result['status'] == 'unchanged' for result in unchanged))
        self.assertEqual(len({result['version'] for result in unchanged}), 1)
        self.assertEqual(tools['must-stop']['state'], 'stopped')
        self.assertEqual(len(f.requests), 5)
        receipts = {m['tool_call_id']: m['content'] for m in f.requests[-1]['messages']
                    if m['role'] == 'tool'}
        self.assertIn('内容与当前文件相同，未写入', receipts['unchanged-1'])
        self.assertIn('两次提交相同编辑', receipts['unchanged-2'])
        self.assertEqual((f.project / 'sample.py').read_bytes(), ORIGINAL)
        self.assertFalse((f.project / 'unexpected.txt').exists())
        self.assertIn('三次相同编辑，文件无变化，已停止', unchanged[2]['notice'])

        f.start()
        self.assertEqual(f.client.wait_finished(f.sid)['runs'][-1]['state']['outcome'], 'completed')
        receipt = next(m['content'] for m in f.requests[-1]['messages']
                       if m.get('tool_call_id') == 'unchanged-3')
        self.assertIn('三次相同编辑，文件无变化，已停止', receipt)

    def test_path_candidates_and_directory_hint_are_actionable(self):
        fixture = self.fixture
        fixture.mode = 'path-recovery'
        (fixture.project / 'src/components').mkdir(parents=True)
        target = fixture.project / 'src/config.ts'
        target.write_bytes(b'export const enabled = false;\n')
        fixture.start()
        state = fixture.client.wait_finished(fixture.sid)
        results = {block['call_id']: block['result'] for message in state['messages']
                   for block in message['blocks'] if block['kind'] == 'tool'}
        for identity, code, candidate in (
                ('typo', 'NotFound', 'src/config.ts'),
                ('grep-typo', 'NotFound', 'src/config.ts'),
                ('parent-read', 'NotFound', 'src/components'),
                ('parent-typo', 'ParentMissing', 'src/components')):
            error = results[identity]['error']
            self.assertEqual(error['code'], code)
            self.assertEqual(error['candidates'], [candidate])
            self.assertNotIn('next_action', error)
        self.assertEqual(results['directory']['error']['code'], 'WrongType')
        self.assertEqual(results['correct']['content'], 'export const enabled = false;\n')
        self.assertEqual(results['list']['entries'][0]['path'], 'src/components')
        self.assertEqual(results['premature']['error']['code'], 'ReadRequired')
        self.assertEqual(results['edit-correct']['status'], 'modified')
        self.assertEqual(target.read_bytes(), b'export const enabled = true;\n')

    def test_out_of_read_range_suggests_reading_the_entire_matched_block(self):
        fixture = self.fixture
        fixture.mode = 'recover-range'
        original = ''.join(f'行 {line:02d} before\r\n' for line in range(1, 81))
        target = fixture.project / 'target.txt'
        target.write_bytes(('\ufeff' + original).encode())
        fixture.start()
        state = fixture.client.wait_finished(fixture.sid)
        blocks = [block for message in state['messages'] for block in message['blocks']
                  if block['kind'] == 'tool']
        head, failed, read, edited = blocks
        self.assertEqual(head['result']['range']['end_line'], 3)
        error = failed['result']['error']
        self.assertEqual(error['code'], 'OutOfReadRange')
        self.assertEqual(error['target_range'], {'start_line': 50, 'end_line': 61})
        self.assertEqual(error['next_action']['arguments'],
                         {'path': 'target.txt', 'offset': 50, 'limit': 12})
        self.assertNotIn('context', error)
        self.assertEqual(read['result']['range']['end_line'], 61)
        self.assertEqual(edited['state'], 'ok')
        lines = original.splitlines(keepends=True)
        self.assertEqual(target.read_bytes(),
                         ('\ufeff' + ''.join(lines[:49]) + 'updated\r\n' +
                          ''.join(lines[61:])).encode())

    def setUp(self):
        self.fixture = MutationFixture()
        self.client = self.fixture.client

    def tearDown(self):
        self.fixture.close()

    def test_no_git_complete_diff_immutable_before_undo_and_repeated_query(self):
        f = self.fixture
        run = f.start()
        self.assertTrue(f.at_final.wait(10))
        with self.assertRaises(HTTPError) as error:
            self.client.call(f'/api/runs/{run}/undo', {}, 'POST')
        self.assertEqual(error.exception.code, 409)
        other = self.client.call('/api/sessions', {'project': str(f.project)})['id']
        with self.assertRaises(HTTPError) as error:
            self.client.call(f'/api/sessions/{other}/runs', {'client_message_id': str(uuid.uuid4()), 'text': 'cannot start'})
        self.assertEqual(error.exception.code, 409)
        snapshot = f.finish()
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'], 'completed')
        changes = self.client.call(f'/api/runs/{run}/changes')
        self.assertFalse(changes['project_busy'])
        self.assertEqual(len(changes['files']), 3)
        sample = next(file for file in changes['files'] if file['path'] == 'sample.py')
        self.assertIn('-    return 1  ', sample['diff'])
        self.assertIn('+    return 3', sample['diff'])
        tools = [block for message in snapshot['messages'] for block in message['blocks'] if block['kind'] == 'tool']
        first_edit = next(block for block in tools if block['call_id'] == 'edit')
        self.assertEqual(first_edit['result']['matches'][0]['kind'], 'uniform_space_indent')
        self.assertEqual(first_edit['result']['matches'][0]['delta'], 2)
        self.assertIn('return 2', first_edit['metadata']['change']['diff'])
        self.assertNotIn('change', first_edit['result'])
        self.assertNotIn('argument_repairs', first_edit['result'])
        request_results = [message['content'] for request in f.requests
                           for message in request['messages']
                           if message['role'] == 'tool' and message['tool_call_id'] == 'edit']
        self.assertTrue(request_results)
        self.assertTrue(all(result == '已编辑 sample.py（1 处替换）' for result in request_results))
        page = self.client.call(f'/api/sessions/{f.sid}/outputs', {
            'output_id': first_edit['output_id'], 'offset': 0, 'limit': 16384,
        })
        self.assertEqual(json.loads(page['content']), first_edit['result'])
        self.assertFalse((f.project / '.git').exists())
        for _ in range(2):
            report = self.client.call(f'/api/runs/{run}/undo', {}, 'POST')
            self.assertEqual(report['outcome'], 'complete')
            self.assertEqual((f.project / 'sample.py').read_bytes(), ORIGINAL)
            self.assertEqual((f.project / 'delete.txt').read_bytes(), DELETED)
            self.assertFalse((f.project / 'created.txt').exists())
        self.assertEqual(self.client.call(f'/api/runs/{run}/changes')['files'], changes['files'])
        f.stop()
        f.launch()
        self.assertEqual(f.client.call(f'/api/runs/{run}/changes')['undo']['outcome'], 'complete')

    def test_external_formatter_fresh_read_edit_then_sticky_conflict_preflights_every_file(self):
        f = self.fixture
        f.mode = 'external'
        run = f.start()
        snapshot = f.finish()
        tools = {block['call_id']: block for message in snapshot['messages'] for block in message['blocks'] if block['kind'] == 'tool'}
        self.assertEqual(tools['stale']['result']['error']['code'], 'StaleRead')
        self.assertEqual(tools['edit-again']['state'], 'ok')
        before_undo = (f.project / 'sample.py').read_bytes()
        self.assertIn(b'return 30', before_undo)
        report = self.client.call(f'/api/runs/{run}/undo', {}, 'POST')
        self.assertEqual(report['outcome'], 'conflict')
        self.assertEqual(report['restored'], [])
        self.assertEqual((f.project / 'sample.py').read_bytes(), before_undo)
        self.assertTrue((f.project / 'created.txt').exists())
        self.assertFalse((f.project / 'delete.txt').exists())
        f.stop()
        f.launch()
        report = f.client.call(f'/api/runs/{run}/undo', {}, 'POST')
        self.assertEqual(report['outcome'], 'conflict')
        sample = next(file for file in f.client.call(f'/api/runs/{run}/changes')['files'] if file['path'] == 'sample.py')
        self.assertEqual(sample['eligibility'], 'externally_modified')

    def test_only_prior_responses_authorize_edits_and_read_gaps_remain_protected(self):
        f = self.fixture
        f.mode = 'guards'
        (f.project / 'sample.py').write_bytes(b'first\nunread\nlast\n')
        (f.project / 'delete.txt').write_bytes(DELETED + b'unread\r\n')
        f.start()
        snapshot = f.finish()
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'], 'completed')
        definitions = {tool['function']['name']: tool['function']['parameters'] for tool in f.requests[0]['tools']}
        self.assertEqual(set(definitions['edit']['properties']), {'path', 'content', 'replacements'})
        self.assertEqual(set(definitions['delete_file']['properties']), {'path'})
        reads = {message['tool_call_id']: message['content']
                 for message in f.requests[1]['messages'] if message['role'] == 'tool'}
        self.assertEqual(reads['first'], 'sample.py · 第 1–1 行，共 3 行\n\nfirst\n\n\n[续读：同一路径，offset=2，limit=1]')
        self.assertIn('第 1–1 行，共 2 行', reads['read-delete'])
        self.assertEqual(json.loads(reads['early-edit'])['error']['code'], 'ReadRequired')
        tools = {block['call_id']: block for message in snapshot['messages'] for block in message['blocks'] if block['kind'] == 'tool'}
        for identity, code in [('early-edit', 'ReadRequired'), ('early-delete', 'ReadRequired'),
                               ('gap', 'OutOfReadRange'), ('incomplete', 'IncompleteRead')]:
            self.assertEqual(tools[identity]['result']['error']['code'], code)
        self.assertEqual(tools['separate']['state'], 'ok')
        self.assertEqual(tools['delete']['state'], 'ok')
        self.assertEqual((f.project / 'sample.py').read_bytes(), b'FIRST\nunread\nLAST\n')
        self.assertFalse((f.project / 'delete.txt').exists())

    def test_truncated_mutation_batch_does_not_write_or_create_backups(self):
        f = self.fixture
        f.mode = 'truncated'
        run = f.start()
        snapshot = self.client.wait_finished(f.sid)
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'], 'failed')
        self.assertEqual(self.client.call(f'/api/runs/{run}/changes')['files'], [])
        self.assertEqual((f.project / 'sample.py').read_bytes(), ORIGINAL)
        self.assertEqual((f.project / 'delete.txt').read_bytes(), DELETED)
        self.assertFalse((f.project / 'created.txt').exists())

    def test_confirmed_writes_only_authorize_next_batch_edits_in_the_same_run(self):
        f = self.fixture
        f.mode = 'write-credentials'
        original = b'\xef\xbb\xbfhead\r\nunread\r\nlast\r\ntail\r\n'
        (f.project / 'sample.py').write_bytes(original)
        (f.project / 'nested').mkdir()
        nested_rule = 'NESTED_RULE_AFTER_READ'
        (f.project / 'nested/AGENTS.md').write_text(nested_rule, encoding='utf-8')
        run = f.start()
        snapshot = f.finish()
        self.assertTrue(all(nested_rule not in request['messages'][0]['content'] for request in f.requests))
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'], 'completed')
        tools = {block['call_id']: block for message in snapshot['messages']
                 for block in message['blocks'] if block['kind'] == 'tool'}
        for identity in ('grow', 'mixed', 'after-shrink', 'overwrite-created', 'after-overwrite'):
            self.assertEqual(tools[identity]['state'], 'ok', tools[identity]['result'])
        for identity, code in [('same-create', 'ReadRequired'), ('same-edit', 'StaleRead'),
                               ('delete-unread', 'ReadRequired'), ('unread-gap', 'OutOfReadRange'),
                               ('delete-stale', 'StaleRead')]:
            self.assertEqual(tools[identity]['result']['error']['code'], code, identity)
        self.assertNotIn('read_notice', tools['tail']['result'])
        self.assertEqual((f.project / 'sample.py').read_bytes(),
                         b'\xef\xbb\xbfh\r\nextra\r\nunread\r\nbottom-final\r\nend\r\n')
        self.assertEqual((f.project / 'nested/fresh.txt').read_bytes(), b'third')

        f.requests.clear()
        f.at_final.clear()
        f.mode = 'new-run-credentials'
        next_run = f.start()
        next_snapshot = f.finish()
        next_tool = next(block for message in next_snapshot['messages'] if message['run_id'] == next_run
                         for block in message['blocks'] if block.get('call_id') == 'cross-run')
        self.assertEqual(next_tool['result']['error']['code'], 'ReadRequired')
        self.assertEqual(self.client.call(f'/api/runs/{run}/undo', {}, 'POST')['outcome'], 'complete')
        self.assertEqual((f.project / 'sample.py').read_bytes(), original)
        self.assertFalse((f.project / 'nested/fresh.txt').exists())

    def test_restart_unknown_never_infers_success_or_replays_tools(self):
        f = self.fixture
        run = f.start()
        self.assertTrue(f.at_final.wait(10))
        identity = str(uuid.uuid4())
        self.client.call(f'/api/runs/{run}/steering', {'client_message_id': identity, 'text': '尚未带入的补充'})
        f.stop()
        with closing(sqlite3.connect(f.data / 'howhow.sqlite3')) as db:
            with db:
                document = json.loads(db.execute('SELECT document FROM sessions WHERE id=?', (f.sid,)).fetchone()[0])
                document['runs'][-1]['files'][0]['confirmation'] = 'unknown'
                db.execute('UPDATE sessions SET document=? WHERE id=?', (json.dumps(document), f.sid))
        f.launch()
        snapshot = f.client.snapshot(f.sid)
        self.assertEqual(snapshot['runs'][-1]['state']['outcome'], 'interrupted')
        self.assertEqual(next(message for message in snapshot['messages'] if message['id'] == identity)['delivery']['kind'], 'not_sent')
        changes = f.client.call(f'/api/runs/{run}/changes')
        unknown = next(file for file in changes['files'] if file['confirmation'] == 'unknown')
        self.assertEqual(unknown['diff'], '')
        self.assertEqual(f.client.call(f'/api/runs/{run}/undo', {}, 'POST')['outcome'], 'conflict')
        self.assertEqual(len(f.requests), 5)
        self.assertIn(b'return 3', (f.project / 'sample.py').read_bytes())


if __name__ == '__main__':
    unittest.main(verbosity=2)
