//! The HTTP client for feeds, which can be any address that someone typed in

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};

const MAX_REDIRECTS: usize = 10;

/// Local feeds are useful to develop with, a released server must not look into its own network
const PUBLIC_ONLY: bool = !cfg!(debug_assertions);

/// Request a feed, anything inside the network of the server is refused
pub(crate) fn get(url: Url) -> Result<reqwest::RequestBuilder, crate::RSSError> {
    get_from(url, PUBLIC_ONLY)
}

fn get_from(url: Url, public_only: bool) -> Result<reqwest::RequestBuilder, crate::RSSError> {
    let ua = format!(
        "showtimes-rss-rs/{} (+https://github.com/naoTimesdev/showtimes-rs)",
        env!("CARGO_PKG_VERSION")
    );
    let mut client = reqwest::ClientBuilder::new()
        .user_agent(ua)
        // One feed that hangs would hold up all the others
        .timeout(std::time::Duration::from_secs(30))
        .http2_adaptive_window(true);

    if public_only {
        if !may_connect(&url) {
            return Err(crate::RSSError::PrivateAddress);
        }
        client = client
            .dns_resolver(PublicResolver)
            .redirect(Policy::custom(|attempt| {
                if !may_connect(attempt.url()) {
                    attempt.error(crate::RSSError::PrivateAddress)
                } else if attempt.previous().len() > MAX_REDIRECTS {
                    attempt.error("too many redirects")
                } else {
                    attempt.follow()
                }
            }));
    }

    Ok(client.build()?.get(url))
}

/// An address without a name never reaches the resolver, so it is checked here
fn may_connect(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_public(ip.into()),
        Some(url::Host::Ipv6(ip)) => is_public(ip.into()),
        Some(url::Host::Domain(_)) => true,
        None => false,
    }
}

/// Leaves out private addresses. The client connects to exactly what this returns, so a name
/// cannot point somewhere else after the check.
struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|addr| is_public(addr.ip())).collect();
            if public.is_empty() {
                return Err(crate::RSSError::PrivateAddress.into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                // "This network", then multicast and everything reserved after it
                || a == 0
                || a >= 224
                // Carrier-grade NAT, Tailscale uses these too
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                // Benchmarks
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(ip) = ip.to_ipv4_mapped() {
        return is_public(ip.into());
    }
    let [first, second, ..] = ip.segments();
    // Only this part is used for the public internet
    (0x2000..0x4000).contains(&first)
        // 6to4 can hide a private IPv4 address
        && first != 0x2002
        // Teredo and other special uses, then documentation
        && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
        && first != 0x3fff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses() {
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.100.100.100",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2001::1",
            "2002:7f00:1::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn local_addresses_are_refused() {
        // It answers, so a failure can only come from the check
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let _ = stream.read(&mut [0; 1024]).await;
                let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(answer).await;
            }
        });

        let url = |host: &str| Url::parse(&format!("http://{host}:{port}/feed")).unwrap();
        let open = get_from(url("127.0.0.1"), false).unwrap().send().await;
        assert!(open.unwrap().status().is_success());

        // Other ways to write it are the same address
        for host in [
            "127.0.0.1",
            "2130706433",
            "0x7f.1",
            "[::1]",
            "[::ffff:127.0.0.1]",
        ] {
            assert!(
                matches!(
                    get_from(url(host), true),
                    Err(crate::RSSError::PrivateAddress)
                ),
                "{host}"
            );
        }
        assert!(
            get_from(url("localhost"), true)
                .unwrap()
                .send()
                .await
                .is_err()
        );
    }
}
