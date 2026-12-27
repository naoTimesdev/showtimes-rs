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

    /// Send the link to verify an email address (Indonesian by default)
    pub async fn send_verification(
        &self,
        to: &str,
        token: &str,
        locale: Option<&str>,
    ) -> Result<(), MailError> {
        let (subject, body) = verification_message(&self.ui_url, token, locale);
        self.send(to, subject, body).await
    }

    /// Send the link to reset a password (Indonesian by default)
    pub async fn send_password_reset(
        &self,
        to: &str,
        token: &str,
        locale: Option<&str>,
    ) -> Result<(), MailError> {
        let (subject, body) = password_reset_message(&self.ui_url, token, locale);
        self.send(to, subject, body).await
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

fn is_english(locale: Option<&str>) -> bool {
    locale.is_some_and(|tag| {
        let tag = tag.trim().to_ascii_lowercase();
        tag == "en" || tag.starts_with("en-") || tag.starts_with("en_")
    })
}

fn verification_message(ui_url: &str, token: &str, locale: Option<&str>) -> (&'static str, String) {
    if is_english(locale) {
        (
            "Verify your email address",
            format!(
                "Open this link to verify your email address for naoTimes. It works for one day.\n\n\
                {ui_url}/verify-email?token={token}\n\n\
                If this was not you, ignore this email.\n"
            ),
        )
    } else {
        (
            "Verifikasi alamat email Anda",
            format!(
                "Buka tautan ini untuk memverifikasi alamat email Anda di naoTimes. Tautan ini berlaku selama satu hari.\n\n\
                {ui_url}/verify-email?token={token}\n\n\
                Jika Anda tidak meminta ini, abaikan email ini.\n"
            ),
        )
    }
}

fn password_reset_message(
    ui_url: &str,
    token: &str,
    locale: Option<&str>,
) -> (&'static str, String) {
    if is_english(locale) {
        (
            "Reset your password",
            format!(
                "Open this link to choose a new password for naoTimes. It works for one hour.\n\n\
                {ui_url}/reset-password?token={token}\n\n\
                If this was not you, ignore this email. Your password stays the same.\n"
            ),
        )
    } else {
        (
            "Atur ulang kata sandi Anda",
            format!(
                "Buka tautan ini untuk memilih kata sandi baru bagi akun naoTimes Anda. Tautan ini berlaku selama satu jam.\n\n\
                {ui_url}/reset-password?token={token}\n\n\
                Jika Anda tidak meminta ini, abaikan email ini. Kata sandi Anda tetap sama.\n"
            ),
        )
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

    #[test]
    fn test_mail_localization_defaults_to_indonesian() {
        let (subj_id, body_id) = verification_message("https://example.com", "tok", None);
        assert_eq!(subj_id, "Verifikasi alamat email Anda");
        assert!(body_id.contains("https://example.com/verify-email?token=tok"));

        let (subj_en, body_en) = verification_message("https://example.com", "tok", Some("en-US"));
        assert_eq!(subj_en, "Verify your email address");
        assert!(body_en.contains("https://example.com/verify-email?token=tok"));

        let (reset_id, _) = password_reset_message("https://example.com", "tok", Some("id"));
        assert_eq!(reset_id, "Atur ulang kata sandi Anda");

        let (reset_en, _) = password_reset_message("https://example.com", "tok", Some("en"));
        assert_eq!(reset_en, "Reset your password");
    }
}
