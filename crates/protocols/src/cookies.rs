//! A browser-like cookie store for one download.
//!
//! Login-protected links (Google Takeout, Drive) bounce through other hosts of the same
//! site (`accounts.google.com`) and set cookies on the way. Each cookie goes only where a
//! browser would send it: its own host (host-only) or its domain and subdomains, matching
//! path, and HTTPS only when marked secure.

use std::sync::Mutex;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Host or domain, with or without a leading dot.
    pub domain: String,
    #[serde(default)]
    pub host_only: bool,
    #[serde(default = "root_path")]
    pub path: String,
    #[serde(default)]
    pub secure: bool,
}

fn root_path() -> String {
    "/".into()
}

impl Cookie {
    fn matches(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let domain = self.domain.trim_start_matches('.');
        let host_ok = if self.host_only {
            host.eq_ignore_ascii_case(domain)
        } else {
            domain_match(host, domain)
        };
        let path = url.path();
        let path_ok = path == self.path
            || (path.starts_with(&self.path)
                && (self.path.ends_with('/') || path[self.path.len()..].starts_with('/')));
        host_ok && path_ok && (!self.secure || url.scheme() == "https")
    }
}

fn domain_match(host: &str, domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let domain = domain.to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

#[derive(Debug, Default)]
pub struct CookieJar {
    cookies: Mutex<Vec<Cookie>>,
}

impl CookieJar {
    pub fn new(cookies: Vec<Cookie>) -> Self {
        Self {
            cookies: Mutex::new(cookies),
        }
    }

    /// The `Cookie` header value for a request to `url`, if any cookie applies.
    pub fn header_for(&self, url: &Url) -> Option<String> {
        let jar = self.cookies.lock().expect("cookie jar poisoned");
        let pairs: Vec<String> = jar
            .iter()
            .filter(|c| c.matches(url))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    /// Store one `Set-Cookie` header received from `url`.
    pub fn store(&self, url: &Url, set_cookie: &str) {
        let Some(host) = url.host_str() else {
            return;
        };
        let mut parts = set_cookie.split(';');
        let Some((name, value)) = parts.next().and_then(|nv| nv.split_once('=')) else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let mut cookie = Cookie {
            name: name.to_string(),
            value: value.trim().to_string(),
            domain: host.to_string(),
            host_only: true,
            path: default_path(url),
            secure: false,
        };
        let mut delete = false;
        for attr in parts {
            let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.');
                    // shortcut: rejects one-label domains only, not every public suffix
                    // (co.uk); add a suffix list if cookies ever cross unrelated sites.
                    if !d.contains('.') || !domain_match(host, d) {
                        return;
                    }
                    cookie.domain = d.to_string();
                    cookie.host_only = false;
                }
                "path" if v.starts_with('/') => cookie.path = v.to_string(),
                "secure" => cookie.secure = true,
                "max-age" => delete = v.parse::<i64>().is_ok_and(|s| s <= 0),
                _ => {}
            }
        }
        let mut jar = self.cookies.lock().expect("cookie jar poisoned");
        jar.retain(|c| {
            !(c.name == cookie.name
                && c.domain.trim_start_matches('.') == cookie.domain
                && c.path == cookie.path)
        });
        if !delete {
            jar.push(cookie);
        }
    }
}

fn default_path(url: &Url) -> String {
    match url.path().rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => url.path()[..i].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, domain: &str, host_only: bool) -> Cookie {
        Cookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            host_only,
            path: "/".into(),
            secure: true,
        }
    }

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn sends_cookies_only_where_a_browser_would() {
        let jar = CookieJar::new(vec![
            c("SID", ".google.com", false),
            c("LSID", "accounts.google.com", true),
            c("OSID", "takeout-download.usercontent.google.com", true),
        ]);
        let dl = u("https://takeout-download.usercontent.google.com/download/a.zip");
        assert_eq!(jar.header_for(&dl).as_deref(), Some("SID=v; OSID=v"));
        let acc = u("https://accounts.google.com/ServiceLogin");
        assert_eq!(jar.header_for(&acc).as_deref(), Some("SID=v; LSID=v"));
        // Not to another site, not to a look-alike host, not over plain HTTP.
        assert_eq!(jar.header_for(&u("https://evil.example/")), None);
        assert_eq!(jar.header_for(&u("https://notgoogle.com/")), None);
        assert_eq!(jar.header_for(&u("http://accounts.google.com/")), None);
    }

    #[test]
    fn stores_set_cookie_from_redirects() {
        let jar = CookieJar::default();
        let from = u("https://accounts.google.com/SetOSID?x=1");
        jar.store(
            &from,
            "OSID=abc; Domain=.google.com; Path=/; Secure; HttpOnly",
        );
        jar.store(&from, "HOST=1; Path=/");
        jar.store(&from, "BAD=1; Domain=evil.example");
        jar.store(&from, "TLD=1; Domain=com");
        assert_eq!(
            jar.header_for(&u("https://drive.usercontent.google.com/x"))
                .as_deref(),
            Some("OSID=abc")
        );
        assert_eq!(
            jar.header_for(&u("https://accounts.google.com/"))
                .as_deref(),
            Some("OSID=abc; HOST=1")
        );
        // Replace and delete.
        jar.store(&from, "OSID=new; Domain=google.com; Path=/; Secure");
        jar.store(&from, "HOST=; Max-Age=0; Path=/");
        assert_eq!(
            jar.header_for(&u("https://accounts.google.com/"))
                .as_deref(),
            Some("OSID=new")
        );
    }
}
