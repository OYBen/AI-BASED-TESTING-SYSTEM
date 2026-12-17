use serde::Deserialize;
use serde_json::{Value,json};
use std::{env,fs,io::Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    items: Vec<Document>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    key:String,
    revision:String,
    workspace:String,
    principal:String,
    body:String,
}

pub(super) fn read(reference:&str, workspace:&str, principal:&str)->Value {
    let status=|state:&str|json!({"reference":reference,"read_state":state});
    let Some((name,sha))=reference.strip_prefix("prd:").and_then(|rest|rest.rsplit_once('#')) else {
        return status("unverified");
    };
    let Some((key,revision))=name.split_once('@') else {return status("unverified");};
    if key.is_empty() || revision.is_empty() || sha.len()!=64 || !sha.bytes().all(|c|c.is_ascii_hexdigit()) {
        return status("unverified");
    }
    let Some(path)=env::var_os("COORDINATOR_CASE_PRD_CATALOG") else {return status("unavailable");};
    let Ok(file)=fs::File::open(path) else {return status("unavailable");};
    let mut bytes=Vec::new();
    if file.take(65537).read_to_end(&mut bytes).is_err() || bytes.len()>65536 {
        return status("unavailable");
    }
    let Ok(catalog)=serde_json::from_slice::<Catalog>(&bytes) else {return status("unavailable");};
    let mut matching=catalog.items.iter().filter(|doc| {
        doc.key==key && doc.revision==revision && doc.workspace==workspace && doc.principal==principal
    });
    let Some(document)=matching.next() else {return status("unavailable");};
    if matching.next().is_some() || document.body.is_empty() || document.body.len()>2048
        || crate::evidence::digest(document.body.as_bytes())!=sha
    {
        return status("version_conflict");
    }
    json!({"reference":reference,"read_state":"verified","revision":revision,"sha256":sha,"body":document.body})
}
