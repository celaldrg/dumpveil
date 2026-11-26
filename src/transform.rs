//! Transformers: deterministic, keyed replacements for sensitive values.
//!
//! Every fake is derived from HMAC-SHA256(key, transformer || value). The same value
//! therefore maps to the same fake everywhere in the dump (joins on email, user name or
//! phone keep working across tables), while nobody without the key can rebuild the
//! mapping. Fakes are chosen to be recognisably fake (reserved domains, documentation
//! IP ranges, 555 numbers, non-issuer card prefixes) so `dumpveil verify` can prove a
//! scrubbed dump is clean.

use crate::detect::{self, Kind, FAKE_PASSWORD_HASH};
use crate::sha256::{hex, Hmac};

const FIRST: &[&str] = &[
    "Ada", "Alva", "Amara", "Anika", "Aria", "Arlo", "Basil", "Bea", "Cai", "Calla", "Cyrus", "Dara", "Dex", "Edda",
    "Elio", "Emre", "Esme", "Ezra", "Faye", "Finn", "Gael", "Greta", "Hana", "Hugo", "Ines", "Ivo", "Jada", "Joss",
    "Kaia", "Kian", "Lale", "Lena", "Leo", "Lior", "Mara", "Milo", "Nadia", "Nico", "Noor", "Odin", "Olla", "Omar",
    "Pia", "Quinn", "Rafa", "Remy", "Rhea", "Rumi", "Sana", "Selin", "Soren", "Tala", "Teo", "Una", "Vera", "Wren",
    "Xena", "Yara", "Yusuf", "Zane", "Zehra", "Zoe", "Arin", "Mika",
];
const LAST: &[&str] = &[
    "Abara",
    "Aldane",
    "Bakely",
    "Brannock",
    "Castell",
    "Corvin",
    "Dalmore",
    "Denholm",
    "Elsby",
    "Ferrow",
    "Galloway",
    "Gentry",
    "Harlan",
    "Holloway",
    "Ibarra",
    "Ismay",
    "Jarrow",
    "Kavanagh",
    "Kestrel",
    "Lachlan",
    "Lindqvist",
    "Marlowe",
    "Merrin",
    "Nakamura",
    "Nolan",
    "Okafor",
    "Orsini",
    "Pell",
    "Quarry",
    "Ravel",
    "Rourke",
    "Sato",
    "Selby",
    "Talbot",
    "Thorne",
    "Underhill",
    "Valez",
    "Vance",
    "Waverly",
    "Wexley",
    "Yilmaz",
    "Yorke",
    "Zeller",
    "Ashby",
    "Brook",
    "Calder",
    "Dunmore",
    "Everly",
    "Fairley",
    "Greer",
    "Hale",
    "Ivers",
    "Juno",
    "Kerr",
    "Lowell",
    "Marsh",
    "Noble",
    "Oakes",
    "Penrose",
    "Rook",
    "Stroud",
    "Tamsin",
    "Vale",
    "Wilder",
];
const STREETS: &[&str] = &[
    "Alder", "Birch", "Cedar", "Dogwood", "Elm", "Fern", "Garnet", "Hazel", "Iris", "Juniper", "Kestrel", "Linden",
    "Maple", "Nettle", "Orchard", "Poplar", "Quarry", "Rowan", "Sorrel", "Thistle", "Upland", "Willow", "Yarrow",
    "Zinnia",
];
const SUFFIX: &[&str] = &["St", "Ave", "Rd", "Lane", "Way", "Court", "Place", "Row"];
const CITIES: &[&str] = &[
    "Northbrook",
    "Eastmere",
    "Westfold",
    "Southvale",
    "Ashford",
    "Brightwater",
    "Clearmont",
    "Dunhaven",
    "Elmstead",
    "Fairhollow",
    "Glenrock",
    "Harborview",
    "Ironbridge",
    "Juniper Falls",
    "Kingsreach",
    "Lakeshire",
    "Millbrook",
    "Newcastle Vale",
    "Oakridge",
    "Pinecrest",
    "Queensbury",
    "Riverton",
    "Stonegate",
    "Thornbury",
    "Upton Mill",
    "Violet Bay",
    "Willowdale",
    "Yewbridge",
];

