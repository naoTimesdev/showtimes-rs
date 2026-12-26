//! The login of the UI, kept in cookies that no script can read

/// How long browsers keep the cookies, the refresh token in one of them lasts as long
const MAX_AGE: u32 = 90 * 24 * 60 * 60;

/// The login cookies of a request.
///
/// Only requests that the UI makes may have this: browsers also send cookies along with requests
/// that other sites make.
#[derive(Debug, Clone)]
pub struct LoginCookies {
    secure: bool,
    /// The session token
    pub session: Option<String>,
    /// The token to get a new session with
    pub refresh: Option<String>,
}

impl LoginCookies {
    /// Read the values of the `Cookie` headers, `secure` is for a UI with HTTPS
    pub fn new<'a>(headers: impl IntoIterator<Item = &'a str>, secure: bool) -> Self {
        let mut cookies = Self {
            secure,
            session: None,
            refresh: None,
        };
        let (session, refresh) = (cookies.name("session"), cookies.name("refresh"));
        for cookie in headers.into_iter().flat_map(|header| header.split(';')) {
            match cookie.trim().split_once('=') {
                Some((name, value)) if name == session => cookies.session = Some(value.into()),
                Some((name, value)) if name == refresh => cookies.refresh = Some(value.into()),
                _ => {}
            }
        }
        cookies
    }

    fn name(&self, name: &str) -> String {
        // With this prefix no other subdomain can replace the cookie, but it needs HTTPS
        let prefix = if self.secure { "__Host-" } else { "" };
        format!("{prefix}naotimes-{name}")
    }

    fn set(&self, name: &str, value: &str, max_age: u32) -> String {
        let name = self.name(name);
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}")
    }

    /// The `Set-Cookie` header to save a session
    pub fn save_session(&self, token: &str) -> String {
        self.set("session", token, MAX_AGE)
    }

    /// The `Set-Cookie` header to save a refresh token
    pub fn save_refresh(&self, token: &str) -> String {
        self.set("refresh", token, MAX_AGE)
    }

    /// The `Set-Cookie` headers to remove both
    pub fn clear(&self) -> [String; 2] {
        ["session", "refresh"].map(|name| self.set(name, "", 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_read_by_their_exact_name() {
        let header = "a=b; naotimes-session=one; __Host-naotimes-session=two";
        let plain = LoginCookies::new([header, "naotimes-refresh=three"], false);
        assert_eq!(plain.session.as_deref(), Some("one"));
        assert_eq!(plain.refresh.as_deref(), Some("three"));
        // Anyone on another subdomain could have set the one without the prefix
        let secure = LoginCookies::new([header, "naotimes-refresh=three"], true);
        assert_eq!(secure.session.as_deref(), Some("two"));
        assert_eq!(secure.refresh, None);
    }

    #[test]
    fn cookies_are_hidden_from_scripts_and_other_sites() {
        let cookies = LoginCookies::new([], true);
        assert_eq!(
            cookies.save_session("abc"),
            "__Host-naotimes-session=abc; Path=/; Max-Age=7776000; HttpOnly; SameSite=Strict; Secure"
        );
        assert!(
            cookies
                .clear()
                .iter()
                .all(|c| c.contains("=; Path=/; Max-Age=0;"))
        );
    }
}
