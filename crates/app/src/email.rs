use lettre::{
    message::Mailbox,
    transport::smtp::authentication::Credentials,
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub from: String,
    pub to: String,
    pub alerts_enabled: bool,
}

impl SmtpConfig {
    pub fn has_transport(&self) -> bool {
        !self.host.trim().is_empty()
            && !self.user.trim().is_empty()
            && !self.password.is_empty()
            && !self.to.trim().is_empty()
    }

    pub fn is_configured(&self) -> bool {
        self.alerts_enabled && self.has_transport()
    }

    pub fn effective_from(&self) -> &str {
        let f = self.from.trim();
        if f.is_empty() {
            self.user.trim()
        } else {
            f
        }
    }
}

pub fn build(from: &str, to: &str, subject: &str, body: &str) -> Result<Message, String> {
    let from_box: Mailbox = from
        .trim()
        .parse()
        .map_err(|e| format!("invalid From address: {e}"))?;
    let to_box: Mailbox = to
        .trim()
        .parse()
        .map_err(|e| format!("invalid To address: {e}"))?;
    Message::builder()
        .from(from_box)
        .to(to_box)
        .subject(subject)
        .body(body.to_string())
        .map_err(|e| format!("building email failed: {e}"))
}

pub async fn send(cfg: &SmtpConfig, subject: &str, body: &str) -> Result<(), String> {
    if !cfg.has_transport() {
        return Err("email is not set up".to_string());
    }
    let msg = build(cfg.effective_from(), &cfg.to, subject, body)?;
    let creds = Credentials::new(cfg.user.trim().to_string(), cfg.password.clone());
    let transport = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(cfg.host.trim())
        .map_err(|e| format!("SMTP setup failed: {e}"))?
        .port(cfg.port)
        .credentials(creds)
        .timeout(Some(Duration::from_secs(20)))
        .build();
    transport
        .send(msg)
        .await
        .map_err(|e| format!("SMTP send failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_plain_text_message() {
        let msg = build(
            "sender@example.com",
            "dest@example.com",
            "Smart Clock test email",
            "Hello from Smart Clock",
        );
        assert!(msg.is_ok());
    }

    #[test]
    fn rejects_bad_address() {
        let err = build("not-an-address", "dest@example.com", "subj", "body");
        assert!(err.is_err());
        let err2 = build("sender@example.com", "bad", "subj", "body");
        assert!(err2.is_err());
    }

    #[tokio::test]
    async fn refuses_when_not_set_up() {
        let cfg = SmtpConfig::default();
        let res = send(&cfg, "subj", "body").await;
        assert!(res.is_err());
    }
}
