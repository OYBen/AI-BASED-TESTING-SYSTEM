use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use std::{fs,path::Path};
fn sha(data:&[u8])->String{format!("{:x}",Sha256::digest(data))}
pub(crate) fn load(s:&Value,space:&str,project:Option<&str>,key:&str,dir:&Path,host:&str,generation:i64)->Value{
    let (role,kind,package,name)=if project.is_none(){
        ("master","master-host","master-intake-evidence","dingtalk-evidence")
    }else{("test-leader","runner","leader-planning-evidence","tapd-test-basis")};
    let read=||->Option<Value>{
        let mut v=s.clone();
        let id=v.as_object_mut()?.remove("manifest_id")?;
        let path=format!("skills/{name}/SKILL.md");
        if id!=sha(v.to_string().as_bytes()) || s["workspace_id"]!=space || s["project_id"]!=json!(project)
            || s["work_key"]!=key || s["role_id"]!=role || s["host_kind"]!=kind || s["package_id"]!=package
            || s["entry_id"]!=name || s["relative_path"]!=path || generation<1 || host.is_empty(){return None}
        let bytes=s["content"].as_str()?.as_bytes();
        if bytes.len()>32768 || sha(bytes)!=s["content_sha256"]{return None}
        let dest=dir.join(".agents").join(&path);
        fs::create_dir_all(dest.parent()?).ok()?;
        if s.get("protocol").is_some() && s["protocol"]!="specus-dialog-v1"{return None}
        let staging=tempfile::NamedTempFile::new_in(dest.parent()?).ok()?;
        fs::write(staging.path(),bytes).ok()?;
        if sha(&fs::read(staging.path()).ok()?)!=s["content_sha256"] {return None}
        staging.persist_noclobber(&dest).ok()?;
        let body=fs::read_to_string(dest).ok()?;
        if sha(body.as_bytes())!=s["content_sha256"]{return None}
        let mut result=s.clone();
        result["content"]=json!(body);
        result["host_id"]=json!(host);
        result["generation"]=json!(generation);
        result["state"]=json!("read");
        Some(result)
    };
    read().unwrap_or_else(||json!({"state":"unavailable"}))
}
