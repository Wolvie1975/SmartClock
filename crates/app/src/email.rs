//! Plain-text email over SMTP with STARTTLS, for Leaf charging alerts
//! (docs/LEAF-CHARGING-AGENT.md §9). Ported from tvdash.

use std::time::Duration;

use lettre::{
    message::header::ContentType, transport::smtp::authentication::Credentials, AsyncSmtpTransport,
    AsyncTransport, Message, Tokio1Executor,
};

const TIMEOUT: Duration = Duration::from_secs(20);

pub const DEFAULT_HOST: &str = "smtp.gmail.com";
pub const DEFAULT_PORT: u16 = 587;

pub const TEST_SUBJECT: &str = "Smart Clock test email";
pub const TEST_BODY: &str = "This is a test from Smart Clock. Leaf charging alerts \
(5 minutes left, charge done) will arrive like this.\n\n— Smart Clock";

#[derive(Debug, Clone, PartialEq)]
pub struct EmailConfig {
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    /// App password, kept in the system keyring, never in SQLite.
    pub password: String,
    /// Sender address; empty means `username`.
    pub from: String,
    pub to: String,
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            smtp_host: DEFAULT_HOST.into(),
            smtp_port: DEFAULT_PORT,
            username: String::new(),
            password: String::new(),
            from: String::new(),
            to: String::new(),
        }
    }
}

impl EmailConfig {
    /// Enough to send: host, login and recipient.
    pub fn is_configured(&self) -> bool {
        !self.smtp_host.trim().is_empty()
            && !self.username.trim().is_empty()
            && !self.password.is_empty()
            && !self.to.trim().is_empty()
    }

    /// `from`, or `username` when `from` is empty.
    pub fn sender(&self) -> &str {
        let from = self.from.trim();
        if from.is_empty() {
            self.username.trim()
        } else {
            from
        }
    }
}

/// Builds the message without sending it, so it can be tested offline.
pub fn build(cfg: &EmailConfig, subject: &str, body: &str) -> Result<Message, String> {
    let from = cfg
        .sender()
        .parse()
        .map_err(|e| format!("bad from address: {e}"))?;
    let to = cfg
        .to
        .trim()
        .parse()
        .map_err(|e| format!("bad to address: {e}"))?;
    Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_owned())
        .map_err(|e| format!("couldn't build email: {e}"))
}

/// Sends one email. Errors come back as a short message for a notice or log.
pub async fn send(cfg: &EmailConfig, subject: &str, body: &str) -> Result<(), String> {
    if !cfg.is_configured() {
        return Err("email isn't set up".into());
    }
    let msg = build(cfg, subject, body)?;
    let mailer = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(cfg.smtp_host.trim())
        .map_err(|e| format!("SMTP setup failed: {e}"))?
        .port(cfg.smtp_port)
        .credentials(Credentials::new(
            cfg.username.trim().to_owned(),
            cfg.password.clone(),
        ))
        .timeout(Some(TIMEOUT))
        .build();
    mailer
        .send(msg)
        .await
        .map(|_| ())
        .map_err(|e| format!("SMTP send failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> EmailConfig {
        EmailConfig {
            username: "sender@example.com".into(),
            password: "app-password".into(),
            to: "me@example.org".into(),
            ..EmailConfig::default()
        }
    }

    #[test]
    fn builds_plain_text_message() {
        let msg = build(&cfg(), "Leaf: 5 m left", "Body").unwrap();
        let raw = String::from_utf8(msg.formatted()).unwrap();
        assert!(raw.contains("From: sender@example.com"));
        assert!(raw.contains("To: me@example.org"));
        assert!(raw.contains("Subject: Leaf: 5 m left"));
        assert!(raw.contains("Content-Type: text/plain"));
        assert!(raw.contains("Body"));
    }

    #[test]
    fn from_overrides_username() {
        let mut c = cfg();
        c.from = " clock@example.com ".into();
        assert_eq!(c.sender(), "clock@example.com");
    }

    #[test]
    fn rejects_bad_address() {
        let mut c = cfg();
        c.to = "not an address".into();
        assert!(build(&c, "s", "b").is_err());
    }

    #[test]
    fn configured_needs_host_login_and_recipient() {
        assert!(cfg().is_configured());
        assert!(!EmailConfig::default().is_configured());
        let mut c = cfg();
        c.password.clear();
        assert!(!c.is_configured());
    }

    #[tokio::test]
    async fn send_refuses_when_not_configured() {
        let err = send(&EmailConfig::default(), "s", "b").await.unwrap_err();
        assert_eq!(err, "email isn't set up");
    }
}
