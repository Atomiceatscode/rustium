//! Changing single parts of a URL, as the attributes of the `URL` interface do
//! (URL Standard §6.1). Values that are not allowed leave the URL as it is.

use super::*;

/// A part of a URL by the name of its attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Protocol,
    Username,
    Password,
    Host,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
}

impl Part {
    pub fn from_name(name: &str) -> Option<Part> {
        Some(match name {
            "protocol" => Part::Protocol,
            "username" => Part::Username,
            "password" => Part::Password,
            "host" => Part::Host,
            "hostname" => Part::Hostname,
            "port" => Part::Port,
            "pathname" => Part::Pathname,
            "search" => Part::Search,
            "hash" => Part::Hash,
            _ => return None,
        })
    }
}

impl Url {
    /// The value of an attribute.
    pub fn part(&self, p: Part) -> String {
        let with = |mark: &str, s: &Option<String>| match s {
            Some(s) if !s.is_empty() => format!("{mark}{s}"),
            _ => String::new(),
        };
        let port = || self.port.map(|p| p.to_string());
        match p {
            Part::Protocol => format!("{}:", self.scheme),
            Part::Username => self.username.clone(),
            Part::Password => self.password.clone(),
            Part::Host => self.host_str() + &with(":", &port()),
            Part::Hostname => self.host_str(),
            Part::Port => port().unwrap_or_default(),
            Part::Pathname => self.pathname(),
            Part::Search => with("?", &self.query),
            Part::Hash => with("#", &self.fragment),
        }
    }

    /// The origin, or "null" for schemes that have none.
    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "blob" => match Url::parse(&self.pathname()) {
                Ok(u) if matches!(u.scheme.as_str(), "http" | "https") => u.origin(),
                _ => "null".into(),
            },
            "http" | "https" | "ws" | "wss" | "ftp" => format!("{}://{}", self.scheme, self.part(Part::Host)),
            _ => "null".into(),
        }
    }

    fn has_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }
    /// Whether there is no place for credentials or a port.
    fn bare(&self) -> bool {
        matches!(self.host, None | Some(Host::Empty)) || self.scheme == "file"
    }

    pub fn set_part(&mut self, p: Part, value: &str) {
        let clean = |s: &str| s.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect::<String>();
        match p {
            Part::Protocol => self.set_scheme(&clean(value)),
            Part::Username if !self.bare() => self.username = percent_encode(value, userinfo_set),
            Part::Password if !self.bare() => self.password = percent_encode(value, userinfo_set),
            Part::Username | Part::Password => {}
            Part::Host if !self.has_opaque_path() => drop(self.set_host(&clean(value), true)),
            Part::Hostname if !self.has_opaque_path() => drop(self.set_host(&clean(value), false)),
            Part::Host | Part::Hostname => {}
            Part::Port if self.bare() => {}
            Part::Port if value.is_empty() => self.port = None,
            Part::Port => self.set_port(&clean(value)),
            Part::Pathname if !self.has_opaque_path() => self.set_path(&clean(value)),
            Part::Pathname => {}
            Part::Search => {
                let v = clean(value.strip_prefix('?').unwrap_or(value));
                let set = if self.is_special() { special_query_set } else { query_set };
                self.query = (!value.is_empty()).then(|| percent_encode(&v, set));
            }
            Part::Hash => {
                let v = clean(value.strip_prefix('#').unwrap_or(value));
                self.fragment = (!value.is_empty()).then(|| percent_encode(&v, fragment_set));
            }
        }
    }

    fn set_scheme(&mut self, v: &str) {
        let s = v.split(':').next().unwrap_or("").to_ascii_lowercase();
        let valid = s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if !valid
            || is_special_scheme(&s) != self.is_special()
            || (s == "file" && (self.has_credentials() || self.port.is_some()))
            || (self.scheme == "file" && matches!(self.host, None | Some(Host::Empty)))
        {
            return;
        }
        self.scheme = s;
        if self.port == default_port(&self.scheme) {
            self.port = None;
        }
    }

    fn set_host(&mut self, v: &str, with_port: bool) -> Option<()> {
        let special = self.is_special();
        let mut brackets = false;
        let end = v
            .char_indices()
            .find(|&(_, c)| {
                match c {
                    '[' => brackets = true,
                    ']' => brackets = false,
                    _ => {}
                }
                matches!(c, '/' | '?' | '#') || (special && c == '\\') || (c == ':' && !brackets && self.scheme != "file")
            })
            .map_or(v.len(), |x| x.0);
        let (host, rest) = v.split_at(end);
        if self.scheme == "file" {
            let h = if host.is_empty() { Host::Empty } else { Host::parse(host, false).ok()? };
            let local = matches!(&h, Host::Domain(d) if d == "localhost");
            self.host = Some(if local { Host::Empty } else { h });
            return Some(());
        }
        let port = rest.strip_prefix(':');
        if host.is_empty() && (special || port.is_some() || self.has_credentials() || self.port.is_some()) {
            return None;
        }
        if port.is_some() && !with_port {
            return None;
        }
        self.host = Some(Host::parse(host, !special).ok()?);
        if let Some(p) = port {
            self.set_port(p);
        }
        Some(())
    }

    fn set_port(&mut self, v: &str) {
        let digits = &v[..v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len())];
        let short = digits.trim_start_matches('0');
        let port = if digits.is_empty() {
            return;
        } else if short.is_empty() {
            Ok(0)
        } else {
            short.parse::<u16>()
        };
        if let Ok(p) = port {
            self.port = (default_port(&self.scheme) != Some(p)).then_some(p);
        }
    }

    fn set_path(&mut self, v: &str) {
        let special = self.is_special();
        self.path = Path::List(Vec::new());
        let slash = |c: char| c == '/' || (special && c == '\\');
        if v.is_empty() {
            if special || self.host.is_none() {
                self.segments().push(String::new());
            }
            return;
        }
        let v = v.strip_prefix(slash).unwrap_or(v);
        let parts: Vec<&str> = v.split(slash).collect();
        for (i, s) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            let mut s = percent_encode(s, path_set);
            if is_double_dot(&s) || is_single_dot(&s) {
                if is_double_dot(&s) {
                    self.shorten();
                }
                if last {
                    self.segments().push(String::new());
                }
                continue;
            }
            if self.scheme == "file" && self.segments().is_empty() && is_drive_letter(&s) {
                s.replace_range(1..2, ":");
            }
            self.segments().push(s);
        }
    }
}
