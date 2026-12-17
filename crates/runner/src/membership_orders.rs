use crate::{Result,coordinator::Claim};
use serde_json::{Value,json};
use std::{env,io::Read,time::Duration};

pub fn matches(c:&Claim)->bool{
    serde_json::from_str::<Value>(&c.expectation).is_ok_and(|v|v["kind"]=="membership-orders-local-v1")
}
pub struct Probe {spec:Value,port:u16}
impl Probe {
    pub fn prepare(c:&Claim)->Result<Self>{
        let spec:Value=serde_json::from_str(&c.expectation)?;
        let port=env::var("SPECUS_ORDER_SAMPLE_PORT")?.parse::<u16>()?;
        if !cfg!(windows) || env::var("SPECUS_ENROLLED_WORKER").as_deref()!=Ok("1")
            || !matches(c) || !c.manifest.assets.is_empty() || c.defect_context.is_some() ||
            c.seal_context.is_some() || c.impact_context.is_some() || c.repeat_context.is_some()
            || c.workspace_execution.as_ref().is_none_or(|e|spec["target_build"]!=e.target_build)
            || !spec["plan_digest"].as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit()))
            || port<1024 || (8791..=8796).contains(&port)
        {return Err("local order contract rejected".into())}
        Ok(Self{spec,port})
    }
    pub fn run(self,renew:&mut impl FnMut()->Result<i64>)->(&'static str,Value){
        let mut rows=Vec::new();
        let result=(||->Result<bool>{
            let client=reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(3)).build()?;
            let mut passed=true;
            let mut steps = vec![
                ("bound","all",vec![1,2,3],3475),
                ("bound","presale",vec![1,3],2225),
                ("bound","regular",vec![2],1250),
                ("unbound","all",vec![],0),
                ("unselected","all",vec![],0)
            ];
            if let Some(order)=self.spec.get("checks"){
                let list=order.as_array().ok_or("invalid check order")?;
                if list.len()!=steps.len() || steps.iter().any(|(shop,mode,_,_)|!list.contains(&json!(format!("{shop}/{mode}")))){return Err("incomplete check order".into())}
                steps.sort_by_key(|(shop,mode,_,_)|list.iter().position(|x|x==&format!("{shop}/{mode}")));
            }
            for (shop,mode,ids,cents) in steps {
                renew()?;
                let resp=client.get(format!("http://127.0.0.1:{}/membership/{shop}/{mode}",self.port)).send()?;
                if resp.status()!=200{return Err("sample unavailable".into())}
                let mut buf=Vec::new();
                resp.take(4097).read_to_end(&mut buf)?;
                if buf.len()>4096{return Err("oversize sample".into())}
                let actual:Value=serde_json::from_slice(&buf)?;
                if actual["fixture"]!="membership-orders-local-v1" || actual["target_build"]!=self.spec["target_build"]{return Err("wrong sample".into())}
                let expected=json!({"ids":ids,"count":ids.len(),"amount_cents":cents});
                let ok=actual["result"]==expected;
                passed &= ok;
                rows.push(json!({"observed_build":actual["target_build"],"shop":shop,"mode":mode,"expected":expected,"actual":actual["result"],"passed":ok}));
            }
            Ok(passed)
        })();
        let outcome=match result {Ok(true)=>"passed",Ok(false)=>"failed",Err(_)=>"inconclusive"};
        (outcome,json!({"environment":"synthetic-local","profile":self.spec,"checks":rows}))
    }
}
