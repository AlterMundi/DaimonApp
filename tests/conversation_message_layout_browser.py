"""Human messages are told apart by background, not alignment; a reply is
indented under the message it answers only when it is out of order.

Real dashboard modules and stylesheet in Chromium with a synthetic API; no
providers. Writes screenshots (dark and light) beside --output.
"""
import argparse, json, re, threading, mimetypes
from pathlib import Path
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from playwright.sync_api import sync_playwright

parser = argparse.ArgumentParser()
parser.add_argument('--output', type=Path, required=True)
parser.add_argument('--chromium', default='/usr/bin/chromium')
args = parser.parse_args()
web = Path(__file__).resolve().parents[1] / 'dashboard/web'


class Child(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        path = self.path.split('?', 1)[0]
        if path == '/':
            s = (web / 'index.html').read_text()
            s = re.sub(r'\s*<script src="(?:https://telegram.org[^"\n]*|assets/app.js)" defer></script>', '', s)
            s = s.replace('<body>', '<body class="conversation-mode standalone-conversation">')
            s = s.replace('<section id="conversation" hidden', '<section id="conversation"')
            data, mime = s.encode(), 'text/html'
        elif path.startswith('/assets/'):
            p = web / path.removeprefix('/assets/')
            data, mime = p.read_bytes(), mimetypes.guess_type(p)[0] or 'application/octet-stream'
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', mime)
        self.end_headers()
        self.wfile.write(data)


MOUNT = '''()=>{
  const rev='a'.repeat(64),entry_binding=[100,{chat_id:100,thread_id:3},28,'native-fixture'];
  const answer=(id,minute,text)=>({id,kind:'integrator_answer',label:'Daimon',sequence:minute,revision:rev,
    preview:text,observed_at:'2026-12-13T10:'+String(minute).padStart(2,'0')+':00Z',current:true,native_binding_current:true});
  const items=[
    answer('answer-plan',1,'Here is the plan for the rail: dock it from 700 px and slide it on phones.'),
    answer('answer-scroll',3,'The scroll fix is ready; it keeps your place while older messages load.'),
    answer('answer-header',5,'The header now names the harness that really serves the conversation.'),
  ];
  const input=(id,minute,text,reply)=>({id,text,phase:'answered',received_at:'2026-12-13T10:'+String(minute).padStart(2,'0')+':30Z',
    entry_binding,...(reply?{reply:{source:reply,revision:rev}}:{})});
  window.fixtureInputs=[
    input('in-order',3,'Great, ship the scroll fix.','answer-scroll'),
    input('plain',5,'Thanks, that reads much better.'),
    input('out-of-order',6,'About the rail: can it also dock on a tablet held upright?','answer-plan'),
  ];
  const api=async(route)=>{
    if(route==='interaction/draft')return{revision:0,text:''};
    if(route.startsWith('gateway/v1/originals?'))return{binding:'b'.repeat(64),entry_binding,csrf:'fixture',more:false,
      items:fixtureInputs.map((receipt,index)=>({...receipt,sequence:index+1,native_binding_current:true}))};
    return{binding:'b'.repeat(64),csrf:'fixture',items:route.startsWith('interaction?')?items:[],newest:{delivery:0,native:0},
      more:false,can_speak:true,can_download_files:true,can_select_claude:true,goal_controls:[]};
  };
  window.fixtureUI=Conversation.mount({api,headers:()=>({'X-Dashboard-CSRF':'fixture'}),setCsrf(){},modeChanged(){},standalone:true});
  fixtureUI.identity('human:fixture:one');fixtureUI.authenticated();return fixtureUI.refresh();
}'''

LIGHT = '''()=>{const r=document.documentElement.style;
  r.setProperty('--dm-ui-surface','#ffffff');r.setProperty('--dm-ui-background','#f4f6f8');
  r.setProperty('--dm-ui-text','#16202a');r.setProperty('--dm-ui-accent','#2a7fb8');
  document.body.style.background='#f4f6f8';document.body.style.color='#16202a';}'''

server = ThreadingHTTPServer(('127.0.0.1', 0), Child)
origin = 'http://127.0.0.1:' + str(server.server_port)
threading.Thread(target=server.serve_forever, daemon=True).start()
results = []
try:
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.chromium, args=['--no-sandbox'])
        try:
            for theme in ('dark', 'light'):
                page = browser.new_page(viewport={'width': 900, 'height': 1500})
                errors = []
                page.on('pageerror', lambda e: errors.append(str(e)))
                page.goto(origin + '/?view=conversation&client=standalone')
                page.wait_for_function('!!window.Conversation')
                if theme == 'light':
                    page.evaluate(LIGHT)
                page.evaluate(MOUNT)
                timeline = page.locator('#conversation-timeline')
                for id_ in ('in-order', 'plain', 'out-of-order'):
                    timeline.locator(f'[data-input-id="{id_}"]').wait_for()
                box = lambda sel: page.locator(sel).evaluate(
                    '(e)=>{const s=getComputedStyle(e);return{left:e.getBoundingClientRect().left,bg:s.backgroundColor,nested:e.dataset.nested||null}}')
                answer = box('[data-source-id="answer-header"]')
                plain = box('[data-input-id="plain"]')
                in_order = box('[data-input-id="in-order"]')
                nested = box('[data-input-id="out-of-order"]')
                order = page.evaluate('''()=>[...document.querySelectorAll('#conversation-timeline > *')]
                  .map(e=>e.dataset.inputId||e.dataset.sourceId).filter(Boolean)''')
                # Human messages: same left edge as the daimon's, another background.
                assert plain['left'] == answer['left'], (plain, answer)
                assert plain['bg'] != answer['bg'], (plain, answer)
                assert in_order['left'] == answer['left'] and in_order['nested'] is None, in_order
                # Out of order: placed under the message it answers, indented.
                assert nested['nested'] == 'true' and nested['left'] > answer['left'], nested
                assert order.index('out-of-order') == order.index('answer-plan') + 1, order
                assert not errors, errors
                shot = args.output.with_name(f'message-layout-{theme}.png')
                # Show the whole timeline, not only its scrolled end.
                timeline.evaluate("(e)=>{e.style.maxHeight='none';e.style.height='auto';e.style.overflow='visible';e.style.flex='none';}")
                timeline.screenshot(path=str(shot))
                results.append({'theme': theme, 'order': order, 'human_background': plain['bg'],
                                'daimon_background': answer['bg'], 'nested_indent_px': nested['left'] - answer['left'],
                                'screenshot': shot.name})
                page.close()
        finally:
            browser.close()
finally:
    server.shutdown()
    server.server_close()
args.output.parent.mkdir(parents=True, exist_ok=True)
args.output.write_text(json.dumps({'scope': 'Real modules and stylesheet, synthetic API; no providers', 'cases': results}, indent=2))
print(json.dumps({'passed': len(results)}))
