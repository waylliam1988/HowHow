import json
import re
import zipfile
from .support import ExperienceCase, identity, wait_for


class FilesAndArchive(ExperienceCase):
    def test_edge_upload_pdf_workbook_terminal_and_queue_recovery(self):
        from playwright.sync_api import expect, sync_playwright
        from openpyxl import Workbook
        from openpyxl.styles import Border, Side
        connection = self.c.call('/api/bootstrap')['connection']
        profile_id = identity()
        self.c.call('/api/settings', {'profiles': [
            {'id': profile_id, 'name': 'Vision fixture', 'connection': connection, 'images': True}
        ], 'permission': 'ask_every_command'}, 'PUT')
        self.c.call(f'/api/sessions/{self.sid}/profile', {'id': profile_id}, 'PUT')
        workbook=Workbook();workbook.active.append(['value','text']);workbook.active.append([42,'中文表格'])
        workbook.active['C2'] = '=A2*2'
        workbook.active.merge_cells('A3:B3')
        workbook.active['A3'] = 'merged'
        workbook.active['A3'].border = Border(bottom=Side(style='thick', color='2040A0'))
        workbook.active.column_dimensions['B'].width = 30
        workbook.active.column_dimensions['D'].hidden = True
        workbook.active['D2'] = 'hidden column'
        workbook.active.row_dimensions[4].hidden = True
        workbook.active['A4'] = 'hidden row'
        workbook.active.freeze_panes = 'A2'
        workbook.create_sheet('第二页')['A1'] = 'other sheet'
        workbook.save(self.f.project/'workbook.xlsx')
        # A minimal real PDF (xref offsets included), not a mocked viewer response.
        stream=b'BT /F1 18 Tf 40 120 Td (PDF verification text) Tj ET'
        second_stream = b'BT /F1 18 Tf 40 120 Td (second page) Tj ET'
        page_object = b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 700] /Resources << /Font << /F1 4 0 R >> >> /Contents %d 0 R >>'
        objects=[b'<< /Type /Catalog /Pages 2 0 R >>',b'<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>',page_object % 5,b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',b'<< /Length '+str(len(stream)).encode()+b' >>\nstream\n'+stream+b'\nendstream',page_object % 7,b'<< /Length '+str(len(second_stream)).encode()+b' >>\nstream\n'+second_stream+b'\nendstream']
        data=bytearray(b'%PDF-1.4\n');offsets=[0]
        for index,obj in enumerate(objects,1):offsets.append(len(data));data.extend(f'{index} 0 obj\n'.encode()+obj+b'\nendobj\n')
        xref=len(data);data.extend(f'xref\n0 {len(objects)+1}\n0000000000 65535 f \n'.encode());data.extend(b''.join(f'{offset:010} 00000 n \n'.encode() for offset in offsets[1:]));data.extend(f'trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF'.encode());(self.f.project/'document.pdf').write_bytes(data)
        with sync_playwright() as p:
            browser=p.chromium.launch(channel='msedge',headless=True);page=browser.new_page(viewport={'width':1500,'height':1000});errors=[];page.on('pageerror',lambda error:errors.append(str(error)));page.goto(self.c.url);page.wait_for_selector('#draft[contenteditable=true]')
            # Unknown upload response is recovered with the same UUID from IndexedDB.
            def lost_upload(route):
                route.fetch();route.abort()
            page.route('**/attachments',lost_upload)
            card = page.locator('.input-card')

            def drop_text(name, text):
                card.evaluate("""(node, [name, text]) => {
                    const dataTransfer = new DataTransfer();
                    dataTransfer.items.add(new File([text], name, {type: 'text/plain'}));
                    node.dispatchEvent(new DragEvent('drop', {bubbles: true, cancelable: true, dataTransfer}));
                }""", [name, text])

            drop_text('lost.txt', 'lost upload proof')
            page.get_by_role('button',name='重试',exact=True).wait_for();page.unroute('**/attachments',lost_upload);page.reload();page.wait_for_function('() => [...document.querySelectorAll(".howhow-attachment-card")].some(card=>card.textContent.includes("lost.txt")&&card.textContent.includes("KiB"))')
            self.assertEqual(sum(file['name']=='lost.txt' for file in self.c.snapshot(self.sid)['experience']['attachments']),1)
            drop_text('first.txt', 'upload recovery proof')
            attachments = page.locator('.howhow-attachment-rail .howhow-attachment-card')
            expect(attachments.filter(has_text='first.txt')).to_contain_text('KiB')
            png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC'
            page.locator('#draft').evaluate("""(node, png) => {
                const clipboardData = new DataTransfer();
                const bytes = Uint8Array.from(atob(png), char => char.charCodeAt(0));
                clipboardData.items.add(new File([bytes], 'screenshot.png', {type: 'image/png'}));
                node.dispatchEvent(new ClipboardEvent('paste', {bubbles: true, cancelable: true, clipboardData}));
            }""", png)
            expect(attachments.filter(has_text='screenshot.png')).to_contain_text('KiB')
            page.locator('#draft').fill('unsent draft');page.reload();page.wait_for_selector('.howhow-attachment-card');self.assertEqual(page.locator('#draft').inner_text(),'unsent draft')
            self.f.mode='hold';page.get_by_role('button',name='发送',exact=True).click();self.assertTrue(self.f.at_final.wait(5))
            page.locator('#settings').click()
            page.get_by_role('combobox', name='运行时按 Enter').select_option('next_turn')
            page.get_by_role('button', name='关闭设置').click()
            page.locator('#draft').fill('queued original')
            page.get_by_role('button', name='排队发送', exact=True).click()
            page.wait_for_selector('[data-queued-id]')
            page.get_by_role('button',name='编辑排队消息',exact=True).click();page.get_by_role('textbox',name='编辑排队消息').fill('queued edited');page.get_by_role('button',name='保存排队消息').click();page.get_by_text('queued edited',exact=True).wait_for()
            page.reload();page.wait_for_selector('[data-queued-id]');self.assertIn('queued edited',page.locator('.queue-dock').inner_text())
            page.get_by_role('button',name='停止',exact=True).click();page.wait_for_selector('#send[aria-label="发送"]');self.assertIn('已保留',page.locator('.queue-dock').inner_text());self.f.release.set();self.f.mode='simple'
            # Attachments sent through the real browser appear in provider multimodal content.
            self.assertIn('upload recovery proof',json.dumps(self.f.requests[0],ensure_ascii=False))
            user = next(message for message in self.f.requests[0]['messages'] if message['role'] == 'user')
            images = [part['image_url']['url'] for part in user['content'] if part['type'] == 'image_url']
            self.assertEqual(images, [f'data:image/png;base64,{png}'])
            def open_file(path):
                page.evaluate('path=>document.dispatchEvent(new CustomEvent("howhow-open-file",{detail:{path}}))',path)
            open_file('document.pdf')
            pdf = page.locator('.file-document:visible')
            pdf.get_by_label('第 1 页', exact=True).locator('.howhow-pdf-text').wait_for()
            self.assertIn('PDF verification text', pdf.locator('.howhow-pdf-text').first.inner_text())
            pdf.get_by_label('第 2 页', exact=True).evaluate('(node) => node.scrollIntoView()')
            pdf.get_by_label('第 2 页', exact=True).locator('.howhow-pdf-text').wait_for()
            self.assertIn('second page', pdf.get_by_label('第 2 页', exact=True).inner_text())
            scroller = pdf.locator('.file-document-scroll')
            box = scroller.bounding_box()
            page.mouse.move(box['x'] + box['width'] / 2, box['y'] + box['height'] - 15)
            page.wait_for_selector('.howhow-preview-zoom[data-visible]')
            page.get_by_role('combobox', name='PDF 缩放').select_option('200')
            self.assertEqual(round(pdf.get_by_label('第 2 页', exact=True).bounding_box()['width']), 600)
            open_file('workbook.xlsx')
            page.locator('.howhow-sheet:visible').wait_for()
            self.assertIn('中文表格', page.locator('.howhow-sheet:visible').inner_text())
            self.assertEqual(page.locator('.howhow-sheet:visible tr[data-frozen]').count(),1)
            page.locator('.howhow-sheet:visible td[data-row="1"][data-col="2"]').click()
            self.assertEqual(page.get_by_role('textbox',name='公式栏').input_value(),'=A2*2')
            merged = page.locator('.howhow-sheet:visible td[data-row="2"][data-col="0"]')
            self.assertEqual(merged.get_attribute('colspan'), '2')
            self.assertEqual(merged.evaluate('(node) => node.style.borderBottomWidth'), '3px')
            self.assertGreater(page.locator('.howhow-sheet:visible thead th').nth(2).bounding_box()['width'], 100)
            self.assertFalse(page.locator('.howhow-sheet:visible [data-row="1"][data-col="3"]').is_visible())
            self.assertFalse(page.locator('.howhow-sheet:visible [data-row="3"][data-col="0"]').is_visible())
            page.get_by_role('tab',name='第二页').click()
            self.assertIn('other sheet',page.locator('.howhow-sheet:visible').inner_text())
            page.get_by_role('button', name='新标签页', exact=True).click()
            page.get_by_role('button', name='新建终端', exact=True).click()
            page.wait_for_selector('.xterm-screen')
            page.wait_for_timeout(800)
            page.locator('.xterm-helper-textarea').fill('');page.locator('.xterm-helper-textarea').focus();page.keyboard.type("Write-Output ('BROWSER_'+'TERMINAL_OK')");page.keyboard.press('Enter')
            page.wait_for_function('() => [...document.querySelectorAll(".xterm-rows>div")].some(row=>row.textContent.trim()==="BROWSER_TERMINAL_OK")',timeout=20000)
            terminals_url = f'/api/sessions/{self.sid}/terminals'
            terminal, = self.c.call(terminals_url)['terminals']
            expect(page.locator('.howhow-terminal-status')).to_be_hidden()
            page.reload()
            page.wait_for_function('() => [...document.querySelectorAll(".xterm-rows>div")].some(row=>row.textContent.trim()==="BROWSER_TERMINAL_OK")')
            self.assertEqual([entry['id'] for entry in self.c.call(terminals_url)['terminals']], [terminal['id']])
            terminal_tab = page.locator('[data-dock-kind=terminal]')
            takeover = page.get_by_role('button', name='接管输入', exact=True)
            expect(takeover).to_be_visible()
            takeover.click()
            expect(page.locator('.howhow-terminal-status')).to_be_hidden()
            terminal_tab.click(button='right')
            page.get_by_role('menuitem', name=re.compile(r'^关闭(?:\s|Ctrl|$)')).click()
            page.wait_for_selector('[data-dock-kind=terminal]',state='detached')
            wait_for(lambda: self.c.call(f'/api/terminals/{terminal["id"]}')['state']['kind'] == 'exited')
            self.assertEqual(errors,[])
            browser.close()

    def test_archive_current_session_and_empty_process_rows(self):
        from playwright.sync_api import sync_playwright

        self.f.mode = 'mutation'
        self.start('Archive and spacing')
        before = self.c.wait_finished(self.sid)
        self.assertTrue(any(
            block['kind'] == 'text' and not block['text'].strip()
            for message in before['messages'] for block in message['blocks']
        ), 'fixture must persist whitespace-only model output')
        saved_draft = 'draft still belongs to the archived session'
        self.c.call(f'/api/sessions/{self.sid}/draft', {'text': saved_draft}, 'PUT')

        with sync_playwright() as p:
            browser = p.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1440, 'height': 1000})
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(self.c.url)
            page.locator('[data-turn-process]').click()
            page.wait_for_selector('#timeline .row-root:visible')
            gaps = page.locator('#timeline .row-root').evaluate_all('''rows => rows.map(row => {
                let previous = row.previousElementSibling;
                while (previous?.hidden) previous = previous.previousElementSibling;
                return {
                    reasoning: previous?.classList.contains('reasoning-root'),
                    gap: previous ? row.getBoundingClientRect().top - previous.getBoundingClientRect().bottom : null,
                };
            })''')
            self.assertTrue(all(item['reasoning'] and abs(item['gap'] - 4) < 1 for item in gaps), gaps)
            self.assertEqual(page.locator('#timeline .assistant-root:visible').count(), 1)
            page.locator('#settings').click()
            page.wait_for_selector('.howhow-settings[open]')
            self.assertEqual(page.locator('.howhow-settings').get_by_text('会话记录', exact=True).count(), 0)
            page.keyboard.press('Escape')

            page.get_by_role('button', name='会话更多操作').click()
            page.get_by_role('menuitem', name='复制会话为 Markdown').wait_for()
            with page.expect_download() as downloaded:
                page.get_by_role('menuitem', name='下载会话日志').click()
            with zipfile.ZipFile(downloaded.value.path()) as archive:
                metadata = json.loads(archive.read('session.jsonl').splitlines()[0])
                self.assertEqual(metadata['data']['id'], self.sid)

            page.get_by_role('button', name='会话更多操作').click()
            page.get_by_role('menuitem', name='归档会话', exact=True).click()
            page.wait_for_selector('#draft[contenteditable=false]')
            toast = page.locator('.toast-toast[role=alert]').filter(has_text='会话已归档')
            self.assertEqual(toast.text_content(), '会话已归档，可撤销或筛选已归档会话')
            self.assertEqual(len(self.c.call('/api/sessions')['sessions']), 1)
            toast.get_by_role('button', name='撤销').click()
            wait_for(lambda: self.c.snapshot(self.sid)['navigation']['visibility'] == 'active')
            self.assertEqual(page.locator('#draft').get_attribute('contenteditable'), 'false')
            page.reload()
            row = page.locator(f'#sessions [data-session-id="{self.sid}"]')
            row.click()
            page.wait_for_selector('#draft[contenteditable=true]')
            self.assertEqual(page.locator('#draft').inner_text(), saved_draft)
            self.assertEqual(errors, [])
            browser.close()

    def test_send_failure_centers_on_composer_with_rightbar_open(self):
        from playwright.sync_api import expect, sync_playwright

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            page = browser.new_page(viewport={'width': 1600, 'height': 1000}, reduced_motion='reduce')
            page.goto(self.c.url)
            page.get_by_role('button', name='展开右侧栏').click()
            page.route('**/api/sessions/*/runs', lambda route: route.fulfill(status=405))
            draft = page.locator('#draft')
            draft.fill('Keep my original request')
            draft.press('Enter')
            toast = page.locator('.toast-toast')
            expect(toast).to_contain_text('发送未确认')
            expect(toast).to_contain_text('当前 HowHow 服务不支持此操作')
            expect(toast).not_to_contain_text('HTTP 405')
            expect(page.locator('#notice')).to_be_hidden()
            expect(draft).to_have_text('Keep my original request')
            centers = page.evaluate("""() => ['.toast-toast', '[data-composer-card]'].map(selector => {
                const rect = document.querySelector(selector).getBoundingClientRect();
                return rect.left + rect.width / 2;
            })""")
            self.assertAlmostEqual(*centers, delta=1)
            self.assertGreater(abs(centers[1] - 800), 100)
            self.assertAlmostEqual(toast.bounding_box()['y'], 40, delta=1)
            browser.close()
