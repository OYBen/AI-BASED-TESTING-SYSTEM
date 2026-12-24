import http.server as h,threading,sys,json,subprocess
class Fixture(h.BaseHTTPRequestHandler):
 def do_GET(self):
  if self.path=="/slow":__import__("time").sleep(1.1)
  self.send_response(200);self.send_header('Content-Type','text/html');self.end_headers();self.wfile.write(b"""<main>Idle<button onclick="this.innerText=document.body.dataset.result">Check</button></main><script>setTimeout(()=>fetch('/tick',{signal:AbortSignal.timeout(850)}).then(()=>document.body.dataset.result='OK').catch(()=>document.body.dataset.result='LATE'),1400)</script>""")
with h.HTTPServer(('127.0.0.1',0),Fixture) as srv:
 threading.Thread(target=srv.serve_forever,daemon=True).start()
 proc=subprocess.Popen([sys.executable,'-B','-X','utf8','adapters/browser/observe.py'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,encoding='utf8')
 def issue(**kw):
  print(json.dumps(kw),file=proc.stdin,flush=True)
  u=json.loads(proc.stdout.readline());print(u.get('reason'));v=u['artifact'];print(v['controls'],v['document'][:10]);return v
 try:
  r=issue(target='http://127.0.0.1:'+str(srv.server_port)+'/',lease={})
  __import__('time').sleep(3)
  assert issue(operation='activate',ref=1)['controls']==['OK']
 finally:proc.stdin.close();proc.wait();srv.shutdown()