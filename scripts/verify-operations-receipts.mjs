import assert from "node:assert/strict";
import {randomUUID} from "node:crypto";

// fixture must describe a fresh synthetic running attempt with a frozen workspace,
// node, generation, and the three exact-object operational duty sources configured.
export async function verifyOperationsReceipts({
    base, workspace, fixture, inspectorToken, intakeToken, observerCookie, blockedObserverCookie,
    issuerId, issuerCookie, approverCookie, granteeCookie, granteeMembership, expiresAt,
}) {
    const origin = new URL(base);
    if (origin.protocol !== "http:" || origin.hostname !== "127.0.0.1" || !origin.port
        || origin.port === "8791" || origin.pathname !== "/" || origin.search || origin.hash
        || origin.username || origin.password) {
        throw new Error("operations verification requires an isolated loopback coordinator");
    }
    const {task,attempt,runnerId,runnerWorkspace,unknownDelivery} = fixture;
    const inspectorId = "ui-r2-receipts-" + task;
    const taskPath = "/v1/workbench/workspace-tasks/" + task;
    const opsPath = "/v1/workbench/records/operations";
    const dutyPath = taskPath + "/business-duties";
    const controlPath = taskPath + "/control";
    const commandsPath = "/v1/inspector/nodes/" + inspectorId + "/commands";
    const query = (params={}) => opsPath + "?" + new URLSearchParams({workspace_id:workspace,task_id:task,...params});

    async function request(url, {cookie,token,body,status}) {
        const response = await fetch(new URL(url,origin),{
            method:body===undefined?"GET":"POST",
            headers:{"X-Workbench-Request":"1",Origin:origin.origin,
                ...(body===undefined?{}:{"Content-Type":"application/json"}),
                ...(cookie?{Cookie:cookie}:{}),...(token?{Authorization:"Bearer "+token}:{})},
            body:body===undefined?undefined:JSON.stringify(body),
            redirect:"error",signal:AbortSignal.timeout(5000),
        });
        const raw = await response.text();
        if (status !== undefined) {
            assert.equal(response.status,status,url+": "+raw.slice(0,180));
        }
        return {status:response.status,value:raw?JSON.parse(raw):null};
    }
    const commandOptions = {token:inspectorToken,status:200};
    const records = async () => (await request(query(),{cookie:observerCookie,status:200})).value.records;
    const byKey = async record => (await request(query({record}),{cookie:observerCookie,status:200})).value;
    const decide = async (kind,version,details) => (await request(controlPath,{cookie:granteeCookie,status:200,
        body:{request_key:randomUUID(),expected_version:version,attempt_id:attempt,generation:1,
            action:{kind,...details}}})).value;
    const sign = async kind => {
        const draft = (await request(dutyPath,{cookie:issuerCookie,status:200,body:{
            operation:"register",selector:{action:"control",control_action:kind},issuer_id:issuerId,
            grantee_membership_id:granteeMembership,expires_at:expiresAt,request_key:randomUUID(),reason:"运行监督合成取证",
        }})).value;
        const input = {appointment_id:draft.appointment_id,reason:"监督隔离授权"};
        await request(dutyPath,{cookie:approverCookie,status:200,body:{...input,operation:"approve"}});
        await request(dutyPath,{cookie:issuerCookie,status:200,body:{...input,operation:"issue"}});
    };
    const seconds = () => Math.floor(Date.now()/1000);
    const identity = (sequence,observed_at) => ({
        inspector_id:inspectorId,attempt_id:attempt,sequence,observed_at,
        runner_id:runnerId,generation:1,role_id:"test-worker",workspace_id:runnerWorkspace,
    });

    await request("/v1/inspector/nodes",{token:inspectorToken,status:201,
        body:{inspector_id:inspectorId,runner_id:runnerId}});
    const observationAt = seconds() - 1;
    await request("/v1/inspector/observations",{token:inspectorToken,status:204,
        body:{...identity(1,observationAt),kind:"progress",detail:"当前已采纳一次合成观测"}});
    const observation = await byKey("inspector:"+inspectorId+":1");
    assert.equal(observation.observed_at,observationAt);
    assert.ok(observation.recorded_at > observation.observed_at);
    assert.equal(observation.last_valid_observed_at,observationAt);
    assert.equal(observation.node_id,runnerId);

    await sign("pause");
    const pause = await decide("pause",0,{reason:"验证停跑回执读取"});
    assert.equal(pause.state,"stop_pending");
    const command = (await request(commandsPath,commandOptions)).value.find(item=>item.attempt_id===attempt);
    assert.ok(command);
    const commandKey = "stop-command:"+command.id;
    const requested = await byKey(commandKey);
    assert.equal(requested.control.phase,"requested");
    assert.equal(requested.control.node_received_at,null);
    assert.equal(requested.control.applied,false);
    assert.equal(requested.last_valid_observed_at,observationAt);
    const receiptPath = "/v1/inspector/commands/"+command.id+"/receipt";
    const receipt = (sequence,exitObserved,extra={}) => ({
        ...identity(sequence,seconds()),exit_observed:exitObserved,
        observation:"来自合成 Inspector 的运行控制回执",...extra,
    });
    await request(receiptPath,{token:inspectorToken,status:204,body:receipt(2,false,{receipt_state:"node_received"})});
    assert.equal((await byKey(commandKey)).control.phase,"node_received");
    await request(receiptPath,{token:inspectorToken,status:204,body:receipt(3,false,{receipt_state:"exit_timeout"})});
    await request(receiptPath,{token:inspectorToken,status:204,body:receipt(4,false,{receipt_state:"node_rejected"})});
    for (const [sequence,outcome] of [[3,"timeout"],[4,"rejected"]]) {
        const evidence = await byKey("inspector:"+inspectorId+":"+sequence);
        assert.equal(evidence.control.outcome,outcome);
        assert.equal(evidence.control.applied,false);
        assert.equal(evidence.last_valid_observed_at,observationAt);
    }
    await request(receiptPath,{token:inspectorToken,status:409,body:receipt(5,true,{generation:2})});
    await request("/v1/inspector/commands/"+(command.id+1000000)+"/receipt",{
        token:inspectorToken,status:404,body:receipt(5,true),
    });
    const mismatched = (await records()).find(row=>row.kind==="receipt_exception"&&row.status==="wrong_generation");
    assert.ok(mismatched);
    assert.equal(mismatched.generation,1);
    assert.equal(mismatched.control.reported_generation,2);
    assert.equal(mismatched.control.applied,false);
    const unknown = (await records()).find(row=>row.kind==="receipt_exception"&&row.status==="unknown");
    assert.ok(unknown);
    assert.equal(unknown.control.requested_at,null);
    const stillPending = await byKey(commandKey);
    assert.equal(stillPending.status,"stop_pending");
    assert.equal(stillPending.control.exit_confirmed_at,null);
    assert.equal(stillPending.last_valid_observed_at,observationAt);

    await sign("take_over");
    const takeover = await decide("take_over",1,{reason:"验证接管等待真实退出"});
    assert.equal(takeover.state,"stop_pending");
    assert.equal((await byKey("control:"+task+":2")).control.applied,false);
    await request(receiptPath,{token:inspectorToken,status:204,body:receipt(5,true)});
    const exit = await byKey(commandKey);
    assert.equal(exit.status,"stopped");
    assert.equal(exit.control.phase,"exit_confirmed");
    assert.equal(exit.control.applied,true);
    assert.ok(exit.control.exit_confirmed_at);
    assert.ok(exit.last_valid_observed_at > observationAt);
    await request(receiptPath,{token:inspectorToken,status:409,body:receipt(6,true)});
    assert.ok((await records()).some(row=>row.kind==="receipt_exception"&&row.status==="late"&&!row.control.applied));
    assert.equal((await byKey("control:"+task+":2")).control.phase,"takeover_committed");
    assert.equal((await byKey("control:"+task+":1")).control.outcome,"superseded");

    if (unknownDelivery != null) {
        await request("/v1/deliveries/"+unknownDelivery+"/reconcile",{token:intakeToken,status:200,
            body:{channel:"dingtalk",generation:1,state:"failed",detail:"合成接收端确认无落地"}});
    }
    await sign("hand_back");
    const handback = await decide("hand_back",2,{
        reconciliation_reference:"隔离合成对账完成",
        recovery:{kind:"restart_from_frozen_manifest",checkpoint_digest:takeover.attempt.checkpoint_digest},
    });
    assert.equal(handback.task_status,"ready");
    const confirmedHandback = await byKey("control:"+task+":3");
    assert.equal(confirmedHandback.control.phase,"handback_committed");
    assert.equal(confirmedHandback.control.applied,true);
    assert.equal(confirmedHandback.task_id,task);
    if (blockedObserverCookie) {
        const denied = await request(query({record:commandKey}),{cookie:blockedObserverCookie});
        assert.ok([403,404].includes(denied.status));
    }
    return {
        task,attempt,externalCalls:0,recordedAndObservedTimesDistinct:true,receivedDifferentFromCommandFetch:true,
        nodeTimeoutAndRejectionRetained:true,wrongGenerationAndUnknownDidNotFlip:true,lateKeptWithoutApplying:true,
        validExitConfirmed:true,takeoverAndHandbackContextsRead:true,blockedReaderChecked:Boolean(blockedObserverCookie),
    };
}
