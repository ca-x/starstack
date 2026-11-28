use super::*;
use chrono::Utc;
use std::fs::OpenOptions;

pub(super) const REFRESH_KEY: &str = "github_device_refresh";

pub(super) fn device_scope(scope: &str) -> String {
    scope
        .split_ascii_whitespace()
        .filter(|part| *part != "offline_access")
        .chain(std::iter::once("offline_access"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Deserialize)]
pub(super) struct TokenAnswer {
    access_token: Option<String>,
    expires_in: Option<u32>,
    refresh_token: Option<String>,
    pub(super) error: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Refresh {
    token: String,
    client_id: String,
    expires_at: i64,
}

pub(crate) struct DeviceGrant {
    access: String,
    refresh: Option<Refresh>,
}

impl TokenAnswer {
    pub(super) fn grant(self, client_id: &str) -> Result<DeviceGrant> {
        let access = self
            .access_token
            .filter(|token| !token.trim().is_empty())
            .context("GitHub 未返回访问令牌")?;
        let refresh = match self.refresh_token {
            Some(token) => {
                ensure!(!token.is_empty(), "GitHub 返回了空刷新令牌");
                Some(Refresh {
                    token,
                    client_id: client_id.into(),
                    expires_at: Utc::now().timestamp()
                        + i64::from(self.expires_in.context("GitHub 未返回访问令牌有效期")?),
                })
            }
            None => None,
        };
        Ok(DeviceGrant { access, refresh })
    }
}

impl DeviceGrant {
    #[cfg(test)]
    pub(super) fn legacy(access: String) -> Self {
        Self {
            access,
            refresh: None,
        }
    }

    pub(super) fn store(&self, db: &mut Db) -> Result<()> {
        store::set_meta(db, "github_token", &self.access)?;
        if let Some(refresh) = &self.refresh {
            store::set_meta(db, REFRESH_KEY, &serde_json::to_string(refresh)?)
        } else {
            store::delete_meta(db, REFRESH_KEY)
        }
    }
}

fn due(db: &mut Db) -> Result<Option<Refresh>> {
    if github_source(db)? != Some("device") {
        return Ok(None);
    }
    let Some(raw) = store::meta(db, REFRESH_KEY)? else {
        return Ok(None);
    };
    let refresh: Refresh = serde_json::from_str(&raw)?;
    Ok(
        (refresh.expires_at <= Utc::now().timestamp() + 120 || github_status(db)?.rejected)
            .then_some(refresh),
    )
}

pub(super) fn token_at(db: &mut Db, endpoint: &str) -> Result<String> {
    if due(db)?.is_none() {
        return selected_token(db);
    }
    let path = store::data_dir(db)?.join(format!(
        "github-refresh-{}.lock",
        digest(&store::owner(db)?)
    ));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock.lock()?;
    let Some(refresh) = due(db)? else {
        return selected_token(db);
    };
    let response = crate::proxy::builder(db)?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?
        .post(format!("{endpoint}/oauth/access_token"))
        .header("Accept", "application/json")
        .form(&[
            ("client_id", &*refresh.client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", &*refresh.token),
        ])
        .send()
        .context("无法连接 GitHub 刷新令牌，请稍后重试")?;
    let status = response.status();
    if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        bail!("GitHub 刷新令牌暂不可用（{status}），请稍后重试");
    }
    let answer = response
        .json::<TokenAnswer>()
        .context("GitHub 刷新响应无效，请稍后重试")?;
    let invalid = db.immediate_transaction::<_, anyhow::Error, _>(|db| {
        if github_source(db)? != Some("device")
            || store::meta(db, REFRESH_KEY)?.as_deref() != Some(&serde_json::to_string(&refresh)?)
        {
            return Ok(false);
        }
        if matches!(
            answer.error.as_deref(),
            Some("bad_refresh_token" | "invalid_grant")
        ) {
            store::delete_meta(db, REFRESH_KEY)?;
            let access = selected_token(db)?;
            GitHubIdentityProbe {
                fingerprint: digest(access.trim()),
                request: Uuid::new_v4().to_string(),
                rejected: true,
            }
            .save(db)?;
            return Ok(true);
        }
        ensure!(
            status.is_success() && answer.error.is_none(),
            "GitHub 刷新令牌失败（{status}），请检查应用配置后重试"
        );
        let grant = answer.grant(&refresh.client_id)?;
        ensure!(
            grant.refresh.is_some(),
            "GitHub 未返回轮换后的刷新令牌，请重新授权"
        );
        grant.store(db)?;
        store::delete_meta(db, GITHUB_IDENTITY_PROBE)?;
        Ok(false)
    })?;
    ensure!(!invalid, "GitHub 刷新令牌已失效，请重新授权");
    selected_token(db)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::{Reply, Server};
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn authorize(db: &mut Db, expires_in: u32) -> Result<()> {
        let answer: TokenAnswer = serde_json::from_value(
            json!({"access_token":"old-access", "refresh_token":"old-refresh", "expires_in":expires_in}),
        )?;
        save_device_grant(db, &answer.grant("fixture")?, None)
    }

    #[test]
    fn concurrent_readers_rotate_once_after_restart() -> Result<()> {
        assert_eq!(
            device_scope("read:user offline_access repo"),
            "read:user repo offline_access"
        );
        let dir = tempfile::tempdir()?;
        authorize(&mut store::connect_as(dir.path(), "owner")?, 0)?;
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let server = Server::new(move |request| {
            assert_eq!(request.target, "/oauth/access_token");
            assert_eq!(
                String::from_utf8(request.body).unwrap(),
                "client_id=fixture&grant_type=refresh_token&refresh_token=old-refresh"
            );
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            Reply::json(
                json!({"access_token":"new-access","refresh_token":"new-refresh","expires_in":28800}),
            )
        });
        std::thread::scope(|scope| {
            let read = || -> Result<String> {
                token_at(&mut store::connect_as(dir.path(), "owner")?, &server.url)
            };
            let first = scope.spawn(read);
            let second = scope.spawn(read);
            assert_eq!(first.join().unwrap()?, "new-access");
            assert_eq!(second.join().unwrap()?, "new-access");
            anyhow::Ok(())
        })?;
        let mut db = store::connect_as(dir.path(), "owner")?;
        assert_eq!(github_token(&mut db)?, "new-access");
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            serde_json::from_str::<Refresh>(&store::meta(&mut db, REFRESH_KEY)?.unwrap())?.token,
            "new-refresh"
        );
        assert!(store::meta(&mut store::connect_as(dir.path(), "other")?, REFRESH_KEY)?.is_none());
        disconnect_github(&mut db)?;
        assert!(store::meta(&mut db, REFRESH_KEY)?.is_none());
        Ok(())
    }

    #[test]
    fn transient_failure_preserves_pair_and_revocation_requires_reauthorization() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = store::connect_as(dir.path(), "owner")?;
        authorize(&mut db, 0)?;
        let count = AtomicUsize::new(0);
        let server = Server::new(move |_| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                Reply::status(503)
            } else {
                Reply::json(json!({"error":"bad_refresh_token"}))
            }
        });
        assert!(token_at(&mut db, &server.url).is_err());
        assert!(store::meta(&mut db, REFRESH_KEY)?.is_some());
        assert!(!github_status(&mut db)?.rejected);
        assert!(
            token_at(&mut db, &server.url)
                .unwrap_err()
                .to_string()
                .contains("重新授权")
        );
        assert!(store::meta(&mut db, REFRESH_KEY)?.is_none());
        assert!(github_status(&mut db)?.rejected);
        Ok(())
    }

    #[test]
    fn late_refresh_cannot_replace_new_device_authorization() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = store::connect_as(dir.path(), "owner")?;
        authorize(&mut db, 0)?;
        let path = dir.path().to_owned();
        let server = Server::new(move |_| {
            save_github_token(
                &mut store::connect_as(&path, "owner").unwrap(),
                "replacement",
                None,
            )
            .unwrap();
            Reply::json(
                json!({"access_token":"stale","refresh_token":"stale-refresh","expires_in":28800}),
            )
        });
        assert_eq!(token_at(&mut db, &server.url)?, "replacement");
        assert!(store::meta(&mut db, REFRESH_KEY)?.is_none());
        Ok(())
    }
}
