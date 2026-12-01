import base64
import json
import re
from .support import ExperienceCase, wait_for


class TerminalAndApproval(ExperienceCase):
    def test_agent_terminal_is_approved_and_keyboard_takes_over(self):
        from playwright.sync_api import expect, sync_playwright

        self.f.mode = 'interactive'
        run = self.start('terminal input proof')
        def pending():
            commands = self.c.snapshot(self.sid)['commands']
            return commands[-1] if commands and commands[-1]['state']['kind'] == 'awaiting_approval' else None
        command = wait_for(pending)
        self.assertEqual(command['binding']['mode'], 'interactive')
        self.assertFalse(self.c.call(f'/api/sessions/{self.sid}/terminals')['terminals'])
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width':1500,'height':950})
            page.goto(self.c.url)
            self.c.call(f'/api/commands/{command["id"]}/decision',{'decision':'allow_once'})
            expect(page.locator('.howhow-terminal-document')).to_be_visible()
            expect(page.get_by_text('Agent · 输入即可接管',exact=True)).to_be_visible()
            page.wait_for_function("""() => Array.from(document.querySelectorAll('.xterm-rows>div'))
                .some(row => row.textContent.includes('take over'))""")
            page.locator('.xterm-screen').click()
            page.mouse.wheel(0, -120)
            expect(page.get_by_text('Agent · 输入即可接管', exact=True)).to_be_visible()
            page.locator('.xterm-helper-textarea').focus()
            page.keyboard.type('ptypassed', delay=40)
            page.keyboard.press('Enter')
            settled = self.c.wait_finished(self.sid)
            self.assertEqual(settled['runs'][-1]['id'],run)
            self.assertIn('ANSWER-ptypassed',settled['commands'][-1]['output']['tail'])
            self.assertEqual(settled['commands'][-1]['state']['outcome']['code'],0)
            expect(page.locator('.howhow-terminal-document')).to_be_visible()
            page.reload()
            expect(page.locator('.howhow-terminal-document')).to_be_visible()
            browser.close()

    def test_shell_picker_rename_and_input_takeover(self):
        from playwright.sync_api import expect, sync_playwright

        shells = self.c.call('/api/terminal-shells')['shells']
        self.assertIn('cmd', [shell['id'] for shell in shells])
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            first = browser.new_page()
            first.goto(self.c.url)
            first.locator('#rightbar-open').click()
            chooser = first.get_by_role('button', name='选择 Shell')
            expect(chooser).to_be_visible()
            ordinary, terminal, arrow = chooser.evaluate("""node => {
                const card = node.closest('.guide-entryWithAction');
                const ordinary = card.parentElement.querySelector('button.guide-entry');
                return [ordinary, card, node].map(item => item.getBoundingClientRect().toJSON());
            }""")
            for edge in ('x', 'width', 'height'):
                self.assertAlmostEqual(terminal[edge], ordinary[edge], delta=1)
            self.assertLess(arrow['x'] + arrow['width'], terminal['x'] + terminal['width'])

            def legacy_shell_route(route):
                route.fulfill(status=422, json={'error': {'code': 'InvalidAsset', 'message': '不支持的静态文件类型'}})
            first.route('**/api/terminal-shells', legacy_shell_route)
            chooser.click()
            expect(first.get_by_role('menuitemradio', name=re.compile('^PowerShell'))).to_be_checked()
            expect(first.get_by_role('menuitem', name='更新 HowHow 后端可选择其他 Shell')).to_be_disabled()
            expect(first.get_by_text('不支持的静态文件类型', exact=True)).to_have_count(0)
            first.keyboard.press('Escape')
            expect(chooser).to_be_focused()
            first.unroute('**/api/terminal-shells', legacy_shell_route)

            def unavailable_shells(route):
                route.fulfill(status=503)
            first.route('**/api/terminal-shells', unavailable_shells)
            chooser.click()
            retry = first.get_by_role('menuitem', name='重试')
            expect(retry).to_be_visible()
            self.assertEqual(self.c.call(f'/api/sessions/{self.sid}/terminals')['terminals'], [])
            first.unroute('**/api/terminal-shells', unavailable_shells)
            retry.click()

            first.get_by_role('menuitemradio', name='命令提示符').click()
            tab = first.locator('[data-dock-kind=terminal]')
            expect(tab).to_contain_text('命令提示符')
            tab.dblclick()
            first.get_by_role('textbox', name='终端名称').fill('临时终端')
            first.get_by_role('button', name='保存', exact=True).click()
            expect(tab).to_contain_text('临时终端')

            layout = first.evaluate("(id) => localStorage.getItem('howhow.rightbar.' + id)", self.sid)
            second = browser.new_page()
            second.add_init_script(f"localStorage.setItem({json.dumps('howhow.rightbar.' + self.sid)}, {json.dumps(layout)})")
            second.goto(self.c.url)
            def legacy_claim(route):
                route.fulfill(status=405)
            second.route('**/api/terminals/*/claim', legacy_claim)
            second.get_by_role('button', name='接管输入').click()
            expect(second.locator('.howhow-terminal-error')).to_contain_text('当前 HowHow 服务不支持此操作')
            expect(second.locator('.toast-toast')).to_have_count(0)
            expect(second.locator('#notice')).to_be_hidden()
            second.unroute('**/api/terminals/*/claim', legacy_claim)
            second.get_by_role('button', name='接管输入').click()
            expect(second.locator('.howhow-terminal-error')).to_be_hidden()
            expect(first.get_by_role('button', name='接管输入')).to_be_visible()
            second.locator('.xterm-helper-textarea').focus()
            second.keyboard.type('echo takeover-ok')
            second.keyboard.press('Enter')
            second.wait_for_function("""() => [...document.querySelectorAll('.xterm-rows>div')]
                .some(row => row.textContent.trim() === 'takeover-ok')""")
            rows = self.c.call(f'/api/sessions/{self.sid}/terminals')['terminals']
            self.assertEqual(len(rows), 1)
            terminal = rows[0]['id']
            self.error(f'/api/terminals/{terminal}/input', {'data':'echo invalid-owner\r'}, code='TerminalInputOwned')
            second.evaluate("""() => document.dispatchEvent(new CustomEvent('howhow-open-file', {
                detail: {path: 'folder/data.txt'}}))""")
            second.locator('.file-document:visible').wait_for()
            layout = second.evaluate("(id) => localStorage.getItem('howhow.rightbar.' + id)", self.sid)
            saved = json.dumps(json.loads(layout), ensure_ascii=False)
            first.evaluate("(entry) => localStorage.setItem(...entry)", ['howhow.rightbar.' + self.sid, saved])
            first.reload()
            first.locator('.file-document:visible').wait_for()
            self.assertEqual(first.locator('.xterm-screen').count(), 0)
            inactive = first.locator('[data-dock-kind=terminal]')
            inactive.hover()
            inactive.locator('[data-dock-tab-close]').click()
            wait_for(lambda: self.c.call(f'/api/terminals/{terminal}')['state']['kind'] == 'exited')
            browser.close()

    def test_actual_conpty_unicode_resize_input_ctrlc_and_tree_close(self):
        terminal=self.c.call(f'/api/sessions/{self.sid}/terminals',{'cwd':'.'})['id']
        self.c.call(f'/api/terminals/{terminal}/size',{'cols':88,'rows':24},'PUT')
        self.error(f'/api/terminals/{terminal}/size',{'cols':0,'rows':24},'PUT','TerminalSize')
        output=bytearray();offset=0
        def read_terminal():
            nonlocal offset
            data=self.c.call(f'/api/terminals/{terminal}?offset={offset}')
            chunk=base64.b64decode(data['data']);output.extend(chunk);offset=data['next']
            if b'\x1b[6n' in chunk:self.c.call(f'/api/terminals/{terminal}/input',{'data':'\x1b[1;1R'})
        def contains(text, start=0):
            read_terminal()
            return output.find(text.encode(), start) >= 0

        self.c.call(f'/api/terminals/{terminal}/input', {
            'data': "function prompt { 'HOWHOW_TEST_'+'PROMPT> ' }; Write-Output ('验'+'证终端成功')\r",
        })
        wait_for(lambda: contains('验证终端成功'), 20)
        # The child must die with its terminal job; no console windows are opened.
        self.c.call(f'/api/terminals/{terminal}/input',{'data':"$howhowChild=Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile -Command Start-Sleep 120' -WindowStyle Hidden -PassThru; Write-Output ('CHILD_PID='+$howhowChild.Id)\r"})
        def child_pid():
            read_terminal()
            matches = re.findall(rb'CHILD_PID=(\d+)', output)
            return int(matches[-1]) if matches else None
        pid=wait_for(child_pid,20)
        self.c.call(f'/api/terminals/{terminal}/input', {
            'data': "Write-Output ('SLEEP_'+'READY'); Start-Sleep 30; Write-Output ('SLEEP_'+'FINISHED')\r",
        })
        wait_for(lambda: contains('SLEEP_READY'), 20)
        sleep_output = output.index(b'SLEEP_READY')
        self.c.call(f'/api/terminals/{terminal}/input', {'data': '\x03'})
        # The input endpoint acknowledges the write. Wait for PowerShell to finish cancelling.
        wait_for(lambda: contains('HOWHOW_TEST_PROMPT> ', sleep_output), 20)
        self.assertNotIn(b'SLEEP_FINISHED', output[sleep_output:])
        self.c.call(f'/api/terminals/{terminal}/input',{'data':"Write-Output ('AFTER_'+'INTERRUPT')\r"})
        wait_for(lambda:contains('AFTER_INTERRUPT'),20)
        self.c.call(f'/api/terminals/{terminal}/close',{})
        import ctypes
        process=ctypes.windll.kernel32.OpenProcess(0x1000,False,pid)
        if process:
            status=ctypes.c_ulong();ctypes.windll.kernel32.GetExitCodeProcess(process,ctypes.byref(status));ctypes.windll.kernel32.CloseHandle(process)
            self.assertNotEqual(status.value,259,'terminal descendant survived close')

    def test_default_permission_applies_before_first_chat_or_terminal(self):
        self.c.call('/api/settings',{'profiles':[],'permission':'read_only'},'PUT')
        created=self.c.call('/api/sessions',{'project':str(self.f.project)})
        self.assertEqual(created['experience']['permission'],'read_only')
        self.error(f'/api/sessions/{created["id"]}/terminals',{'cwd':'.'},code='ReadOnly')
        self.assertEqual(self.c.snapshot(self.sid)['experience']['permission'],'remember_exact')

    def test_permission_presets_change_real_command_admission(self):
        self.f.mode='command';self.start('command one')
        pending=lambda:next((row for row in self.c.snapshot(self.sid)['commands'] if row['state']['kind']=='awaiting_approval'),None)
        first=wait_for(pending)
        self.c.call(f'/api/sessions/{self.sid}/permission','read_only','PUT')
        finished=self.c.wait_finished(self.sid);self.assertEqual(finished['commands'][0]['state']['outcome']['kind'],'denied')
        self.assertEqual(finished['commands'][0]['output']['saved_bytes'],0)
        self.c.call(f'/api/sessions/{self.sid}/permission','allow_commands','PUT');self.start('command two')
        finished=self.c.wait_finished(self.sid);self.assertEqual(finished['commands'][-1]['state']['outcome'],{'kind':'exited','code':0})
        self.c.call(f'/api/sessions/{self.sid}/permission','ask_every_command','PUT');self.start('command three');command=wait_for(pending)
        self.c.call(f'/api/commands/{command["id"]}/decision',{'decision':'allow_session_exact_command'});self.c.wait_finished(self.sid)
        self.start('command four');command=wait_for(pending);self.c.call(f'/api/commands/{command["id"]}/decision',{'decision':'deny'});self.c.wait_finished(self.sid)
