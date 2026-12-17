import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createHash,randomUUID} from 'node:crypto';
import {copyFile,mkdir,readFile,writeFile} from 'node:fs/promises';
import {resolve,join,dirname} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {chromium} from 'playwright-core';

const root=resolve(process.env.ABTS_WORKSPACE_EVIDENCE || 'artifacts/workspace-direct/run-'+randomUUID().slice(0,8));
const binary=resolve(process.env.ABTS_SMOKE_BIN_DIR || 'artifacts/tabler-build/debug','coordinator'+(process.platform==='win32'?'.exe':''));
const sourceRoot=resolve('crates/coordinator/src');
const sha=value=>createHash('sha256').update(value).digest('hex');
const now=()=>Math.floor(Date.now()/1000);
const tokens=Object.fromEntries(['intake','runner','inspector','admin','operator','auditor','acceptor','target','legacy'].map(key=>[key,randomUUID()]));
const baseEnv=Object.fromEntries(Object.entries(process.env).filter(([name])=>!name.startsWith('COORDINATOR_')));
const result={checks:{}};
await mkdir(root,{recursive:true});

async function boot(database,evidence) {
  const child=spawn(binary,[],{windowsHide:true,env:{...baseEnv,COORDINATOR_ADDR:'127.0.0.1:0',
    COORDINATOR_DB:database,COORDINATOR_EVIDENCE_DIR:evidence,COORDINATOR_ENABLE_WORKBENCH:'1',
    COORDINATOR_ENABLE_WORKSPACE_DIRECT:'1',COORDINATOR_WORKBENCH_ENGINEERING:'1',COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN:tokens.admin,
    COORDINATOR_INTAKE_TOKEN:tokens.intake,COORDINATOR_RUNNER_TOKEN:tokens.runner,COORDINATOR_INSPECTOR_TOKEN:tokens.inspector},
    stdio:['ignore','pipe','pipe']});
  const exited=new Promise(resolve=>child.once('exit',resolve));
  let errorLog='';
  child.stderr.on('data',chunk=>errorLog+=chunk);
  const url=await new Promise((resolve,reject)=>{
    let stdout='';
    const timer=setTimeout(()=>{child.kill();reject(new Error(errorLog||'coordinator startup timed out'));},12000);
    child.stdout.on('data',part=>{
      stdout+=part;
      const address=stdout.match(/coordinator listening on (127\.0\.0\.1:\d+)/)?.[1];
      if(address){clearTimeout(timer);resolve('http://'+address);}
    });
    child.once('exit', code=>{ clearTimeout(timer);reject(new Error('coordinator exited '+code+' '+errorLog));});
    child.once('error',err=>{clearTimeout(timer);reject(err);});
  });
  async function req(status,path, actor,body) {
    const response=await fetch(url+path,{method:body===undefined?'GET':'POST',
      headers:{Authorization:'Bearer '+tokens[actor],'Content-Type':'application/json'},
      body:body===undefined?undefined:JSON.stringify(body),signal:AbortSignal.timeout(7000)});
    const raw=await response.text();
    assert.equal(response.status,status,path+' '+raw);
    return raw ? JSON.parse(raw):null;
  }
  return {url,req,async stop(){child.kill();await exited;}};
}

const workspace='retail-local';
const iteration='refund-iteration';
const mapping={workspace_id:workspace,organization_id:'synthetic-org',project_id:iteration,
  legacy_project_id:'old-iteration',delivery_type:'iteration'};
async function enroll(req,enrollment) {
  await req(204,'/v1/workspace-auth/local-enrollment','admin',{reason:'本机合成授权验证',enrollment});
}
async function permission(req,principal,action,project,kind,id='*') {
  await enroll(req,{operation:'permission',principal_id:principal,workspace_id:workspace,project_id:project,
    action,object_kind:kind,object_id:String(id)});
}
async function identity(req,principal) {
  const wire={channel:'workbench',issuer:'workspace-local',tenant:'synthetic-org',subject:principal};
  await enroll(req,{operation:'principal',principal_id:principal,kind:'person'});
  await enroll(req,{operation:'identity',principal_id:principal,...wire});
  await enroll(req,{operation:'token',...wire,audience:'abts-workbench-local',token_sha256:sha(tokens[principal]),expires_at:now()+3600});
}
const detail=id=>'/v1/workbench/workspace-tasks/'+id;
const input=(external_id,objective)=>({workspace_id:workspace,project_id:null,external_id,objective});
const release=(expected_scope_version,target_build)=>({expected_scope_version,target_build,target_environment:'local-synthetic',
  expectation:'核对合成回单与冻结依据',manifest:{assets:[],digest:sha('[]')}});

