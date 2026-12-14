//! Honor server cooldowns instead of retrying rate-limited metadata requests.
use anyhow::Result;
use reqwest::{StatusCode, header::HeaderMap};
use std::{
    collections::HashMap,
    fmt,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Debug)]
pub struct RateLimited {
    pub host: String,
    pub retry_at: u64,
}
impl fmt::Display for RateLimited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let provider = if self.host == "api.github.com" {
            "GitHub"
        } else {
            self.host.as_str()
        };
        let time = i64::try_from(self.retry_at)
            .ok()
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| "the server cooldown ends".into());
        write!(
            f,
            "{provider} rate limit reached. Update requests are paused; try again after {time}. Your AppImage has not been changed."
        )
    }
}
impl std::error::Error for RateLimited {}

#[derive(Clone, Copy)]
struct Cooldown {
    until: u64,
    backoff: u64,
}
fn cooldowns() -> &'static Mutex<HashMap<String, Cooldown>> {
    static VALUE: OnceLock<Mutex<HashMap<String, Cooldown>>> = OnceLock::new();
    VALUE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub fn defer(host: &str, until: u64) {
    if until <= crate::updater::now() {
        return;
    }
    let mut map = cooldowns().lock().unwrap_or_else(|p| p.into_inner());
    let entry = map
        .entry(host.into())
        .or_insert(Cooldown { until, backoff: 60 });
    entry.until = entry.until.max(until);
}
pub fn retry_at(host: &str) -> Option<u64> {
    cooldowns()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .map(|c| c.until)
        .filter(|t| *t > crate::updater::now())
}
pub fn ensure_ready(host: &str) -> Result<()> {
    if let Some(cooldown) = cooldowns()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(host)
        .copied()
        && cooldown.until > crate::updater::now()
    {
        return Err(RateLimited {
            host: host.into(),
            retry_at: cooldown.until,
        }
        .into());
    }
    Ok(())
}
pub fn response_error(
    host: &str,
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> Option<RateLimited> {
    let mut map = cooldowns().lock().unwrap_or_else(|p| p.into_inner());
    let previous = map.get(host).map(|c| c.backoff).unwrap_or(0);
    let (until, backoff) = retry_deadline(status, headers, body, crate::updater::now(), previous)?;
    let until = map.get(host).map(|c| c.until.max(until)).unwrap_or(until);
    map.insert(host.into(), Cooldown { until, backoff });
    Some(RateLimited {
        host: host.into(),
        retry_at: until,
    })
}
fn retry_deadline(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    now: u64,
    previous: u64,
) -> Option<(u64, u64)> {
    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok());
    let retry = headers.get("retry-after").and_then(|v| v.to_str().ok());
    let message = String::from_utf8_lossy(body).to_ascii_lowercase();
    let limited = status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (remaining == Some("0") || retry.is_some() || message.contains("rate limit")));
    if !limited {
        return None;
    }
    let retry_at = retry.and_then(|s| {
        s.parse::<u64>()
            .ok()
            .map(|n| now.saturating_add(n))
            .or_else(|| {
                chrono::DateTime::parse_from_rfc2822(s)
                    .ok()
                    .and_then(|d| d.timestamp().try_into().ok())
            })
    });
    let reset = if remaining == Some("0") {
        headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    } else {
        None
    };
    let backoff = previous.saturating_mul(2).clamp(60, 3600);
    let deadline = retry_at
        .into_iter()
        .chain(reset)
        .filter(|t| *t > now)
        .max()
        .unwrap_or_else(|| now.saturating_add(backoff));
    Some((deadline, backoff))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn honors_github_reset_and_retry_after() {
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-remaining", "0".parse().unwrap());
        h.insert("x-ratelimit-reset", "2000".parse().unwrap());
        assert_eq!(
            retry_deadline(StatusCode::FORBIDDEN, &h, b"", 1000, 0)
                .unwrap()
                .0,
            2000
        );
        h.insert("retry-after", "1500".parse().unwrap());
        assert_eq!(
            retry_deadline(StatusCode::FORBIDDEN, &h, b"", 1000, 0)
                .unwrap()
                .0,
            2500
        );
    }
    #[test]
    fn backs_off_on_secondary_limits_without_treating_all_403s_as_limits() {
        let h = HeaderMap::new();
        assert_eq!(
            retry_deadline(StatusCode::FORBIDDEN, &h, b"secondary rate limit", 1000, 0),
            Some((1060, 60))
        );
        assert_eq!(
            retry_deadline(StatusCode::TOO_MANY_REQUESTS, &h, b"", 1000, 60),
            Some((1120, 120))
        );
        assert!(retry_deadline(StatusCode::FORBIDDEN, &h, b"Access denied", 1000, 0).is_none());
    }
    #[test]
    fn shares_cooldowns_between_requests_to_the_same_host() {
        let host = "appvault-rate-limit-test.invalid";
        let error =
            response_error(host, StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), b"").unwrap();
        let blocked = ensure_ready(host).unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<RateLimited>().unwrap().retry_at,
            error.retry_at
        );
        assert!(ensure_ready("different-appvault-test.invalid").is_ok());
        cooldowns().lock().unwrap().remove(host);
    }
}
