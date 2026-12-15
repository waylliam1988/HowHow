"""Stage-three HTTP checks with real PowerShell, approval races and owned descendants."""

import base64
import ctypes
import json
import os
import shutil
import sys
import time
import unittest
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.error import HTTPError

from acceptance import MockModel
from mutation_acceptance import MutationFixture


BASE = "[IO.File]::AppendAllText('runs.txt','x')\nWrite-Output '中文输出'\nStart-Sleep -Milliseconds 250"


def wait_until(predicate, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(.025)
    raise AssertionError('condition did not become true')


def command(fixture, number=0, kind=None):
    def find():
        commands = fixture.client.snapshot(fixture.sid).get('commands', [])
        if len(commands) <= number:
            return None
        result = commands[number]
        return result if kind is None or result['state']['kind'] == kind else None
    return wait_until(find)


def decide(fixture, record, decision='allow_once'):
    return fixture.client.call(f"/api/commands/{record['id']}/decision", {'decision': decision})


def heartbeat_script():
    grand = "while ($true) { [IO.File]::AppendAllText('grand.txt','tick'); Start-Sleep -Milliseconds 25 }"
    encoded = base64.b64encode(grand.encode('utf-16le')).decode()
    child = f"Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{encoded}' -WindowStyle Hidden\nwhile ($true) {{ [IO.File]::AppendAllText('child.txt','tick'); Start-Sleep -Milliseconds 25 }}"
    encoded = base64.b64encode(child.encode('utf-16le')).decode()
    return f"Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{encoded}' -WindowStyle Hidden\nWrite-Output 'parent running'\nStart-Sleep -Seconds 60"


class ShellModel(MockModel):
    def do_POST(self):
        value = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(value)
        number = len(fixture.requests)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        def emit(delta, finish=None):
            chunk = {'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
            self.wfile.flush()
        try:
            batches = getattr(fixture, 'tool_batches', [])
            if number <= len(batches):
                emit({'tool_calls': [
                    {'index': index, 'id': f'call-{number}-{index}', 'function': {
                        'name': name, 'arguments': json.dumps(arguments)}}
                    for index, (name, arguments) in enumerate(batches[number - 1])
                ]})
                emit({}, 'tool_calls')
            elif number <= len(fixture.scripts):
                script, cwd = fixture.scripts[number - 1]
                arguments = {'command': script, 'cwd': cwd}
                if getattr(fixture, 'interactive', False):
                    arguments['mode'] = 'interactive'
                emit({'tool_calls': [{'index': 0, 'id': f'command-{number}', 'function': {
                    'name': 'run', 'arguments': json.dumps(arguments)}}]})
                emit({}, 'tool_calls')
            elif getattr(fixture, 'recover_log', False) and number == len(fixture.scripts) + 1:
                wire = next(message['content'] for message in value['messages']
                            if message.get('tool_call_id') == 'command-1')
                prefix = '[查看已留存日志：read_output '
                next_page = next(line[len(prefix):-1] for line in wire.splitlines()
                                 if line.startswith(prefix))
                emit({'tool_calls': [{'index': 0, 'id': 'recover', 'function': {
                    'name': 'read_output', 'arguments': next_page}}]})
                emit({}, 'tool_calls')
            else:
                emit({'content': '命令结果已核对。'})
                emit({}, 'stop')
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


def fixture(scripts, powershell=None):
    result = MutationFixture(model_handler=ShellModel, port=47841, powershell=powershell)
    result.scripts = scripts
    (result.project / 'sub').mkdir()
    return result


class ShellAcceptance(unittest.TestCase):
    def use(self, scripts, powershell=None):
        f = fixture(scripts, powershell)
        self.addCleanup(f.close)
        f.start()
        return f

    def test_progress_hints_reach_model_without_blocking_tools(self):
        f = fixture([])
        self.addCleanup(f.close)
        test = {'path': 'test_example.py', 'content': 'before'}
        script = "Write-Output 'FAILED test_example.py::sample - error'; Write-Output '1 failed in 0.1s'; exit 1"
        run = ('run', {'command': script, 'cwd': str(f.project)})
        f.tool_batches = [
            [('write_file', test)],
            [run], [('read_file', {'path': test['path']}), run], [('read_file', {'path': test['path']}), run],
            [('edit', {'path': test['path'], 'old_string': 'before', 'new_string': 'after'})],
            [('write_file', {'path': f'debug{i}.py', 'content': 'pass'}) for i in range(3)],
        ]
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'completed', final['runs'][-1]['error'])
        receipts = {m['tool_call_id']: m['content'] for m in f.requests[-1]['messages'] if m['role'] == 'tool'}
        self.assertNotIn('持续失败', receipts['call-2-0'])
        self.assertIn('持续失败 1', receipts['call-3-1'])
        self.assertIn('连续三次', receipts['call-4-1'])
        self.assertIn('退出码 1', receipts['call-4-1'])
        self.assertIn('验收要求', receipts['call-5-0'])
        self.assertNotIn('调试脚本', receipts['call-6-1'])
        self.assertIn('调试脚本', receipts['call-6-2'])

    def test_consecutive_colored_failures_deliver_third_hint_and_stop_at_five(self):
        f = fixture([])
        self.addCleanup(f.close)
        script = ('$esc = [char]27; [Console]::Out.WriteLine("$esc[31mFAILED$esc[0m test_x.py::a - error"); '
                  '[Console]::Out.WriteLine("$esc[31m1 failed$esc[0m in 0.1s"); exit 1')
        f.tool_batches = [[('run', {'command': script})]] * 6
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(len(f.requests), 5)
        self.assertEqual(len(final['commands']), 5)
        self.assertIn('\x1b[31mFAILED', final['commands'][0]['output']['tail'])
        self.assertIn('持续失败 1', f.requests[2]['messages'][-1]['content'])
        self.assertIn('连续三次', f.requests[3]['messages'][-1]['content'])
        self.assertTrue(final['runs'][-1]['error'].startswith('RepeatedCommand:'))

    def test_long_identical_failures_stop_at_five(self):
        f = fixture([])
        self.addCleanup(f.close)
        script = ("Write-Output ('x' * 9000); Write-Output 'FAILED test_x.py::a - error'; "
                  "Write-Output '1 failed in 0.1s'; exit 1")
        f.tool_batches = [[('run', {'command': script})]] * 6
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['commands'][0]['output']['saved_bytes'], 9049)
        self.assertIn('连续三次', f.requests[3]['messages'][-1]['content'])
        self.assertEqual(len(final['commands']), 5)
        self.assertTrue(final['runs'][-1]['error'].startswith('RepeatedCommand:'))

    def test_changing_only_the_middle_of_long_output_is_progress(self):
        f = fixture([])
        self.addCleanup(f.close)
        script = "Write-Output (('x' * 3000) + [guid]::NewGuid().ToString() + ('y' * 9000)); exit 1"
        f.tool_batches = [[('run', {'command': script})]] * 6
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual({c['output']['saved_bytes'] for c in final['commands']}, {12038})
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'completed', final['runs'][-1]['error'])
        self.assertEqual(len(final['commands']), 6)
        self.assertEqual(len({c['output']['tail'] for c in final['commands']}), 1)
        self.assertEqual(len({c['output']['preview_head'] for c in final['commands']}), 1)
        self.assertFalse(any('repeat_notice' in b['result'] for m in final['messages']
                             for b in m['blocks'] if b['kind'] == 'tool'))

    def test_invalid_command_still_stops_after_three_attempts(self):
        f = fixture([])
        self.addCleanup(f.close)
        f.tool_batches = [[('run', {'command': ' '})]] * 4
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(len(f.requests), 3)
        self.assertFalse(final['commands'])
        self.assertTrue(final['runs'][-1]['error'].startswith('RepeatedToolError:'))

    def test_passed_file_is_not_reported_as_failed(self):
        f = fixture([])
        self.addCleanup(f.close)
        paths = ['test_x.py', 'test_y.py']
        script = ("Write-Output 'test_x.py::example PASSED'; Write-Output 'FAILED test_y.py::other[see test_x.py:10] - error'; "
                  "Write-Output '1 failed, 1 passed in 0.1s'; exit 1")
        f.tool_batches = [
            [('write_file', {'path': path, 'content': 'before'}) for path in paths],
            [('run', {'command': script})],
            [('edit', {'path': path, 'old_string': 'before', 'new_string': 'after'}) for path in paths],
        ]
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'completed')
        passed, failed = f.requests[-1]['messages'][-2:]
        self.assertIn('已编辑 test_x.py', passed['content'])
        self.assertNotIn('验收要求', passed['content'])
        self.assertIn('刚刚失败的测试文件', failed['content'])

    def test_incomplete_summary_only_warns_about_the_failed_command(self):
        f = fixture([])
        self.addCleanup(f.close)
        script = "Write-Output 'FAILED test_x.py::a - error'; Write-Output '2 failed in 0.1s'; exit 1"
        f.tool_batches = [
            [('write_file', {'path': 'test_x.py', 'content': 'before'})],
            [('run', {'command': script})],
            [('edit', {'path': 'test_x.py', 'old_string': 'before', 'new_string': 'after'})],
        ]
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        f.client.wait_finished(f.sid)
        receipt = f.requests[-1]['messages'][-1]['content']
        self.assertIn('最近一次命令执行失败', receipt)
        self.assertNotIn('刚刚失败的测试文件', receipt)

    def test_fifth_identical_command_stops_after_saving_receipt(self):
        f = fixture([])
        self.addCleanup(f.close)
        run = ('run', {'command': "Write-Output 'stable'"})
        read = ('read_file', {'path': 'sample.py'})
        write = ('write_file', {'path': 'must-not-run.txt', 'content': 'unexpected'})
        f.tool_batches = [[run], [read]] * 4 + [[run, write]]
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'failed')
        self.assertTrue(final['runs'][-1]['error'].startswith('RepeatedCommand:'))
        self.assertEqual(len(final['commands']), 5)
        tools = [b for m in final['messages'] for b in m['blocks'] if b['kind'] == 'tool']
        commands = [b for b in tools if b['name'] == 'run']
        self.assertTrue(all(b['state'] == 'ok' for b in commands))
        self.assertNotIn('repeat_notice', commands[0]['result'])
        self.assertIn('本轮已执行相同命令', commands[1]['result']['repeat_notice'])
        self.assertIn('已五次执行相同命令', commands[-1]['result']['repeat_notice'])
        output = f.client.call(f'/api/sessions/{f.sid}/outputs', {
            'output_id': commands[-1]['result']['output_id']})
        self.assertEqual(output['content'].strip(), 'stable')
        self.assertEqual(tools[-1]['state'], 'stopped')
        self.assertEqual(len(f.requests), 9)
        self.assertFalse((f.project / 'must-not-run.txt').exists())

    def test_file_tool_change_resets_repeat_count(self):
        f = fixture([])
        self.addCleanup(f.close)
        run = ('run', {'command': "Write-Output 'stable'"})
        write = ('write_file', {'path': 'progress.txt', 'content': 'written'})
        f.tool_batches = [[run]] * 4 + [[write]] + [[run]] * 4
        f.client.call(f'/api/sessions/{f.sid}/permission', 'allow_commands', 'PUT')
        f.start()
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'completed')
        self.assertEqual(len(final['commands']), 8)
        commands = [b['result'] for m in final['messages'] for b in m['blocks']
                    if b['kind'] == 'tool' and b['name'] == 'run']
        self.assertNotIn('repeat_notice', commands[4])
        self.assertIn('本轮已执行相同命令', commands[5]['repeat_notice'])
        self.assertEqual((f.project / 'progress.txt').read_text(encoding='utf-8'), 'written')

    def test_once_duplicate_decisions_launch_once_and_denial_never_executes(self):
        f = self.use([(BASE, '.'), (BASE, '.')])
        first = command(f, kind='awaiting_approval')
        with ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(lambda _: decide(f, first), range(8)))
        self.assertTrue(all(result['id'] == first['id'] for result in results))
        second = command(f, 1, 'awaiting_approval')
        self.assertEqual((f.project / 'runs.txt').read_text(), 'x')
        self.assertEqual(decide(f, second, 'deny')['state']['outcome']['kind'], 'denied')
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['commands'][0]['state']['outcome'], {'kind': 'exited', 'code': 0})
        self.assertEqual((f.project / 'runs.txt').read_text(), 'x')
        self.assertEqual(final['permissions'], [])

    def test_exact_memory_script_cwd_chat_boundary_and_revoke(self):
        f = self.use([(BASE, '.'), (BASE, '.'), (BASE + ' ', '.'), (BASE, 'sub')])
        first = command(f, kind='awaiting_approval')
        decide(f, first, 'allow_session_exact_command')
        third = command(f, 2, 'awaiting_approval')
        self.assertEqual(command(f, 1)['permission_source'], first['id'])
        self.assertEqual((f.project / 'runs.txt').read_text(), 'xx')
        decide(f, third, 'deny')
        fourth = command(f, 3, 'awaiting_approval')
        decide(f, fourth)
        f.client.wait_finished(f.sid)
        receipt = next(m['content'] for m in f.requests[-1]['messages']
                       if m.get('tool_call_id') == 'command-2')
        self.assertIn('本轮已执行相同命令', receipt)
        self.assertEqual((f.project / 'sub/runs.txt').read_text(), 'x')
        original = f.sid
        f.sid = f.client.call('/api/sessions', {'project': str(f.project)})['id']
        f.requests.clear(); f.scripts = [(BASE, '.')]
        f.start()
        decide(f, command(f, kind='awaiting_approval'), 'deny')
        f.client.wait_finished(f.sid)
        f.sid = original
        f.client.call(f"/api/commands/{first['id']}/revoke-permission", {})
        f.requests.clear(); f.start()
        decide(f, command(f, 4, 'awaiting_approval'), 'deny')
        f.client.wait_finished(f.sid)
        self.assertEqual((f.project / 'runs.txt').read_text(), 'xx')

    def test_ps51_real_exit_stderr_and_utf8_log_paging_without_reexecution(self):
        legacy = Path(os.environ['SystemRoot']) / 'System32/WindowsPowerShell/v1.0/powershell.exe'
        script = ("Write-Output ('中文' * 7000)\n[Console]::Error.WriteLine('warning only')\n"
                  "cmd.exe /d /c exit 7\nexit $LASTEXITCODE")
        f = self.use([(script, '.')], legacy)
        record = command(f, kind='awaiting_approval')
        decide(f, record)
        final = f.client.wait_finished(f.sid)
        result = final['commands'][0]
        self.assertEqual(result['state']['outcome'], {'kind': 'exited', 'code': 7})
        self.assertIn('exit $LASTEXITCODE', f.requests[0]['messages'][0]['content'])
        self.assertIn('warning only', result['output']['stderr_tail'])
        self.assertFalse(result['output']['encoding_loss'])
        args = {'output_id': record['output_id'], 'offset': 0, 'limit': 999}
        parts = []
        while args:
            page = f.client.call(f'/api/sessions/{f.sid}/outputs', args)
            parts.append(page['content']); args = page['next']
        log = ''.join(parts)
        # Separate pipes can interleave between scalars; PS 5.1 may also emit
        # CLIXML module-preparation progress. Verify every payload character and
        # compare the paginated bytes with the actual saved combined log.
        self.assertEqual(log.count('warning only\r\n'), 1)
        self.assertEqual(log.count('中'), 7000)
        self.assertEqual(log.count('文'), 7000)
        self.assertEqual(log.encode('utf-8'), (f.data / 'outputs' / f"{record['id']}.log").read_bytes())
        self.assertEqual(len(log.encode('utf-8')), result['output']['saved_bytes'])
        self.assertEqual(len(f.requests), 2)

    def test_native_python_stdout_accepts_unicode_and_preserves_mixed_windows_output(self):
        powershell = shutil.which('pwsh')
        mixed = powershell and ctypes.windll.kernel32.GetACP() == 936
        executable = sys.executable.replace("'", "''")
        script = f"Write-Output 'PowerShell 中文'\n& '{executable}' -B probe.py"
        f = self.use([(script, '.')], powershell)
        probe = "import sys\nprint(chr(0x2713), chr(0x1f680), flush=True)\n"
        if mixed:
            probe += "sys.stdout.buffer.write(bytes.fromhex('cfb5cdb3d5d20a'))\n"
        (f.project / 'probe.py').write_text(probe, encoding='ascii')
        record = command(f, kind='awaiting_approval')
        decide(f, record)
        result = f.client.wait_finished(f.sid)['commands'][0]
        self.assertEqual(result['state']['outcome'], {'kind': 'exited', 'code': 0})
        page = f.client.call(f'/api/sessions/{f.sid}/outputs', {'output_id': record['output_id']})
        self.assertIn('PowerShell 中文', page['content'])
        self.assertIn('✓ 🚀', page['content'])
        if mixed:
            self.assertIn('系统找', page['content'])
        self.assertFalse(result['output']['encoding_loss'])
        receipt = next(m['content'] for m in f.requests[-1]['messages'] if m.get('role') == 'tool')
        self.assertIn('✓ 🚀', receipt)
        if mixed:
            self.assertIn('系统找', receipt)

    def test_failed_command_previews_both_ends_and_recovers_the_middle(self):
        f = fixture([("Write-Output 'head sentinel'\nWrite-Output ('x' * 4000)\n"
                      "Write-Output 'middle sentinel'\nWrite-Output ('x' * 16000)\nStart-Sleep -Milliseconds 200\n"
                      "[Console]::Error.WriteLine('stderr sentinel')\nexit 7", '.')])
        self.addCleanup(f.close)
        f.recover_log = True
        f.start()
        decide(f, command(f, kind='awaiting_approval'))
        final = f.client.wait_finished(f.sid)
        self.assertEqual(len(final['commands']), 1)
        results = {block['name']: block['result'] for message in final['messages']
                   for block in message['blocks'] if block['kind'] == 'tool'}
        self.assertEqual(results['run']['error']['code'], 'CommandFailed')
        self.assertIn('stderr sentinel', results['run']['output']['stderr_tail'])
        self.assertFalse(results['run']['output']['truncated'])
        self.assertEqual(results['read_output']['offset'], 2048)
        self.assertIn('middle sentinel', results['read_output']['content'])
        wire = {message.get('tool_call_id'): message['content']
                for message in f.requests[-1]['messages'] if message['role'] == 'tool'}
        self.assertTrue(wire['command-1'].startswith('run · CommandFailed · 退出码 7'))
        self.assertEqual(wire['command-1'].count('stderr sentinel'), 1)
        self.assertEqual(wire['command-1'].count('head sentinel'), 1)
        self.assertIn('中间输出已省略', wire['command-1'])
        self.assertNotIn('middle sentinel', wire['command-1'])
        self.assertNotIn('head sentinel', wire['recover'])
        self.assertIn('[续页：read_output ', wire['recover'])

    def test_interactive_preview_keeps_head_after_terminal_buffer_wraps(self):
        f = fixture([("Write-Output 'terminal-head'\n1..14000 | ForEach-Object { "
                      "Write-Output ('log ' + ('x' * 100)) }\n"
                      "Write-Output 'terminal-tail'\nStart-Sleep -Milliseconds 300\nexit 7", '.')])
        self.addCleanup(f.close)
        f.interactive = True
        f.recover_log = True
        f.start()
        decide(f, command(f, kind='awaiting_approval'))
        final = f.client.wait_finished(f.sid)
        output = final['commands'][0]['output']
        self.assertTrue(output['truncated'], output['received_bytes'])
        self.assertIn('terminal-head', output['preview_head'])
        self.assertIn('terminal-tail', output['tail'])
        results = {block['name']: block['result'] for message in final['messages']
                   for block in message['blocks'] if block['kind'] == 'tool'}
        self.assertEqual(results['read_output']['offset'], 0)
        self.assertNotIn('terminal-head', results['read_output']['content'])
        wire = next(message['content'] for message in f.requests[-1]['messages']
                    if message.get('tool_call_id') == 'command-1')
        self.assertIn('terminal-head', wire)
        self.assertIn('terminal-tail', wire)

    def test_interactive_exit_drains_final_output_without_sleep(self):
        f = fixture([("1..200 | ForEach-Object { Write-Output \"line-$_\" }\n"
                      "Write-Output 'FINAL-INTERACTIVE-MARKER'\nexit 0", '.')])
        self.addCleanup(f.close)
        f.interactive = True
        f.start()
        decide(f, command(f, kind='awaiting_approval'))
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'completed', final['runs'][-1]['error'])
        self.assertEqual(final['commands'][0]['state']['outcome']['code'], 0)
        self.assertIn('FINAL-INTERACTIVE-MARKER', final['commands'][0]['output']['tail'])

    def test_stop_waits_for_children_and_grandchildren_and_preserves_steering(self):
        f = self.use([(heartbeat_script(), '.')])
        record = command(f, kind='awaiting_approval')
        decide(f, record)
        for name in ['child.txt', 'grand.txt']:
            wait_until(lambda: (f.project / name).exists() and (f.project / name).stat().st_size > 8)
        identity = str(uuid.uuid4())
        f.client.call(f'/api/runs/{f.run}/steering', {'client_message_id': identity, 'text': '工具运行期间尚未发送的原文'})
        with self.assertRaises(HTTPError) as error:
            f.client.call(f'/api/runs/{f.run}/undo', {})
        self.assertEqual(error.exception.code, 409)
        f.client.call(f'/api/runs/{f.run}/stop', {})
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['commands'][0]['state']['outcome']['kind'], 'cancelled')
        self.assertEqual(next(message for message in final['messages'] if message['id'] == identity)['delivery']['kind'], 'not_sent')
        before = [(f.project / name).read_bytes() for name in ['child.txt', 'grand.txt']]
        time.sleep(.2)
        self.assertEqual([(f.project / name).read_bytes() for name in ['child.txt', 'grand.txt']], before)
        wait_until(lambda: not f.client.call(f'/api/runs/{f.run}/changes')['project_busy'])
        self.assertEqual(len(f.requests), 1)

    def test_host_exit_kills_job_restart_interrupts_and_forgets_permissions(self):
        f = self.use([(heartbeat_script(), '.')])
        record = command(f, kind='awaiting_approval')
        decide(f, record, 'allow_session_exact_command')
        wait_until(lambda: (f.project / 'grand.txt').exists())
        f.stop()
        time.sleep(.2)
        before = (f.project / 'grand.txt').read_bytes()
        time.sleep(.2)
        self.assertEqual((f.project / 'grand.txt').read_bytes(), before)
        f.launch()
        final = f.client.snapshot(f.sid)
        self.assertEqual(final['runs'][-1]['state']['outcome'], 'interrupted')
        self.assertEqual(final['commands'][0]['state']['outcome']['kind'], 'interrupted')
        self.assertEqual(final['permissions'], [])
        page = f.client.call(f'/api/sessions/{f.sid}/outputs', {'output_id': record['output_id']})
        self.assertIn('parent running', page['content'])
        f.requests.clear(); f.start()
        decide(f, command(f, 1, 'awaiting_approval'), 'deny')
        f.client.wait_finished(f.sid)

    def test_timeout_and_stop_before_approval_never_leave_running_work(self):
        previous = os.environ.get('HOWHOW_IDLE_TIMEOUT_SECS')
        os.environ['HOWHOW_IDLE_TIMEOUT_SECS'] = '1'
        self.addCleanup(lambda: os.environ.__setitem__('HOWHOW_IDLE_TIMEOUT_SECS', previous)
                        if previous is not None else os.environ.pop('HOWHOW_IDLE_TIMEOUT_SECS', None))
        f = self.use([('Start-Sleep -Seconds 20', '.'), (BASE, '.')])
        decide(f, command(f, kind='awaiting_approval'))
        record = command(f, 1, 'awaiting_approval')
        f.client.call(f'/api/runs/{f.run}/stop', {})
        final = f.client.wait_finished(f.sid)
        self.assertEqual(final['commands'][0]['state']['outcome']['kind'], 'timed_out')
        self.assertEqual(decide(f, record)['state']['outcome']['kind'], 'cancelled')
        self.assertFalse((f.project / 'runs.txt').exists())
        f.client.call(f'/api/sessions/{f.sid}/runs', {
            'client_message_id': str(uuid.uuid4()), 'text': 'continue, check it'})
        f.client.wait_finished(f.sid)
        self.assertIn('超时） Start-Sleep -Seconds 20', f.requests[-1]['messages'][-1]['content'])


if __name__ == '__main__':
    unittest.main(verbosity=2)
