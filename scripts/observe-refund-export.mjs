import { get } from 'node:http';
import { createHash } from 'node:crypto';

const [origin,scenario,...extra]=process.argv.slice(2);
const port=Number(new URL(origin).port);
if (extra.length || scenario!=='normal' || origin!=='http://127.0.0.1:'+port+'/' ||
    port<1024 || (port>=8791 && port<=8796)) throw Error('invalid isolated fixture');

// A fixed synthetic account name is used only on the local fixture. No actual
// account or channel data is supplied. http.get never follows a redirect.
function read(actor) {
  return new Promise(resolve=>{
    const invalid=()=>resolve({actor,status:0,matched:false});
    const request=get({hostname:'127.0.0.1',port,path:'/orders/O-241/refunds/export',
        agent:false,headers:{'X-Fixture-Actor':actor},signal:AbortSignal.timeout(1200)},res=>{
      const status=res.statusCode;
      if (status>=300 && status<400) {
        resolve({actor,status,matched:false});
        res.destroy();
        return;
      }
      let count=0;
      const chunks=[];
      res.on('error',invalid);
      res.on('data',part=>{
        count+=part.length;
        if (count>8192) res.destroy(Error('oversized fixture response'));
        else chunks.push(part);
      });
      res.on('end',()=>{
        if (!res.complete) return invalid();
        const body=Buffer.concat(chunks);
        const expected=actor==='fixture-exporter'
          ? [200,'text/csv','order_id,refund_id,amount_minor,currency\nO-241,RF-O-241,1999,CNY\n']
          : [403,'application/json','{"error":"forbidden"}'];
        const matched=status===expected[0] && res.headers['content-type']===expected[1] &&
          res.headers['x-fixture-build']==='O-241' && body.equals(Buffer.from(expected[2]));
        const result={actor,status,matched};
        if (matched) result.body_sha256=createHash('sha256').update(body).digest('hex');
        resolve(result);
      });
    });
    request.on('error',invalid);
  });
}
console.log(JSON.stringify({allowed:await read('fixture-exporter'),denied:await read('fixture-reader')}));
