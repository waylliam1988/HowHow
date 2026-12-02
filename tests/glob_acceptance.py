"""Glob discovery through the Rust service, streaming model protocol, and real Edge."""

import argparse
import json

from acceptance import MockModel
from mutation_acceptance import MutationFixture


CALLS = [
    ('root', 'glob', {}),
    ('children', 'glob', {'path': 'src'}),
    ('recursive', 'glob', {'pattern': './**/*.rs'}),
    ('directory', 'glob', {'pattern': 'src/'}),
    ('descendants', 'glob', {'pattern': 'src/**'}),
    ('limited', 'glob', {'path': 'src', 'pattern': '**', 'limit': 1}),
    ('empty', 'glob', {'pattern': '**/*.missing'}),
    ('invalid', 'glob', {'pattern': '../*.rs'}),
    ('removed', 'list_dir', {}),
]


class GlobModel(MockModel):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        fixture = self.server.fixture
        fixture.requests.append(request)
        index = len(fixture.requests) - 1
        call = CALLS[index] if index < len(CALLS) else None
        if index == len(CALLS):
            recursive = next(json.loads(message['content']) for message in request['messages']
                             if message['role'] == 'tool' and message['tool_call_id'] == 'recursive')
            call = ('read-discovered', 'read_file', {
                'path': recursive['entries'][-1]['path']})
        if call is None:
            fixture.at_final.set()
            fixture.release.wait(20)

        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()

        def emit(delta, finish=None):
            value = {'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
            self.wfile.write(('data: ' + json.dumps(value) + '\n\n').encode())
            self.wfile.flush()

        try:
            if call:
                identity, name, arguments = call
                emit({'tool_calls': [{'index': 0, 'id': identity, 'type': 'function',
                     'function': {'name': name, 'arguments': json.dumps(arguments)}}]})
                emit({}, 'tool_calls')
            else:
                emit({'content': '路径发现与读取验收完成。'})
                emit({}, 'stop')
            self.wfile.write(b'data: [DONE]\n\n')
        except OSError:
            pass


def verify_http(fixture):
    fixture.start()
    snapshot = fixture.finish()
    assert snapshot['runs'][-1]['state']['outcome'] == 'completed'
    assert len(fixture.requests) == len(CALLS) + 2
    schemas = {tool['function']['name']: tool['function']
               for tool in fixture.requests[0]['tools']}
    assert 'glob' in schemas and 'list_dir' not in schemas
    assert set(schemas['glob']['parameters']['properties']) == {'path', 'pattern', 'limit'}
    assert 'glob' in fixture.requests[0]['messages'][0]['content']
    blocks = {block['call_id']: block for message in snapshot['messages']
              for block in message['blocks'] if block['kind'] == 'tool'}
    results = {identity: block['result'] for identity, block in blocks.items()}
    paths = lambda identity: [entry['path'] for entry in results[identity]['entries']]
    assert 'src' in paths('root') and 'target' not in paths('root')
    assert paths('children') == ['src/a.rs', 'src/empty', 'src/模块 空格']
    assert paths('recursive') == ['src/a.rs', 'src/模块 空格/b.rs']
    assert paths('directory') == ['src']
    assert paths('descendants') == ['src/a.rs', 'src/empty', 'src/模块 空格', 'src/模块 空格/b.rs']
    assert results['limited']['complete'] is False
    assert results['limited']['truncation'] == ['result_limit']
    assert results['empty']['entries'] == [] and results['empty']['complete'] is True
    assert results['invalid']['error']['code'] == 'InvalidPattern'
    assert '../' in results['invalid']['error']['message']
    assert results['removed']['error']['code'] == 'UnknownTool'
    assert results['read-discovered']['content'] == '// 中文结果\n'
    assert len(snapshot['read_references']) == 1
    assert snapshot['commands'] == []
    forwarded = {message['tool_call_id']: json.loads(message['content'])
                 for message in fixture.requests[-1]['messages']
                 if message['role'] == 'tool' and message['tool_call_id'] in {'recursive', 'limited'}}
    assert forwarded['recursive']['entries'] == results['recursive']['entries']
    assert {'notice', 'truncation', 'excluded_directories', 'next_action'}.isdisjoint(forwarded['recursive'])
    assert forwarded['limited']['truncation'] == ['result_limit']
    assert forwarded['limited']['excluded_directories'] == results['limited']['excluded_directories']
    return {'outcome': 'passed', 'tools': list(schemas),
            'results': {identity: {'state': block['state'],
                        'entry_count': len(block['result'].get('entries', [])),
                        'error': block['result'].get('error', {}).get('code')}
                        for identity, block in blocks.items()},
            'read_references': len(snapshot['read_references']), 'commands': len(snapshot['commands'])}


def verify_browser(fixture):
    from playwright.sync_api import sync_playwright

    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(channel='msedge', headless=True)
        context = browser.new_context(viewport={'width': 1440, 'height': 1100}, device_scale_factor=1)
        context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(fixture.sid)})")
        page = context.new_page()
        errors = []
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.goto(fixture.client.url)
        rows = page.locator('.row-root[data-tool="glob"]')
        rows.first.wait_for()
        assert rows.count() == 8
        children = rows.nth(1)
        children.locator('[data-disclosure-row]').click()
        children.get_by_text('src/模块 空格', exact=True).wait_for()
        assert children.get_by_text('目录', exact=True).count() == 2
        assert children.get_by_text('文件', exact=True).count() == 1
        card = children.locator('.details-root').bounding_box()
        inspect = children.locator('.row-inspectButton').bounding_box()
        assert inspect['y'] >= card['y'] + card['height'], '详情按钮不能覆盖文件类型'
        recursive = rows.nth(2)
        recursive.locator('[data-disclosure-row]').click()
        recursive.get_by_text('src/模块 空格/b.rs', exact=True).wait_for()
        assert '**/*.rs' in recursive.inner_text()
        limited = rows.nth(5)
        limited.locator('[data-disclosure-row]').click()
        limited.get_by_text('结果不完整（result_limit）。请缩小搜索范围。', exact=True).wait_for()
        empty = rows.nth(6)
        empty.locator('[data-disclosure-row]').click()
        empty.get_by_text('没有匹配的文件或目录', exact=True).wait_for()
        page.reload()
        rows.nth(2).get_by_text('src/模块 空格/b.rs', exact=True).wait_for()
        rows.nth(5).get_by_text('结果不完整（result_limit）。请缩小搜索范围。', exact=True).wait_for()
        assert not errors, errors
        browser.close()
    return {'outcome': 'passed', 'errors': errors,
            'checks': ['路径/类型展示', '详情按钮不覆盖类型', '摘要保留模式', '截断提示', '空结果', 'F5 保留展开状态']}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--browser', action='store_true')
    args = parser.parse_args()
    fixture = MutationFixture(model_handler=GlobModel, port=47842)
    try:
        for path in ['src/模块 空格', 'src/empty', 'target']:
            (fixture.project / path).mkdir(parents=True, exist_ok=True)
        for path in ['src/a.rs', 'src/模块 空格/b.rs', 'target/generated.rs']:
            (fixture.project / path).write_text('// 中文结果\n', encoding='utf-8', newline='\n')
        evidence = {'http': verify_http(fixture)}
        if args.browser:
            evidence['browser'] = verify_browser(fixture)
        print(json.dumps(evidence, ensure_ascii=False, indent=2))
    finally:
        fixture.close()


if __name__ == '__main__':
    main()
