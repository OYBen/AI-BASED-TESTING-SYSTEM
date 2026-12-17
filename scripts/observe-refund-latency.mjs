import { get } from 'node:http';
import { performance } from 'node:perf_hooks';

// Run only in the registered Inspector's job. No redirects, proxy, task URL,
// script arguments for load level, or unbounded response collection.
const [origin,scenario,...extra]=process.argv.slice(2);
const target=new URL(origin);
if (extra.length || scenario!=='normal' || origin!=='http://127.0.0.1:'+target.port+'/' ||
    Number(target.port)<1024 || (+target.port>=8791 && +target.port<=8796)) {
  throw Error('invalid isolated fixture');
}
function sample(){
  return new Promise(resolve=>{
    const start=performance.now();
    const req=get({hostname:'127.0.0.1',port:Number(target.port),path:'/refunds/normal',
      agent:false,signal:AbortSignal.timeout(750)},res=>{
      let size=0;
      const chunks=[];
      res.on('error',()=>resolve(null));
      res.on('data',part=>{
        size+=part.length;
        if(size>16384) res.destroy(Error('too large'));
        else chunks.push(part);
      });
      res.on('end',()=>{
        const us=Math.round((performance.now()-start)*1000);
        if (res.statusCode!==200 || !res.complete) return resolve(null);
        try {
          const {build_id,order_id,refund_id,receipt}=JSON.parse(Buffer.concat(chunks));
          if (![build_id,order_id,refund_id].every(x=>typeof x==='string' && /^[A-Za-z0-9._-]{1,96}$/.test(x)) ||
              !receipt || receipt.status!=='settled') return resolve(null);
          resolve({build_id,order_id,refund_id,us});
        } catch {resolve(null)}
      });
    });
    req.on('error',()=>resolve(null));
  });
}
const stages=[];
for (const concurrency of [1,2,4]){
  const samples=[];
  for(let batch=0;batch<3;batch++){
    samples.push(...await Promise.all(Array.from({length:concurrency},sample)));
  }
  stages.push({concurrency,samples});
}
console.log(JSON.stringify(stages));
