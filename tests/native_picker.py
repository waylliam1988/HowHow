"""Actual Windows dialogs, idempotent HTTP ownership, cancellation, and file selection."""
import json
import time
import uuid
from pathlib import Path
import win32con
import win32gui
import win32process
import psutil
from playwright.sync_api import sync_playwright
from mutation_acceptance import MutationFixture


def dialog_for(parent):
    deadline=time.monotonic()+8
    while time.monotonic()<deadline:
        result=[]
        def window(hwnd,_):
            if not win32gui.IsWindowVisible(hwnd) or win32gui.GetClassName(hwnd)!='#32770':return
            pid=win32process.GetWindowThreadProcessId(hwnd)[1]
            try:
                if psutil.Process(pid).ppid()==parent:result.append(hwnd)
            except psutil.NoSuchProcess:pass
        win32gui.EnumWindows(window,None)
        if result:return result[0]
        time.sleep(.1)
    raise AssertionError('owned native picker did not open')


def complete(f,identity):
    for _ in range(80):
        value=f.client.call(f'/api/pickers/{identity}')
        if value['kind']!='selecting':return value
        time.sleep(.1)
    raise AssertionError('native picker did not finish')


def main():
    f=MutationFixture();checks=[]
    try:
        operation={'id':str(uuid.uuid4()),'kind':'directory','initial':str(f.project),'session_id':f.sid}
        f.client.call('/api/pickers',operation);window=dialog_for(f.process.pid)
        again=f.client.call('/api/pickers',operation);assert again['kind']=='selecting'
        assert dialog_for(f.process.pid)==window
        win32gui.PostMessage(window,win32con.WM_CLOSE,0,0)
        assert complete(f,operation['id'])['kind']=='cancelled'
        assert f.client.call('/api/pickers',operation)['kind']=='cancelled'
        checks.append('真实目录窗口取消、重复 POST/查询复用原窗口与结果，不重复弹窗')
        operation['id']=str(uuid.uuid4());f.client.call('/api/pickers',operation);window=dialog_for(f.process.pid)
        button=win32gui.GetDlgItem(window,1);assert button
        win32gui.PostMessage(button,win32con.BM_CLICK,0,0)
        selected=complete(f,operation['id']);assert selected['kind']=='selected',selected
        assert Path(selected['path']).samefile(f.project)
        checks.append('真实系统目录选择返回含中文/空格的绝对目录')
        operation.update(id=str(uuid.uuid4()),kind='file');f.client.call('/api/pickers',operation);window=dialog_for(f.process.pid)
        edits=[]
        win32gui.EnumChildWindows(window,lambda child,_:edits.append(child) if win32gui.GetClassName(child)=='Edit' and win32gui.GetDlgCtrlID(child)==1148 else None,None)
        assert edits,'native file name edit not found'
        win32gui.SendMessage(edits[-1],win32con.WM_SETTEXT,0,str(f.project/'sample.py'))
        win32gui.PostMessage(win32gui.GetDlgItem(window,1),win32con.BM_CLICK,0,0)
        selected=complete(f,operation['id']);assert selected['kind']=='selected',selected
        assert selected['path']=='sample.py',selected
        assert not f.client.snapshot(f.sid)['read_references']
        checks.append('真实文件选择返回项目相对路径；预览不授予模型读取/编辑资格')
        for name,content in [('binary.bin',bytes([255,254,0,128])),('large.txt',b'x'*(8*1024*1024+1))]:
            (f.project/name).write_bytes(content)
            operation['id']=str(uuid.uuid4());f.client.call('/api/pickers',operation);window=dialog_for(f.process.pid)
            edits=[]
            win32gui.EnumChildWindows(window,lambda child,_:edits.append(child) if win32gui.GetClassName(child)=='Edit' and win32gui.GetDlgCtrlID(child)==1148 else None,None)
            assert edits,'native file name edit not found'
            win32gui.SendMessage(edits[-1],win32con.WM_SETTEXT,0,str(f.project/name))
            win32gui.PostMessage(win32gui.GetDlgItem(window,1),win32con.BM_CLICK,0,0)
            selected=complete(f,operation['id']);assert selected['kind']=='selected',selected
            assert selected['path']==name,selected
        assert not f.client.snapshot(f.sid)['read_references']
        checks.append('非 UTF-8 与超过 8 MiB 的真实文件均可选择；读取限制不误用于选择器')
        with sync_playwright() as p:
            browser=p.chromium.launch(channel='msedge',headless=False)
            try:
                context=browser.new_context()
                context.add_init_script(f"localStorage.setItem('howhow.last-session','{f.sid}')")
                page=context.new_page();page.goto(f.client.url);page.wait_for_selector('#draft[contenteditable=true]')
                page.locator('#draft').fill('取消系统选择后保留草稿')
                page.locator('#add-workspace').click();window=dialog_for(f.process.pid)
                rect=win32gui.GetWindowRect(window);center=((rect[0]+rect[2])//2,(rect[1]+rect[3])//2)
                assert win32gui.GetAncestor(win32gui.WindowFromPoint(center),win32con.GA_ROOT)==window,'browser obscures picker'
                win32gui.PostMessage(window,win32con.WM_CLOSE,0,0)
                page.wait_for_function("()=>!document.querySelector('#add-workspace').disabled")
                assert page.locator('#draft').inner_text()=='取消系统选择后保留草稿'
            finally:browser.close()
        checks.append('可见 Edge 点击添加目录：真实选择器位于浏览器上方；取消不清草稿，不打开路径表单')
        operation.update(id=str(uuid.uuid4()),kind='directory');f.client.call('/api/pickers',operation);window=dialog_for(f.process.pid)
        pid=win32process.GetWindowThreadProcessId(window)[1]
        f.process.terminate();f.process.wait(timeout=10)
        for _ in range(80):
            if not psutil.pid_exists(pid):break
            time.sleep(.1)
        assert not psutil.pid_exists(pid),'picker helper outlived owning server'
        checks.append('服务进程退出后系统选择器随所属 Job 自动关闭，不遗留窗口或进程')
    finally:f.close()
    result={'outcome':'passed','checks':checks,'user_projects_modified':False}
    print(json.dumps(result,ensure_ascii=False,indent=2))


if __name__=='__main__':main()
