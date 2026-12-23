//! Which sites the browser may reach.

use std::{fmt, net::IpAddr, str::FromStr};

use url::Host;

/// One `--allow` or `--no-ask` entry.
///
/// - `example.com` is that host and nothing under it.
/// - `*.example.com` is every host under it, and not `example.com` itself.
/// - `*` is every host.
///
/// Without a port an entry means 80 and 443. `localhost:3000` means 3000 alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    host: Pattern,
    port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pattern {
    Any,
    Under(String),
    Exactly(String),
}

impl FromStr for Site {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.contains("//") || text.contains('/') {
            return Err(format!(
                "`{text}` is an address; name the host alone, as in example.com"
            ));
        }
        let (host, port) = match text.rsplit_once(':') {
            // An IPv6 address holds colons of its own, so it needs brackets.
            Some((host, port)) if !text.ends_with(']') => {
                let port = port
                    .parse()
                    .map_err(|_| format!("`{text}` has no usable port after the colon"))?;
                (host, Some(port))
            }
            _ => (text, None),
        };
        let host = if host == "*" {
            Pattern::Any
        } else if let Some(parent) = host.strip_prefix("*.") {
            Pattern::Under(normal(parent).ok_or_else(|| format!("`{text}` is not a host"))?)
        } else {
            Pattern::Exactly(normal(host).ok_or_else(|| format!("`{text}` is not a host"))?)
        };
        Ok(Self { host, port })
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Pattern::Any => write!(f, "*")?,
            Pattern::Under(parent) => write!(f, "*.{parent}")?,
            Pattern::Exactly(host) => write!(f, "{host}")?,
        }
        match self.port {
            Some(port) => write!(f, ":{port}"),
            None => Ok(()),
        }
    }
}

/// A host as a URL would spell it: lower case, punycode, no trailing dot.
fn normal(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    match Host::parse(host).ok()? {
        Host::Domain(name) if name.contains('*') || name.is_empty() => None,
        parsed => Some(parsed.to_string()),
    }
}

/// How far a permitted host may lead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Any address. The operator named this very host.
    Anywhere,
    /// Public addresses alone. A wildcard let the host in, and nobody who
    /// wrote `*` meant their router or a cloud's metadata service.
    Public,
}

/// The sites an operator named.
#[derive(Debug, Clone, Default)]
pub struct Sites(Vec<Site>);

impl Sites {
    pub fn new(sites: Vec<Site>) -> Self {
        Self(sites)
    }

    /// Whether the list lets `host` in on `port`, and how far.
    pub fn reach(&self, host: &str, port: u16) -> Option<Reach> {
        let host = normal(host)?;
        let mut reach = None;
        for site in &self.0 {
            let port_fits = match site.port {
                Some(only) => only == port,
                None => port == 80 || port == 443,
            };
            if !port_fits {
                continue;
            }
            match &site.host {
                Pattern::Exactly(name) if *name == host => return Some(Reach::Anywhere),
                Pattern::Under(parent)
                    if host
                        .strip_suffix(parent.as_str())
                        .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.')) =>
                {
                    reach = Some(Reach::Public);
                }
                Pattern::Any => reach = Some(Reach::Public),
                _ => {}
            }
        }
        reach
    }

    /// Whether every site is on the list, so that it does not matter which
    /// one a page is on.
    pub fn is_every(&self) -> bool {
        self.0
            .iter()
            .any(|site| matches!(site.host, Pattern::Any) && site.port.is_none())
    }

    /// Whether the list names the site of `url`.
    pub fn names(&self, url: &url::Url) -> bool {
        match (url.host_str(), url.port_or_known_default()) {
            (Some(host), Some(port)) => self.reach(host, port).is_some(),
            _ => false,
        }
    }
}

impl fmt::Display for Sites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<String> = self.0.iter().map(Site::to_string).collect();
        write!(f, "{}", names.join(", "))
    }
}

/// Whether `ip` is an address on the public internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a >= 224
                || ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s = ip.segments();
            // NAT64 and 6to4 carry an IPv4 address, which is where they lead.
            let carried = |high: u16, low: u16| {
                let [a, b] = high.to_be_bytes();
                let [c, d] = low.to_be_bytes();
                is_public(IpAddr::from([a, b, c, d]))
            };
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return carried(s[6], s[7]);
            }
            if s[0] == 0x2002 {
                return carried(s[1], s[2]);
            }
            (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sites(entries: &[&str]) -> Sites {
        Sites::new(entries.iter().map(|e| e.parse().unwrap()).collect())
    }

    #[test]
    fn a_host_lets_in_itself_and_nothing_that_looks_like_it() {
        let list = sites(&["example.com"]);
        assert_eq!(list.reach("example.com", 443), Some(Reach::Anywhere));
        assert_eq!(list.reach("EXAMPLE.com.", 80), Some(Reach::Anywhere));
        for other in [
            "www.example.com",
            "example.com.evil.test",
            "notexample.com",
            "example.co",
        ] {
            assert_eq!(list.reach(other, 443), None, "{other}");
        }
    }

    #[test]
    fn a_wildcard_is_what_lies_under_a_host() {
        let list = sites(&["*.example.com"]);
        assert_eq!(list.reach("a.example.com", 443), Some(Reach::Public));
        assert_eq!(list.reach("a.b.example.com", 443), Some(Reach::Public));
        assert_eq!(list.reach("example.com", 443), None);
        assert_eq!(list.reach("notexample.com", 443), None);
    }

    #[test]
    fn a_port_is_the_web_s_two_unless_named() {
        let list = sites(&["example.com", "localhost:3000", "[::1]:8080"]);
        assert_eq!(list.reach("example.com", 22), None);
        assert_eq!(list.reach("localhost", 3000), Some(Reach::Anywhere));
        assert_eq!(list.reach("localhost", 80), None);
        assert_eq!(list.reach("[::1]", 8080), Some(Reach::Anywhere));
    }

    #[test]
    fn naming_a_host_reaches_further_than_a_wildcard_beside_it() {
        let list = sites(&["*", "home.example"]);
        assert_eq!(list.reach("home.example", 443), Some(Reach::Anywhere));
        assert_eq!(list.reach("elsewhere.example", 443), Some(Reach::Public));
    }

    #[test]
    fn an_address_or_a_stray_star_is_refused() {
        for bad in [
            "https://example.com",
            "example.com/path",
            "a.*.com",
            "",
            "example.com:web",
        ] {
            assert!(bad.parse::<Site>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn private_addresses_are_not_public_however_they_are_written() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "::127.0.0.1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }
}