/// Keyed pseudo-random source for one (transformer, value) pair. The first block is
/// HMAC(key, tag || 0 || value); further blocks (rarely needed) are HMAC(seed, counter).
pub struct Stream {
    seed: [u8; 32],
    block: [u8; 32],
    pos: usize,
    counter: u32,
}

impl Stream {
    fn new(key: &Hmac, tag: &str, value: &[u8]) -> Self {
        let seed = key.mac(&[tag.as_bytes(), &[0], value]);
        Stream { seed, block: seed, pos: 0, counter: 0 }
    }

    fn byte(&mut self) -> u8 {
        if self.pos == 32 {
            self.counter += 1;
            self.block = Hmac::new(&self.seed).mac(&[&self.counter.to_be_bytes()]);
            self.pos = 0;
        }
        let b = self.block[self.pos];
        self.pos += 1;
        b
    }

    fn u16(&mut self) -> u32 {
        u32::from(u16::from_be_bytes([self.byte(), self.byte()]))
    }

    /// Uniform in 0..n (n <= 65536) without modulo bias.
    pub fn below(&mut self, n: u32) -> u32 {
        let n = n.clamp(1, 65536);
        let zone = 65536 - (65536 % n);
        loop {
            let v = self.u16();
            if v < zone {
                return v % n;
            }
        }
    }

    fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len() as u32) as usize]
    }

    fn digit(&mut self) -> char {
        (b'0' + self.below(10) as u8) as char
    }

    fn base36(&mut self, n: usize) -> String {
        const A: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
        (0..n).map(|_| A[self.below(36) as usize] as char).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transform {
    Keep,
    Null,
    Redact(String),
    Fixed(String),
    Email,
    Phone,
    Ip,
    Card,
    Iban,
    Ssn,
    Digits,
    Name,
    FirstName,
    LastName,
    Username,
    Address,
    City,
    Date { max_days: u32 },
    Geo,
    Password,
    Token,
    Hash,
    Uuid,
    Scrub,
}

pub const ALL: &[(&str, &str)] = &[
    ("email", "lena.marlowe_k3x9q2@example.net  (reserved domain, unique per input)"),
    ("phone", "keeps the format, national part starts with 555"),
    ("ip", "IPv4 from 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24; IPv6 from 2001:db8::/32"),
    ("card", "Luhn-valid 9xxx number (no real issuer), same grouping"),
    ("iban", "checksum-valid IBAN with the unassigned ZZ country code"),
    ("ssn", "9xx-xx-xxxx (never issued area), same layout"),
    ("digits", "replace every digit, keep everything else (postcodes, ids)"),
    ("name / first_name / last_name", "built-in fictional name lists"),
    ("username", "lena_marlowe_k3x9"),
    ("address / city", "1820 Rowan Lane / Riverton"),
    ("date[:days]", "shift the date by a keyed offset of up to ±days (default 180), keep the time"),
    ("geo", "coarsen a coordinate to 1 decimal (~11 km)"),
    ("password", "bcrypt hash of the word \"password\" so local logins work"),
    ("token", "veil_ + hex of the same length (API keys, sessions, JWTs)"),
    ("hash", "hex HMAC of the value (32 chars)"),
    ("uuid", "deterministic UUID v4"),
    ("scrub", "rewrite only the emails, phones, IPs, cards, IBANs and keys found inside free text"),
    ("redact[:text]", "replace with [redacted] or your text"),
    ("fixed:text", "replace with a constant"),
    ("null", "replace with NULL"),
    ("keep", "leave the column untouched (overrides auto-detection)"),
];

impl Transform {
    pub fn parse(spec: &str) -> Result<Transform, String> {
        let (name, arg) = match spec.split_once(':') {
            Some((n, a)) => (n.trim(), Some(a)),
            None => (spec.trim(), None),
        };
        Ok(match name.to_ascii_lowercase().as_str() {
            "keep" => Transform::Keep,
            "null" => Transform::Null,
            "redact" => Transform::Redact(arg.unwrap_or("[redacted]").to_string()),
            "fixed" => Transform::Fixed(arg.ok_or("fixed needs a value, e.g. fixed:n/a")?.to_string()),
            "email" => Transform::Email,
            "phone" => Transform::Phone,
            "ip" => Transform::Ip,
            "card" => Transform::Card,
            "iban" => Transform::Iban,
            "ssn" => Transform::Ssn,
            "digits" => Transform::Digits,
            "name" => Transform::Name,
            "first_name" => Transform::FirstName,
            "last_name" => Transform::LastName,
            "username" => Transform::Username,
            "address" => Transform::Address,
            "city" => Transform::City,
            "date" => Transform::Date {
                max_days: match arg {
                    Some(a) => {
                        a.trim().parse().map_err(|_| format!("date shift must be a number of days, got {a:?}"))?
                    }
                    None => 180,
                },
            },
            "geo" => Transform::Geo,
            "password" => Transform::Password,
            "token" => Transform::Token,
            "hash" => Transform::Hash,
            "uuid" => Transform::Uuid,
            "scrub" => Transform::Scrub,
            other => return Err(format!("unknown transformer {other:?} (run `dumpveil transformers`)")),
        })
    }

    pub fn name(&self) -> String {
        match self {
            Transform::Keep => "keep".into(),
            Transform::Null => "null".into(),
            Transform::Redact(_) => "redact".into(),
            Transform::Fixed(_) => "fixed".into(),
            Transform::Email => "email".into(),
            Transform::Phone => "phone".into(),
            Transform::Ip => "ip".into(),
            Transform::Card => "card".into(),
            Transform::Iban => "iban".into(),
            Transform::Ssn => "ssn".into(),
            Transform::Digits => "digits".into(),
            Transform::Name => "name".into(),
            Transform::FirstName => "first_name".into(),
            Transform::LastName => "last_name".into(),
            Transform::Username => "username".into(),
            Transform::Address => "address".into(),
            Transform::City => "city".into(),
            Transform::Date { max_days } => format!("date:{max_days}"),
            Transform::Geo => "geo".into(),
            Transform::Password => "password".into(),
            Transform::Token => "token".into(),
            Transform::Hash => "hash".into(),
            Transform::Uuid => "uuid".into(),
            Transform::Scrub => "scrub".into(),
        }
    }
}

/// Result of applying a transformer to one value.
pub enum Out {
    Unchanged,
    Null,
    Value(String),
}

pub struct Engine {
    key: Hmac,
}

impl Engine {
    pub fn new(key: Vec<u8>) -> Self {
        Engine { key: Hmac::new(&key) }
    }

    fn stream(&self, tag: &str, v: &str) -> Stream {
        Stream::new(&self.key, tag, v.as_bytes())
    }

    pub fn apply(&self, t: &Transform, v: &str) -> Out {
        let s = match t {
            Transform::Keep => return Out::Unchanged,
            Transform::Null => return Out::Null,
            Transform::Redact(r) | Transform::Fixed(r) => r.clone(),
            Transform::Email => self.email(v),
            Transform::Phone => self.phone(v),
            Transform::Ip => self.ip(v),
            Transform::Card => self.card(v),
            Transform::Iban => self.iban(v),
            Transform::Ssn => self.ssn(v),
            Transform::Digits => self.digits(v),
            Transform::Name => {
                let mut r = self.stream("name", v);
                format!("{} {}", r.pick(FIRST), r.pick(LAST))
            }
            Transform::FirstName => self.stream("first", v).pick(FIRST).to_string(),
            Transform::LastName => self.stream("last", v).pick(LAST).to_string(),
            Transform::Username => {
                let mut r = self.stream("username", v);
                format!("{}_{}_{}", r.pick(FIRST).to_lowercase(), r.pick(LAST).to_lowercase(), r.base36(4))
            }
            Transform::Address => {
                let mut r = self.stream("address", v);
                format!("{} {} {}", 1 + r.below(9998), r.pick(STREETS), r.pick(SUFFIX))
            }
            Transform::City => self.stream("city", v).pick(CITIES).to_string(),
            Transform::Date { max_days } => match self.date(v, *max_days) {
                Some(d) => d,
                None => return Out::Unchanged,
            },
            Transform::Geo => match geo(v) {
                Some(g) => g,
                None => return Out::Unchanged,
            },
            Transform::Password => FAKE_PASSWORD_HASH.to_string(),
            Transform::Token => {
                let mut r = self.stream("token", v);
                let n = v.chars().count().max(21) - 5;
                let mut s = String::from("veil_");
                for _ in 0..n {
                    s.push(b"0123456789abcdef"[r.below(16) as usize] as char);
                }
                s
            }
            Transform::Hash => hex(&self.key.mac(&[b"hash\0", v.as_bytes()]))[..32].to_string(),
            Transform::Uuid => {
                let mut r = self.stream("uuid", v);
                let mut b = [0u8; 16];
                for x in b.iter_mut() {
                    *x = r.byte();
                }
                b[6] = (b[6] & 0x0f) | 0x40;
                b[8] = (b[8] & 0x3f) | 0x80;
                let h = hex(&b);
                format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
            }
            Transform::Scrub => self.scrub(v),
        };
        if s == v {
            Out::Unchanged
        } else {
            Out::Value(s)
        }
    }

    pub fn email(&self, v: &str) -> String {
        let mut r = self.stream("email", &v.trim().to_lowercase());
        let tld = ["com", "net", "org"][r.below(3) as usize];
        format!("{}.{}_{}@example.{}", r.pick(FIRST).to_lowercase(), r.pick(LAST).to_lowercase(), r.base36(6), tld)
    }

    pub fn phone(&self, v: &str) -> String {
        let mut r = self.stream("phone", &v.chars().filter(|c| c.is_ascii_digit()).collect::<String>());
        let t = v.trim();
        let mut out = String::with_capacity(t.len());
        let mut chars = t.chars().peekable();
        // Keep the country-code group after '+' as-is.
        if let Some(body) = t.strip_prefix('+') {
            out.push('+');
            chars.next();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() {
                    out.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if !body.contains(|c: char| !c.is_ascii_digit()) {
                // "+14155552671": no separators; keep 1-2 digit country code then 555.
                out.truncate(1);
                let digits: Vec<char> = body.chars().collect();
                let cc = if digits.len() > 11 { 2 } else { 1 };
                for d in &digits[..cc] {
                    out.push(*d);
                }
                let rest = digits.len() - cc;
                for i in 0..rest {
                    out.push(if i < 3 {
                        '5'
                    } else if i < 5 && rest >= 7 {
                        if i == 3 {
                            '0'
                        } else {
                            '1'
                        }
                    } else {
                        r.digit()
                    });
                }
                return out;
            }
        }
        let mut idx = 0;
        let total: usize = chars.clone().filter(|c| c.is_ascii_digit()).count();
        for c in chars {
            if c.is_ascii_digit() {
                let d = if idx < 3 {
                    '5'
                } else if idx < 5 && total >= 7 {
                    if idx == 3 {
                        '0'
                    } else {
                        '1'
                    }
                } else {
                    r.digit()
                };
                out.push(d);
                idx += 1;
            } else {
                out.push(c);
            }
        }
        out
    }

    pub fn ip(&self, v: &str) -> String {
        let mut r = self.stream("ip", v.trim());
        if detect::is_ipv6(v.trim()) {
            return format!("2001:db8::{:x}:{:x}", r.below(0x10000), r.below(0x10000));
        }
        let nets = ["192.0.2", "198.51.100", "203.0.113"];
        format!("{}.{}", nets[r.below(3) as usize], 1 + r.below(254))
    }

    pub fn card(&self, v: &str) -> String {
        let t = v.trim();
        let n = t.chars().filter(|c| c.is_ascii_digit()).count();
        let n = if (12..=19).contains(&n) { n } else { 16 };
        let mut r = self.stream("card", &t.chars().filter(|c| c.is_ascii_digit()).collect::<String>());
        let mut d = String::from("9");
        while d.len() < n - 1 {
            d.push(r.digit());
        }
        let c = detect::luhn_check_digit(&d);
        d.push((b'0' + c) as char);
        // Re-apply the original grouping when the digit count matches.
        if t.chars().filter(|c| c.is_ascii_digit()).count() == n {
            let mut it = d.chars();
            t.chars().map(|c| if c.is_ascii_digit() { it.next().unwrap() } else { c }).collect()
        } else {
            d
        }
    }

    pub fn iban(&self, v: &str) -> String {
        let compact: String = v.chars().filter(|c| !c.is_whitespace()).collect();
        let len = compact.len().clamp(15, 34);
        let mut r = self.stream("iban", &compact.to_ascii_uppercase());
        let bban: String = (0..len - 4).map(|_| r.digit()).collect();
        let probe = format!("ZZ00{bban}");
        let check = 98 - detect::iban_mod97(&probe);
        let out = format!("ZZ{check:02}{bban}");
        if v.trim().contains(' ') {
            out.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(" ")
        } else {
            out
        }
    }

    pub fn ssn(&self, v: &str) -> String {
        let mut r = self.stream("ssn", v.trim());
        let mut out = String::from("9");
        let mut first = true;
        for c in v.trim().chars() {
            if c.is_ascii_digit() {
                if first {
                    first = false;
                    continue;
                }
                out.push(r.digit());
            } else {
                out.push(c);
            }
        }
        out
    }

    pub fn digits(&self, v: &str) -> String {
        let mut r = self.stream("digits", v);
        let mut out: String = v.chars().map(|c| if c.is_ascii_digit() { r.digit() } else { c }).collect();
        // Keep leading-zero-free numbers looking like numbers.
        if v.starts_with(|c: char| c.is_ascii_digit() && c != '0') && out.starts_with('0') {
            out.replace_range(0..1, &((b'1' + r.below(9) as u8) as char).to_string());
        }
        // A fake national id must never pass the real checksum.
        if detect::is_tckn(&out) {
            let last = out.pop().unwrap();
            out.push(if last == '9' { '0' } else { ((last as u8) + 1) as char });
        }
        out
    }

    pub fn date(&self, v: &str, max_days: u32) -> Option<String> {
        let t = v.trim();
        let b = t.as_bytes();
        if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let y: i64 = t[0..4].parse().ok()?;
        let m: u32 = t[5..7].parse().ok()?;
        let d: u32 = t[8..10].parse().ok()?;
        if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
            return None;
        }
        let max = max_days.max(1);
        let mut r = self.stream("date", &t[..10]);
        let mut off = r.below(max * 2 + 1) as i64 - max as i64;
        if off == 0 {
            off = 1;
        }
        let (ny, nm, nd) = civil_from_days(days_from_civil(y, m, d) + off);
        Some(format!("{ny:04}-{nm:02}-{nd:02}{}", &t[10..]))
    }

    /// Replace PII found inside free text, keeping the surrounding words.
    pub fn scrub(&self, v: &str) -> String {
        let ms = detect::find_embedded(v);
        if ms.is_empty() {
            return v.to_string();
        }
        let mut out = String::with_capacity(v.len());
        let mut last = 0;
        for m in ms {
            out.push_str(&v[last..m.start]);
            let frag = &v[m.start..m.end];
            let rep = match m.kind {
                Kind::Email => self.email(frag),
                Kind::Phone => self.phone(frag),
                Kind::Ip => self.ip(frag),
                Kind::Card => self.card(frag),
                Kind::Iban => self.iban(frag),
                Kind::Ssn => self.ssn(frag),
                Kind::PasswordHash => FAKE_PASSWORD_HASH.to_string(),
                _ => match self.apply(&Transform::Token, frag) {
                    Out::Value(s) => s,
                    _ => "[redacted]".into(),
                },
            };
            out.push_str(&rep);
            last = m.end;
        }
        out.push_str(&v[last..]);
        out
    }
}

fn geo(v: &str) -> Option<String> {
    let f: f64 = v.trim().parse().ok()?;
    if !f.is_finite() || f.abs() > 180.0 {
        return None;
    }
    Some(format!("{:.1}", (f * 10.0).round() / 10.0))
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    }
}

