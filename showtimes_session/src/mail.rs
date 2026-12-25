//! Sending emails

use std::sync::Arc;

use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, header::ContentType},
};
use showtimes_shared::config::Email;

/// The error when the configuration for emails is wrong
pub type MailError = Box<dyn std::error::Error + Send + Sync>;

/// Check an email address, and remove the spaces around it
pub fn parse_address(email: &str) -> Option<String> {
    let address: Address = email.trim().parse().ok()?;
    Some(address.to_string())
}

/// Sends emails with the SMTP server from the configuration
#[derive(Clone)]
pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    ui_url: Arc<str>,
}

impl Mailer {
    /// Create a new mailer, this does not connect yet
    pub fn new(config: &Email, ui_url: &str) -> Result<Self, MailError> {
        Ok(Self {
            transport: AsyncSmtpTransport::<Tokio1Executor>::from_url(&config.smtp_url)?.build(),
            from: config.from.parse()?,
            ui_url: ui_url.trim_end_matches('/').into(),
        })
    }

    /// Send the link to verify an email address
    pub async fn send_verification(&self, to: &str, token: &str) -> Result<(), MailError> {
        let body = format!(
            "Open this link to verify your email address for naoTimes. It works for one day.\n\n\
            {}/verify-email?token={token}\n\n\
            If this was not you, ignore this email.\n",
            self.ui_url
        );
        self.send(to, "Verify your email address", body).await
    }

    /// Send the link to reset a password
    pub async fn send_password_reset(&self, to: &str, token: &str) -> Result<(), MailError> {
        let body = format!(
            "Open this link to choose a new password for naoTimes. It works for one hour.\n\n\
            {}/reset-password?token={token}\n\n\
            If this was not you, ignore this email. Your password stays the same.\n",
            self.ui_url
        );
        self.send(to, "Reset your password", body).await
    }

    async fn send(&self, to: &str, subject: &str, body: String) -> Result<(), MailError> {
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to.parse()?))
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(body)?;
        self.transport.send(message).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_address() {
        assert_eq!(
            parse_address(" Name@example.com ").as_deref(),
            Some("Name@example.com")
        );
        for bad in [
            "",
            "name",
            "@example.com",
            "a@b\r\nBcc: c@d.com",
            "a b@c.com",
        ] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }
}
