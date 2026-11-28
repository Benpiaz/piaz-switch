//! Sending: a batch of events to `POST {url}/v1/events`, and a request to
//! delete what the server holds to `POST {url}/v1/delete`. No cookie, no
//! account, no login goes with either.

use std::time::Duration;

/// What became of a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// The server took it.
    Accepted,
    /// The server refused the batch itself (400, 413…): sending it again
    /// can't help, so it is dropped.
    Rejected(u16),
    /// The server deleted this install's data on request (410): the ID is
    /// replaced and nothing waiting is sent.
    Forgotten,
    /// No answer, or one that says try later: kept, and tried again later.
    Failed(String),
}

/// The seam between sending and the network, so the rest is testable.
pub trait Transport {
    fn post(&self, url: &str, body: &str) -> Delivery;
}

/// Over the network.
pub struct Http {
    agent: ureq::Agent,
    user_agent: String,
}

impl Http {
    pub fn new(app_version: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            user_agent: format!("PiazSwitch/{app_version}"),
        }
    }
}

/// What an answer's status means for the batch.
pub fn delivery_of(status: u16) -> Delivery {
    match status {
        200..=299 => Delivery::Accepted,
        410 => Delivery::Forgotten,
        400 | 401 | 403 | 404 | 413 | 422 => Delivery::Rejected(status),
        status => Delivery::Failed(format!("http{status}")),
    }
}

impl Transport for Http {
    fn post(&self, url: &str, body: &str) -> Delivery {
        match self
            .agent
            .post(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", &self.user_agent)
            .send(body)
        {
            Ok(response) => delivery_of(response.status().as_u16()),
            Err(_) => Delivery::Failed("network".into()),
        }
    }
}

/// How long to wait after `failures` sends failed in a row: 30 seconds,
/// doubling up to an hour, give or take a fifth so many installs don't all
/// come back at once. `random` is in `[0, 1)`.
pub fn backoff(failures: u32, random: f64) -> i64 {
    let base = 30f64 * 2f64.powi(failures.saturating_sub(1).min(16) as i32);
    let ceiling = base.min(3600.0);
    (ceiling * (0.8 + 0.4 * random)).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_say_whether_to_keep_drop_or_forget_a_batch() {
        assert_eq!(delivery_of(200), Delivery::Accepted);
        assert_eq!(delivery_of(400), Delivery::Rejected(400));
        assert_eq!(delivery_of(413), Delivery::Rejected(413));
        assert_eq!(delivery_of(410), Delivery::Forgotten);
        assert_eq!(delivery_of(429), Delivery::Failed("http429".into()));
        assert_eq!(delivery_of(503), Delivery::Failed("http503".into()));
    }

    #[test]
    fn waits_double_up_to_an_hour_with_some_jitter() {
        assert_eq!(backoff(1, 0.5), 30);
        assert_eq!(backoff(2, 0.5), 60);
        assert_eq!(backoff(20, 0.5), 3600);
        assert!(backoff(1, 0.0) >= 24 && backoff(1, 0.999) <= 36);
    }
}