async function begin(req,task,role,suffix) {
  const runner_id='isolated-'+suffix;
  const claim=await req(200,'/v1/claims','runner',{runner_id,role_ids:[role]});
  assert.equal(claim.task_id,task);
  assert.equal(claim.project_id,'');
  const fence={runner_id,generation:claim.generation};
  const path='/v1/attempts/'+claim.attempt_id;
  await req(204,path+'/loaded','runner',{...fence,manifest_digest:claim.manifest.digest,assets:[],workspace_id:'attempt-'+suffix});
  await req(204,path+'/start','runner',fence);
  return {claim,fence,path};
}
async function proof(req,work,record,submitted) {
  const content=JSON.stringify(record), digest=sha(content),reference=digest+'.json';
  await req(204,work.path+'/evidence','runner',{...work.fence,digest,content});
  if(submitted) await req(200,work.path+'/submit','runner',{...work.fence,outcome:'passed',evidence:[{digest,reference}]});
  return digest;
}
async function click(page,name) { await page.getByRole('button',{name,exact:true}).click(); }
async function postFrom(page,path,button,status=200) {
  const response=page.waitForResponse(r=>r.request().method()==='POST' && new URL(r.url()).pathname===path);
  await page.getByRole('dialog').getByRole('button',{name:button,exact:true}).click();
  const actual=await response;
  assert.equal(actual.status(),status,await actual.text());
  const body=await actual.json();
  await page.getByRole('dialog').waitFor({state:'hidden'});
  return body;
}
async function pageAt(browser,url,actor,id) {
  const page=await browser.newPage({viewport:{width:1320,height:960}});
  page.setDefaultTimeout(8000);
  await page.goto(url+'/workbench'+(id?'?task='+id+'#task':'#workspaces'));
  await page.getByLabel('访问凭据').fill(tokens[actor]);
  await click(page,id?'打开任务':'打开工作空间');
  return page;
}

