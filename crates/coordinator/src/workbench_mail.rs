use std::{env, net::IpAddr, time::Duration};

use crate::store::workbench_accounts::EmailLink;

#[derive(Clone)]
pub(crate) struct MailRelay {
    url: reqwest::Url,
    key: String,
    client: reqwest::Client,
}

impl MailRelay {
    pub(crate) fn from_env() -> Result<Option<Self>, &'static str> {
        let Ok(value) = env::var("COORDINATOR_WORKBENCH_MAIL_RELAY") else {
            return Ok(None);
        };
        let url = reqwest::Url::parse(&value).map_err(|_| "invalid workbench mail relay URL")?;
        let loopback = url.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if url.scheme() != "http"
            || !loopback
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.query().is_some()
        {
            return Err("workbench mail relay must use a local HTTP URL");
        }
        let key = env::var("COORDINATOR_WORKBENCH_MAIL_RELAY_TOKEN")
            .ok()
            .filter(|value| value.len() >= 32)
            .ok_or("workbench mail relay requires a separate token")?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "workbench mail client initialization failed")?;
        Ok(Some(Self { url, key, client }))
    }

    pub(crate) async fn deliver(&self, origin: &str, purpose: &str, link: &EmailLink) -> bool {
        let url = format!("{origin}/workbench#{purpose}={}", link.token);
        let (subject, text) = if purpose == "verify-email" {
            (
                "验证测试协作台邮箱",
                "打开以下链接并确认绑定。链接 15 分钟内有效。",
            )
        } else {
            (
                "重置测试协作台密码",
                "打开以下链接设置新密码。链接 15 分钟内有效。",
            )
        };
        self.client
            .post(self.url.clone())
            .bearer_auth(&self.key)
            .json(&serde_json::json!({
                "to":link.email,"subject":subject,"text":format!("{text}\n{url}")
            }))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }
}