/// Days since 1970-01-01 (Howard Hinnant's civil calendar algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e() -> Engine {
        Engine::new(b"test-key".to_vec())
    }

    fn val(o: Out) -> String {
        match o {
            Out::Value(s) => s,
            Out::Unchanged => "<unchanged>".into(),
            Out::Null => "<null>".into(),
        }
    }

    #[test]
    fn deterministic_and_keyed() {
        let a = e().email("Ana.Lima@mail.com");
        assert_eq!(a, e().email("ana.lima@mail.com"), "case-insensitive and stable");
        assert_ne!(a, Engine::new(b"other".to_vec()).email("ana.lima@mail.com"));
        assert!(detect::is_email(&a) && detect::is_reserved_email(&a), "{a}");
    }

    #[test]
    fn emails_unique_enough() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..20000 {
            assert!(seen.insert(e().email(&format!("user{i}@corp.io"))));
        }
    }

    #[test]
    fn phones_keep_format_and_are_recognisable() {
        for p in ["+1 415-555-2671", "(212) 736-5000", "+90 532 123 45 67", "+442071838750", "030-0074321"] {
            let f = e().phone(p);
            assert_eq!(f.len(), p.len(), "{p} -> {f}");
            assert!(detect::is_fake_phone(&f), "{p} -> {f}");
            assert!(!detect::is_fake_phone(p) || p.contains("555"), "{p}");
            let shape = |s: &str| s.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect::<String>();
            assert_eq!(shape(&f), shape(p));
        }
    }

    #[test]
    fn cards_ibans_ssn_ips_are_valid_shapes_but_not_detected() {
        let c = e().card("4111 1111 1111 1111");
        assert!(c.starts_with('9') && c.len() == 19 && detect::luhn_ok(&c.replace(' ', "")), "{c}");
        assert!(!detect::is_card(&c));
        let i = e().iban("GB82 WEST 1234 5698 7654 32");
        assert!(i.starts_with("ZZ") && detect::iban_mod97(&i.replace(' ', "")) == 1, "{i}");
        assert!(!detect::is_iban(&i));
        let s = e().ssn("123-45-6789");
        assert!(s.starts_with('9') && s.len() == 11 && !detect::is_ssn(&s), "{s}");
        assert!(detect::is_harmless_ip(&e().ip("8.8.8.8")));
        assert!(detect::is_harmless_ip(&e().ip("fe80::1")));
    }

    #[test]
    fn dates_shift_within_bounds() {
        for d in ["2024-02-29", "1990-12-31 23:59:59+00", "2000-01-01"] {
            let out = e().date(d, 30).unwrap();
            assert_eq!(out.len(), d.len());
            assert_eq!(&out[10..], &d[10..]);
            let (y, m, dd) = (out[0..4].parse().unwrap(), out[5..7].parse().unwrap(), out[8..10].parse().unwrap());
            let (y0, m0, d0) = (d[0..4].parse().unwrap(), d[5..7].parse().unwrap(), d[8..10].parse().unwrap());
            let diff = (days_from_civil(y, m, dd) - days_from_civil(y0, m0, d0)).abs();
            assert!((1..=30).contains(&diff), "{d} -> {out}");
        }
        assert!(e().date("not a date", 30).is_none());
        assert!(e().date("2023-02-29", 30).is_none());
    }

    #[test]
    fn civil_roundtrip() {
        for z in [-800000, -1, 0, 1, 11016, 19782, 2932896] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
    }

    #[test]
    fn scrub_keeps_text() {
        let t = "Customer ana.lima@mail.com called from +1 415-555-2671 about card 4111 1111 1111 1111.";
        let s = e().scrub(t);
        assert!(s.starts_with("Customer ") && s.contains(" called from +1 ") && s.contains(" about card 9"), "{s}");
        assert!(!s.contains("ana.lima") && !s.contains("4111"));
        assert!(detect::find_embedded(&s).iter().all(|m| detect::is_known_fake(m.kind, &s[m.start..m.end])), "{s}");
    }

    #[test]
    fn misc_transformers() {
        assert_eq!(val(e().apply(&Transform::Null, "x")), "<null>");
        assert_eq!(val(e().apply(&Transform::Keep, "x")), "<unchanged>");
        assert_eq!(val(e().apply(&Transform::parse("redact:***").unwrap(), "x")), "***");
        let u = val(e().apply(&Transform::Uuid, "42"));
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        let d = e().digits("10000000146");
        assert_eq!(d.len(), 11);
        assert!(!detect::is_tckn(&d));
        assert_eq!(val(e().apply(&Transform::Geo, "41.0082376")), "41.0");
        assert!(val(e().apply(&Transform::Token, "abc")).starts_with("veil_"));
        assert!(Transform::parse("bogus").is_err());
        assert_eq!(Transform::parse("date:7").unwrap(), Transform::Date { max_days: 7 });
        let n = val(e().apply(&Transform::Name, "Real Person"));
        assert!(detect::looks_like_name(&n), "{n}");
    }
}