async function fresh() {
  const database=join(root,'fresh.sqlite');
  const engine=await boot(database,join(root,'fresh-evidence'));
  let browser;
  const {url,req}=engine;
  try {
    await req(200,'/v1/workspace-admin/legacy-mappings','admin',mapping);
    await req(200,'/v1/workspace-admin/legacy-mappings','admin',{workspace_id:'other-local',organization_id:'synthetic-org',
      project_id:'other-iteration',legacy_project_id:'other-project',delivery_type:'iteration'});
    for (const who of ['operator','auditor','acceptor','target']) await identity(req,who);
    await permission(req,'operator','task.create',null,'workspace',workspace);
    for (const action of ['task.read','task.release','task.transfer_out','task.evidence.read','task.review.create','report_snapshot.read','report_snapshot.share'])
      await permission(req,'operator',action,null,'task');
    for (const action of ['task.read','task.release','task.evidence.read'])
      for (const who of ['operator','target']) await permission(req,who,action,iteration,'task');
    for (const action of ['task.transfer_in','report.read','report.write'])
      await permission(req,'operator',action,iteration,'project',iteration);
    await permission(req,'target','report.read',iteration,'project',iteration);
    await permission(req,'auditor','task.read',null,'task');
    await permission(req,'auditor','task.review.decide',null,'task');
    await permission(req,'acceptor','task.read',null,'task');
    await permission(req,'acceptor','task.accept',null,'task');
    browser=await chromium.launch({headless:true,...(process.platform==='win32'?{channel:'chrome'}:{})});
    const page=await pageAt(browser,url,'operator');
    await click(page,'发起工作空间直挂任务');
    await page.getByLabel('测试目标').fill('在途退款热修复');
    const moving=await postFrom(page,'/v1/tasks','创建直挂任务',201);
    assert.equal(moving.project_id,null);
    await click(page,'冻结并放行');
    await page.getByLabel('目标构建').fill('6.3.2');
    await page.getByLabel('目标环境').fill('local-synthetic');
    await page.getByLabel('判定依据').fill('核对合成回单与冻结依据');
    await postFrom(page,detail(moving.id)+'/release','确认放行');
    const old=await begin(req,moving.id,'test-worker','old');
    const oldDigest=await proof(req,old,{build:'6.3.2',observation:'before stop'},false);
    await click(page,'刷新');
    const transfer='/v1/tasks/'+moving.id+'/scope-transfers';
    await req(403,transfer,'target',{expected_scope_version:1,target_project_id:iteration,request_key:'ungranted',reason:'fixture'});
    await req(403,transfer,'operator',{expected_scope_version:1,target_project_id:'other-iteration',request_key:'cross',reason:'fixture'});
    await click(page,'转入迭代');
    await page.getByLabel('转入原因').fill('同空间迭代接收');
    const pending=await postFrom(page,transfer,'提交转入申请');
    const completion={expected_scope_version:1,request_key:pending.request_key,reconciliation_reference:'synthetic/no-external-effects'};
    await req(409,transfer+'/complete','operator',completion);
    await req(204,'/v1/claims','runner',{runner_id:'another-local-node'});
    await req(409,detail(moving.id)+'/release','operator',release(1,'6.3.2'));
    await req(409,old.path+'/renew','runner',old.fence);
    await req(204,old.path+'/stop-confirmed','inspector',{...old.fence,inspector_id:'local-receipt-fixture',
      observed_at:now(),observation:'本机协议夹具确认没有启动外部工作'});
    await click(page,'刷新');
    await click(page,'确认转入');
    await page.getByLabel('外部副作用核对引用').fill(completion.reconciliation_reference);
    const completed=await postFrom(page,transfer+'/complete','确认转入迭代');
    assert.equal(completed.state,'completed');
    assert.equal((await req(200,transfer,'operator',{expected_scope_version:1,target_project_id:iteration,
      request_key:pending.request_key,reason:'同空间迭代接收'})).state,'completed');
    assert.equal((await req(200,transfer+'/complete','operator',completion)).state,'completed');
    const moved=await req(200,'/v1/tasks/'+moving.id,'target');
    assert.deepEqual([moved.id,moved.project_id,moved.scope_version,moved.status],[moving.id,iteration,2,'received']);
    const proofUrl=detail(moving.id)+'/attempts/'+old.claim.attempt_id+'/evidence/'+oldDigest;
    assert.equal((await req(200,proofUrl,'operator')).build,'6.3.2');
    await req(404,proofUrl,'target');
    const visible=await req(200,detail(moving.id)+'/details','target');
    assert.deepEqual(visible.attempts,[]);
    await req(409,detail(moving.id)+'/release','operator',release(1,'6.4-RC1'));
    await req(200,detail(moving.id)+'/release','operator',release(2,'6.4-RC1'));
    const newAttempt=await begin(req,moving.id,'test-worker','new');
    assert.ok(newAttempt.claim.generation>old.claim.generation);
    assert.deepEqual([old.claim.workspace_execution.scope_version,old.claim.workspace_execution.target_build,
      newAttempt.claim.workspace_execution.scope_version,newAttempt.claim.workspace_execution.target_build],
      [1,'6.3.2',2,'6.4-RC1']);
    const updatedDigest=await proof(req,newAttempt,{build:'6.4-RC1',observation:'new generation'},true);
    assert.equal((await req(200,detail(moving.id)+'/attempts/'+newAttempt.claim.attempt_id+'/evidence/'+updatedDigest,'target')).build,'6.4-RC1');
    await click(page,'刷新');
    await page.getByText('工作空间直挂 · v1',{exact:true}).waitFor();
    await page.screenshot({path:join(root,'转入与历史证据.png')});
    result.checks.transfer={task_id:moving.id,old_generation:old.claim.generation,new_generation:newAttempt.claim.generation,
      fixture_stop_receipt:true,old_digest:oldDigest,old_project_evidence_hidden_from_target:true};

    const finished=await req(201,'/v1/tasks','operator',input('archived-hotfix','完成的独立热修复'));
    const duplicate=await req(200,'/v1/tasks','operator',input('archived-hotfix','完成的独立热修复'));
    assert.equal(duplicate.id,finished.id);
    await req(200,detail(finished.id)+'/release','operator',release(1,'6.3.2'));
    const worker=await begin(req,finished.id,'test-worker','closed-worker');
    await proof(req,worker,{build:'6.3.2',receipt:'observed'},true);
    const review=await req(200,detail(finished.id)+'/reviews','operator',{attempt_id:worker.claim.attempt_id,objective:'独立核对原热修复'});
    await req(200,detail(review.auditor_task_id)+'/release','operator',release(1,'6.3.2'));
    const auditor=await begin(req,review.auditor_task_id,'test-auditor','auditor');
    await proof(req,auditor,{build:'6.3.2',check:'independent reviewer'},true);
    const reviewBase='/v1/workbench/workspace-reviews/'+review.id;
    await req(200,reviewBase+'/decision','auditor',{auditor_attempt_id:auditor.claim.attempt_id,decision:'approve',note:'独立证据支持同构建'});
    await permission(req,'auditor','task.accept',null,'task');
    await req(403,reviewBase+'/acceptance','auditor');
    const acceptor=await pageAt(browser,url,'acceptor',finished.id);
    await click(acceptor,'验收归档');
    await acceptor.getByLabel('验收说明').fill('合成热修复已验收');
    await postFrom(acceptor,reviewBase+'/acceptance','确认归档原报告');
    const archived=await req(200,reviewBase+'/report','operator');
    assert.deepEqual([archived.project_id,archived.target_build_id,archived.business_outcome],[null,'6.3.2','passed']);
    await req(403,reviewBase+'/report','target');
    const base='/v1/workspaces/'+workspace+'/projects/'+iteration;
    await page.getByRole('link',{name:'迭代项目',exact:true}).click();
    await click(page,'建立迭代报告');
    await page.getByLabel('迭代目标构建').fill('6.4-RC1');
    await postFrom(page,base+'/reports','保存迭代报告');
    await click(page,'引用已归档任务');
    await page.getByLabel('原热修复任务编号').fill(String(finished.id));
    await page.getByLabel('原归档审核编号').fill(String(review.id));
    await postFrom(page,base+'/report-references','加入冻结快照');
    const refs=await req(200,base+'/reports/1','operator');
    assert.equal(refs.references.length,1);
    assert.deepEqual([refs.references[0].source_task_id,refs.references[0].source_build,refs.references[0].build_comparison],
      [finished.id,'6.3.2','distinct_build']);
    assert.deepEqual((await req(200,base+'/reports/1','target')).references,[]);
    assert.deepEqual(await req(200,reviewBase+'/report','operator'),archived);
    await page.getByText('不同构建，目标构建需另行验证',{exact:true}).waitFor();
    await page.screenshot({path:join(root,'热修复冻结快照引用.png')});
    result.checks.archived_reference={task_id:finished.id,review_id:review.id,original_project:null,snapshot_digest:refs.references[0].snapshot_digest,
      patch:'6.3.2',iteration_target:'6.4-RC1',restricted_reference_hidden:true};
  } finally { if(browser) await browser.close();await engine.stop(); }
  const db=new DatabaseSync(database,{readOnly:true});
  assert.equal(db.prepare('PRAGMA user_version').get().user_version,39);
  assert.deepEqual(db.prepare('PRAGMA foreign_key_check').all(),[]);
  assert.equal(db.prepare('SELECT project_id FROM tasks WHERE id=?').get(result.checks.transfer.task_id).project_id,null);
  assert.equal(db.prepare('SELECT count(*) AS n FROM workspace_task_baselines WHERE task_id=?').get(result.checks.transfer.task_id).n,2);
  db.close();
}

async function migrate() {
  const origin=join(root,'v31-synthetic.sqlite'),copy=join(root,'v32-migrated.sqlite'),evidenceRoot=join(root,'old-evidence');
  const db=new DatabaseSync(origin);
  const store=await readFile(join(sourceRoot,'store.rs'),'utf8');
  const prior=store.slice(store.indexOf('if version == 0'),store.indexOf('if version < 32'));
  for(const match of prior.matchAll(/include_str!\("([^"]+\.sql)"\)/g)) db.exec(await readFile(join(sourceRoot,match[1]),'utf8'));
  const content=JSON.stringify({build:'legacy-frozen',proof:'original bytes'});
  const digest=sha(content), reference=digest+'.json';
  db.exec("PRAGMA user_version=31; INSERT INTO tasks(id,project_id,source,external_id,objective,created_at,status) VALUES(90,'unmapped-legacy','fixture','old-90','旧库原任务',12,'submitted');");
  db.exec("INSERT INTO human_projects VALUES('unmapped-legacy',12);");
  db.prepare("INSERT INTO human_credentials VALUES(1,'unmapped-legacy','old-actor','leader',?,12,NULL)").run(sha(tokens.legacy));
  db.prepare("INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,evidence,outcome) VALUES(91,90,'old-runner',1,99,'submitted',?,'passed')")
    .run(JSON.stringify([{reference,digest}]));
  db.prepare('INSERT INTO evidence_uploads VALUES(91,?,?,12)').run(digest,Buffer.byteLength(content));
  db.exec(`
    INSERT INTO workspaces(id,organization_id) VALUES('mapped-workspace','synthetic-org');
    INSERT INTO workspace_projects(workspace_id,id,delivery_type) VALUES('mapped-workspace','confirmed-iteration','iteration');
    INSERT INTO workspace_legacy_projects(legacy_project_id,workspace_id,delivery_project_id)
      VALUES('mapped-old','mapped-workspace','confirmed-iteration');
    INSERT INTO tasks(id,project_id,source,external_id,objective,created_at,status,expectation)
      VALUES(95,'mapped-old','fixture','old-mapped','已确认映射的原任务',12,'submitted','旧冻结依据原文');
    INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,outcome)
      VALUES(96,95,'old-runner',1,99,'submitted','passed');
  `);
  db.close();
  await copyFile(origin,copy);
  const file=join(evidenceRoot,'91',reference);
  await mkdir(dirname(file),{recursive:true}); await writeFile(file,content);
  const engine=await boot(copy,evidenceRoot);
  try {
    const {req}=engine;
    assert.equal((await req(200,'/v1/workbench/tasks/90','legacy')).task.task.id,90);
    const raw=await req(200,'/v1/workbench/tasks/90/attempts/91/evidence/'+digest,'legacy');
    assert.equal(sha(JSON.stringify(raw)),digest);
    const migrated=new DatabaseSync(copy,{readOnly:true});
    assert.equal(migrated.prepare('SELECT count(*) AS n FROM task_scopes WHERE task_id=90').get().n,0);
    assert.equal(migrated.prepare('PRAGMA user_version').get().user_version,39);
    assert.deepEqual(migrated.prepare('PRAGMA foreign_key_check').all(),[]);
    assert.deepEqual({...migrated.prepare('SELECT t.project_id,t.expectation,s.delivery_project_id FROM tasks t JOIN task_scopes s ON t.id=s.task_id WHERE t.id=95').get()},
      {project_id:'mapped-old',expectation:'旧冻结依据原文',delivery_project_id:'confirmed-iteration'});
    assert.equal(migrated.prepare('SELECT project_id FROM attempt_delivery_scopes WHERE attempt_id=96').get().project_id,'confirmed-iteration');
    migrated.close();
    result.checks.old_migration={task_id:90,attempt_id:91,digest,from:31,to:39,unmapped_preserved:true,
      mapped_task_id:95,mapped_attempt_id:96,frozen_legacy_expectation_preserved:true,legacy_actor_preserved:true};
  } finally { await engine.stop(); }
}

await fresh();
await migrate();
await writeFile(join(root,'result.json'),JSON.stringify(result,null,2)+'\n');
console.log(JSON.stringify(result));
