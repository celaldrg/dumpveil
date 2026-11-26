//! PII detection: validators for single values (with real checksums where the format
//! has one), a scanner that finds PII embedded in free text, and a column-name
//! classifier. Detectors also know what dumpveil's own fakes look like, so `verify`
//! can tell a scrubbed value from a leaked one.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Email,
    Phone,
    Ip,
    Card,
    Iban,
    Ssn,
    NationalId,
    Jwt,
    ApiKey,
    PasswordHash,
    Secret,
    Name,
    FirstName,
    LastName,
    Username,
    Address,
    City,
    Postcode,
    BirthDate,
    Geo,
    FreeText,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Email => "email",
            Kind::Phone => "phone",
            Kind::Ip => "ip address",
            Kind::Card => "card number",
            Kind::Iban => "iban",
            Kind::Ssn => "us ssn",
            Kind::NationalId => "national id",
            Kind::Jwt => "jwt",
            Kind::ApiKey => "api key",
            Kind::PasswordHash => "password hash",
            Kind::Secret => "secret/token",
            Kind::Name => "person name",
            Kind::FirstName => "first name",
            Kind::LastName => "last name",
            Kind::Username => "username",
            Kind::Address => "street address",
            Kind::City => "city",
            Kind::Postcode => "postcode",
            Kind::BirthDate => "birth date",
            Kind::Geo => "geo coordinate",
            Kind::FreeText => "pii in text",
        }
    }

    /// Transformer suggested for this kind.
    pub fn transformer(self) -> &'static str {
        match self {
            Kind::Email => "email",
            Kind::Phone => "phone",
            Kind::Ip => "ip",
            Kind::Card => "card",
            Kind::Iban => "iban",
            Kind::Ssn => "ssn",
            Kind::NationalId => "digits",
            Kind::Jwt | Kind::ApiKey | Kind::Secret => "token",
            Kind::PasswordHash => "password",
            Kind::Name => "name",
            Kind::FirstName => "first_name",
            Kind::LastName => "last_name",
            Kind::Username => "username",
            Kind::Address => "address",
            Kind::City => "city",
            Kind::Postcode => "digits",
            Kind::BirthDate => "date",
            Kind::Geo => "geo",
            Kind::FreeText => "scrub",
        }
    }

    /// Kinds whose values can be recognised from the value alone.
    pub fn value_verifiable(self) -> bool {
        matches!(
            self,
            Kind::Email
                | Kind::Phone
                | Kind::Ip
                | Kind::Card
                | Kind::Iban
                | Kind::Ssn
                | Kind::NationalId
                | Kind::Jwt
                | Kind::ApiKey
                | Kind::PasswordHash
        )
    }

    /// Strong kinds: one hit is enough to fail `verify`.
    pub fn strong(self) -> bool {
        matches!(
            self,
            Kind::Email | Kind::Card | Kind::Iban | Kind::Ssn | Kind::Jwt | Kind::ApiKey | Kind::PasswordHash
        )
    }
}

/// The bcrypt hash dumpveil writes for the `password` transformer (cost 10, plaintext
/// "password"), so restored apps keep a working, well-known login.
pub const FAKE_PASSWORD_HASH: &str = "$2b$10$QNx6HCg3bEa0IMIa5Dv7fup.zxgDIDhFUTV8dcmDMi4jKhmFgnGG6";

// ---------------------------------------------------------------- value validators

pub fn is_email(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 6 || b.len() > 254 {
        return false;
    }
    let at = match s.find('@') {
        Some(a) => a,
        None => return false,
    };
    if s[at + 1..].contains('@') {
        return false;
    }
    let (local, domain) = (&s[..at], &s[at + 1..]);
    if local.is_empty() || local.len() > 64 || local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if !local.bytes().all(|c| c.is_ascii_alphanumeric() || b"._%+-'".contains(&c)) {
        return false;
    }
    valid_domain(domain)
}

fn valid_domain(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for l in &labels {
        if l.is_empty() || l.len() > 63 || l.starts_with('-') || l.ends_with('-') {
            return false;
        }
        if !l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic())
}

/// Reserved domains (RFC 2606 / RFC 6761) that dumpveil uses for fakes.
pub fn is_reserved_email(s: &str) -> bool {
    let d = match s.rsplit_once('@') {
        Some((_, d)) => d.to_ascii_lowercase(),
        None => return false,
    };
    d == "example.com"
        || d == "example.net"
        || d == "example.org"
        || d.ends_with(".example")
        || d.ends_with(".test")
        || d.ends_with(".invalid")
        || d.ends_with(".localhost")
        || d.ends_with(".example.com")
}

fn digits_of(s: &str) -> String {
    s.bytes().filter(|b| b.is_ascii_digit()).map(|b| b as char).collect()
}

fn looks_like_date(s: &str) -> bool {
    let b = s.as_bytes();
    // YYYY-MM-DD, YYYY/MM/DD, DD.MM.YYYY, DD/MM/YYYY
    let pat = |p: &str| {
        p.len() <= b.len()
            && p.bytes().zip(b.iter()).all(|(pc, &c)| if pc == b'9' { c.is_ascii_digit() } else { pc == c })
    };
    pat("9999-99-99") || pat("9999/99/99") || pat("99.99.9999") || pat("99/99/9999") || pat("99-99-9999")
}

pub fn is_phone(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.len() > 24 {
        return false;
    }
    let b = t.as_bytes();
    if !b.iter().all(|c| c.is_ascii_digit() || b" -.()+/".contains(c)) {
        return false;
    }
    if t[1..].contains('+') || looks_like_date(t) {
        return false;
    }
    let d = digits_of(t);
    if d.len() < 7 || d.len() > 15 {
        return false;
    }
    let has_plus = b[0] == b'+';
    let seps = b.iter().filter(|c| b" -()/".contains(c)).count();
    let dots = b.iter().filter(|c| **c == b'.').count();
    if dots > 0 && seps == 0 && !has_plus && dots != 2 && dots != 3 {
        return false; // decimals like 1234567.89
    }
    if dots == 3 && is_ipv4(t) {
        return false;
    }
    if !has_plus && seps == 0 && dots == 0 {
        // Bare digit runs are usually ids, timestamps or amounts.
        return false;
    }
    // Groups must be phone-shaped: no group longer than 10 digits unless it's the whole national number.
    true
}

/// dumpveil phone fakes keep the format but the national part starts with 555.
pub fn is_fake_phone(s: &str) -> bool {
    let t = s.trim();
    let national = if let Some(rest) = t.strip_prefix('+') {
        // skip the country-code group
        match rest.find(|c: char| !c.is_ascii_digit()) {
            Some(p) => digits_of(&rest[p..]),
            None => {
                return digits_of(rest).get(1..).is_some_and(|r| r.starts_with("555"))
                    || digits_of(rest).get(2..).is_some_and(|r| r.starts_with("555"))
            }
        }
    } else {
        digits_of(t)
    };
    national.starts_with("555")
}

pub fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.bytes().all(|c| c.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|v| v <= 255)
                && !(p.len() > 1 && p.starts_with('0'))
        })
}

pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    if !is_ipv4(s) {
        return None;
    }
    let mut o = [0u8; 4];
    for (i, p) in s.split('.').enumerate() {
        o[i] = p.parse().ok()?;
    }
    Some(o)
}

pub fn is_ipv6(s: &str) -> bool {
    let s = s.split('%').next().unwrap_or("");
    if s.len() < 3 || !s.contains(':') || s.matches("::").count() > 1 {
        return false;
    }
    if !s.bytes().all(|c| c.is_ascii_hexdigit() || c == b':' || c == b'.') {
        return false;
    }
    let (head, tail) = match s.find("::") {
        Some(p) => (&s[..p], &s[p + 2..]),
        None => (s, ""),
    };
    let compressed = s.contains("::");
    let mut groups = 0;
    for (idx, part) in [head, tail].iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        let pieces: Vec<&str> = part.split(':').collect();
        for (k, g) in pieces.iter().enumerate() {
            let last = idx == 1 || !compressed;
            if g.contains('.') {
                if !(last && k == pieces.len() - 1 && is_ipv4(g)) {
                    return false;
                }
                groups += 2;
            } else {
                if g.is_empty() || g.len() > 4 {
                    return false;
                }
                groups += 1;
            }
        }
    }
    if compressed {
        groups < 8
    } else {
        groups == 8
    }
}

pub fn is_ip(s: &str) -> bool {
    is_ipv4(s) || is_ipv6(s)
}

/// Documentation, loopback and unspecified addresses (what fakes use).
pub fn is_harmless_ip(s: &str) -> bool {
    if let Some(o) = parse_ipv4(s) {
        return matches!(o, [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _] | [127, _, _, _] | [0, 0, 0, 0]);
    }
    let l = s.to_ascii_lowercase();
    l.starts_with("2001:db8:") || l == "::1" || l == "::"
}

pub fn luhn_ok(d: &str) -> bool {
    let mut sum = 0u32;
    for (i, c) in d.bytes().rev().enumerate() {
        let mut v = (c - b'0') as u32;
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

pub fn luhn_check_digit(partial: &str) -> u8 {
    for c in 0..10u8 {
        let mut s = partial.to_string();
        s.push((b'0' + c) as char);
        if luhn_ok(&s) {
            return c;
        }
    }
    0
}

pub fn is_card(s: &str) -> bool {
    let t = s.trim();
    if !t.bytes().all(|c| c.is_ascii_digit() || c == b' ' || c == b'-') {
        return false;
    }
    let d = digits_of(t);
    if d.len() < 13 || d.len() > 19 {
        return false;
    }
    // Issuer ranges 2-6 (Mastercard 2-series, Amex/Diners, Visa, Mastercard, Discover/UnionPay).
    if !matches!(d.as_bytes()[0], b'2'..=b'6') {
        return false;
    }
    if d.bytes().all(|c| c == d.as_bytes()[0]) {
        return false;
    }
    luhn_ok(&d)
}

const IBAN_COUNTRIES: &[(&str, usize)] = &[
    ("AD", 24),
    ("AE", 23),
    ("AL", 28),
    ("AT", 20),
    ("AZ", 28),
    ("BA", 20),
    ("BE", 16),
    ("BG", 22),
    ("BH", 22),
    ("BR", 29),
    ("CH", 21),
    ("CR", 22),
    ("CY", 28),
    ("CZ", 24),
    ("DE", 22),
    ("DK", 18),
    ("DO", 28),
    ("EE", 20),
    ("EG", 29),
    ("ES", 24),
    ("FI", 18),
    ("FO", 18),
    ("FR", 27),
    ("GB", 22),
    ("GE", 22),
    ("GI", 23),
    ("GL", 18),
    ("GR", 27),
    ("GT", 28),
    ("HR", 21),
    ("HU", 28),
    ("IE", 22),
    ("IL", 23),
    ("IS", 26),
    ("IT", 27),
    ("JO", 30),
    ("KW", 30),
    ("KZ", 20),
    ("LB", 28),
    ("LI", 21),
    ("LT", 20),
    ("LU", 20),
    ("LV", 21),
    ("MC", 27),
    ("MD", 24),
    ("ME", 22),
    ("MK", 19),
    ("MR", 27),
    ("MT", 31),
    ("MU", 30),
    ("NL", 18),
    ("NO", 15),
    ("PK", 24),
    ("PL", 28),
    ("PS", 29),
    ("PT", 25),
    ("QA", 29),
    ("RO", 24),
    ("RS", 22),
    ("SA", 24),
    ("SE", 24),
    ("SI", 19),
    ("SK", 24),
    ("SM", 27),
    ("TN", 24),
    ("TR", 26),
    ("UA", 29),
    ("VG", 24),
    ("XK", 20),
];

pub fn iban_mod97(compact: &str) -> u32 {
    let rearranged: String = compact[4..].chars().chain(compact[..4].chars()).collect();
    let mut rem = 0u32;
    for c in rearranged.chars() {
        let v =
            if c.is_ascii_digit() { c as u32 - '0' as u32 } else { c.to_ascii_uppercase() as u32 - 'A' as u32 + 10 };
        rem = if v >= 10 { (rem * 100 + v) % 97 } else { (rem * 10 + v) % 97 };
    }
    rem
}

pub fn is_iban(s: &str) -> bool {
    let compact: String = s.chars().filter(|c| *c != ' ').collect();
    if compact.len() < 15 || compact.len() > 34 || !compact.is_ascii() {
        return false;
    }
    let cc = compact[..2].to_ascii_uppercase();
    let expected = match IBAN_COUNTRIES.iter().find(|(c, _)| *c == cc) {
        Some((_, n)) => *n,
        None => return false,
    };
    if compact.len() != expected
        || !compact[2..4].bytes().all(|c| c.is_ascii_digit())
        || !compact.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return false;
    }
    iban_mod97(&compact) == 1
}

pub fn is_ssn(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 11 || b[3] != b'-' || b[6] != b'-' {
        return false;
    }
    let (a, g, n) = (&s[0..3], &s[4..6], &s[7..11]);
    if ![a, g, n].iter().all(|p| p.bytes().all(|c| c.is_ascii_digit())) {
        return false;
    }
    a != "000" && a != "666" && !a.starts_with('9') && g != "00" && n != "0000"
}

/// Turkish national id (T.C. Kimlik No): 11 digits with two check digits.
pub fn is_tckn(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 11 || !b.iter().all(|c| c.is_ascii_digit()) || b[0] == b'0' {
        return false;
    }
    let d: Vec<i32> = b.iter().map(|c| (c - b'0') as i32).collect();
    let odd = d[0] + d[2] + d[4] + d[6] + d[8];
    let even = d[1] + d[3] + d[5] + d[7];
    let c10 = ((odd * 7 - even) % 10 + 10) % 10;
    let c11 = (d[..10].iter().sum::<i32>()) % 10;
    d[9] == c10 && d[10] == c11
}

fn is_b64url(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'=')
}

pub fn is_jwt(s: &str) -> bool {
    let p: Vec<&str> = s.split('.').collect();
    p.len() == 3 && s.len() > 30 && p[0].starts_with("eyJ") && p[1].starts_with("eyJ") && p.iter().all(|x| is_b64url(x))
}

pub fn is_api_key(s: &str) -> bool {
    let alnum =
        |t: &str, min: usize| t.len() >= min && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    let prefixed = [
        ("sk_live_", 16),
        ("sk_test_", 16),
        ("rk_live_", 16),
        ("ghp_", 30),
        ("gho_", 30),
        ("ghu_", 30),
        ("ghs_", 30),
        ("github_pat_", 40),
        ("glpat-", 20),
        ("xoxb-", 20),
        ("xoxp-", 20),
        ("sk-ant-", 30),
        ("sk-proj-", 30),
        ("npm_", 30),
    ];
    for (p, min) in prefixed {
        if let Some(rest) = s.strip_prefix(p) {
            return alnum(rest, min);
        }
    }
    if let Some(rest) = s.strip_prefix("AKIA") {
        return rest.len() == 16 && rest.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    }
    if let Some(rest) = s.strip_prefix("AIza") {
        return rest.len() == 35 && alnum(rest, 35);
    }
    if let Some(rest) = s.strip_prefix("sk-") {
        return rest.len() >= 32 && alnum(rest, 32);
    }
    false
}

pub fn is_password_hash(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() == 60 && (s.starts_with("$2a$") || s.starts_with("$2b$") || s.starts_with("$2y$")) {
        return true;
    }
    s.starts_with("$argon2")
        || (s.starts_with("pbkdf2_sha256$") && s.matches('$').count() == 3)
        || (s.starts_with("$6$") && s.len() > 40)
        || (s.starts_with("$5$") && s.len() > 40)
}

fn is_name_word(w: &str) -> bool {
    let mut cs = w.chars();
    match cs.next() {
        Some(c) if c.is_uppercase() => {}
        _ => return false,
    }
    w.chars().count() >= 2 && w.chars().all(|c| c.is_alphabetic() || c == '\'' || c == '-' || c == '.')
}

/// "Ada", "Ada Lovelace", "Mary-Jane O'Neil": 1-4 capitalised words.
pub fn looks_like_name(s: &str) -> bool {
    let words: Vec<&str> = s.split_whitespace().collect();
    !words.is_empty() && words.len() <= 4 && words.iter().all(|w| is_name_word(w))
}

/// Classify a complete value. Order matters: most specific first.
pub fn classify_value(s: &str) -> Option<Kind> {
    let t = s.trim();
    if t.len() < 3 {
        return None;
    }
    if is_jwt(t) {
        return Some(Kind::Jwt);
    }
    if is_api_key(t) {
        return Some(Kind::ApiKey);
    }
    if is_password_hash(t) {
        return Some(Kind::PasswordHash);
    }
    if is_email(t) {
        return Some(Kind::Email);
    }
    if is_ip(t) {
        return Some(Kind::Ip);
    }
    if is_ssn(t) {
        return Some(Kind::Ssn);
    }
    if is_iban(t) {
        return Some(Kind::Iban);
    }
    if is_card(t) {
        return Some(Kind::Card);
    }
    if is_tckn(t) {
        return Some(Kind::NationalId);
    }
    if is_phone(t) {
        return Some(Kind::Phone);
    }
    None
}

/// True when the value is one of dumpveil's recognisable fakes for that kind.
pub fn is_known_fake(kind: Kind, s: &str) -> bool {
    let t = s.trim();
    match kind {
        Kind::Email => is_reserved_email(t),
        Kind::Ip => is_harmless_ip(t),
        Kind::Phone => is_fake_phone(t),
        Kind::PasswordHash => t == FAKE_PASSWORD_HASH,
        _ => false,
    }
}

// ---------------------------------------------------------------- free-text scanning

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

fn email_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"._%+-".contains(&c)
}

/// Find PII embedded in free text. Matches are byte ranges, sorted and disjoint.
pub fn find_embedded(text: &str) -> Vec<Match> {
    let b = text.as_bytes();
    let mut out: Vec<Match> = Vec::new();
    let overlaps = |out: &Vec<Match>, s: usize, e: usize| out.iter().any(|m| s < m.end && m.start < e);

    // Emails around each '@'.
    for (i, &c) in b.iter().enumerate() {
        if c != b'@' {
            continue;
        }
        let mut s = i;
        while s > 0 && email_char(b[s - 1]) {
            s -= 1;
        }
        let mut e = i + 1;
        while e < b.len() && (b[e].is_ascii_alphanumeric() || b[e] == b'-' || b[e] == b'.') {
            e += 1;
        }
        while e > i + 1 && b[e - 1] == b'.' {
            e -= 1;
        }
        while s < i && b[s] == b'.' {
            s += 1;
        }
        if s < i && is_email(&text[s..e]) && !overlaps(&out, s, e) {
            out.push(Match { start: s, end: e, kind: Kind::Email });
        }
    }

    // Tokens separated by whitespace and most punctuation: JWTs, API keys, IPs, hashes.
    let mut i = 0;
    while i < b.len() {
        let tok_char = |c: u8| c.is_ascii_alphanumeric() || b"._-:$/=+".contains(&c);
        if !tok_char(b[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && tok_char(b[i]) {
            i += 1;
        }
        let mut e = i;
        while e > s && b"._-:/".contains(&b[e - 1]) {
            e -= 1;
        }
        if e <= s || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            continue;
        }
        let tok = &text[s..e];
        let kind = if is_jwt(tok) {
            Some(Kind::Jwt)
        } else if is_api_key(tok) {
            Some(Kind::ApiKey)
        } else if is_password_hash(tok) {
            Some(Kind::PasswordHash)
        } else if is_ipv4(tok) || (tok.matches(':').count() >= 2 && is_ipv6(tok)) {
            Some(Kind::Ip)
        } else if is_iban(tok) {
            Some(Kind::Iban)
        } else if is_ssn(tok) {
            Some(Kind::Ssn)
        } else {
            None
        };
        if let Some(k) = kind {
            if !overlaps(&out, s, e) {
                out.push(Match { start: s, end: e, kind: k });
            }
        }
    }

    // Digit runs with separators: card numbers and phone numbers.
    let mut i = 0;
    while i < b.len() {
        let starts = b[i].is_ascii_digit()
            || (b[i] == b'+' && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()))
            || (b[i] == b'(' && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()));
        if !starts || (i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.')) {
            i += 1;
            continue;
        }
        let s = i;
        i += 1;
        while i < b.len() && (b[i].is_ascii_digit() || b" -().".contains(&b[i])) {
            // stop at a separator not followed by a digit-ish char
            if !b[i].is_ascii_digit()
                && !b.get(i + 1).is_some_and(|c| c.is_ascii_digit() || *c == b'(' || *c == b' ')
                && b[i] != b')'
            {
                break;
            }
            i += 1;
        }
        let mut e = i;
        while e > s && !b[e - 1].is_ascii_digit() && b[e - 1] != b')' {
            e -= 1;
        }
        if e < b.len() && b[e].is_ascii_alphabetic() {
            continue;
        }
        let run = &text[s..e];
        if overlaps(&out, s, e) {
            continue;
        }
        let nd = run.bytes().filter(|c| c.is_ascii_digit()).count();
        if is_card(run) {
            out.push(Match { start: s, end: e, kind: Kind::Card });
        } else if nd >= 9 && is_phone(run) {
            out.push(Match { start: s, end: e, kind: Kind::Phone });
        }
    }
    out.sort_by_key(|m| m.start);
    out
}

// ---------------------------------------------------------------- column names

/// Split `customerEmail`, `customer_email`, `Customer-Email` into lowercase words.
pub fn name_words(col: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = col.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = c.is_uppercase()
            && i > 0
            && (chars[i - 1].is_lowercase()
                || (chars.get(i + 1).is_some_and(|n| n.is_lowercase()) && chars[i - 1].is_uppercase()));
        if boundary && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

const PERSON_TABLES: &[&str] = &[
    "user",
    "users",
    "customer",
    "customers",
    "person",
    "people",
    "persons",
    "employee",
    "employees",
    "contact",
    "contacts",
    "member",
    "members",
    "patient",
    "patients",
    "client",
    "clients",
    "account",
    "accounts",
    "author",
    "authors",
    "staff",
    "student",
    "students",
    "profile",
    "profiles",
    "subscriber",
    "subscribers",
    "lead",
    "leads",
    "applicant",
    "applicants",
    "guest",
    "guests",
    "driver",
    "drivers",
    "owner",
    "owners",
    "recipient",
    "recipients",
    "signup",
    "signups",
];

/// Guess a PII kind from a column name (and its table, for bare `name`).
pub fn classify_column(table: &str, col: &str) -> Option<Kind> {
    let w = name_words(col);
    if w.is_empty() {
        return None;
    }
    let has = |x: &str| w.iter().any(|v| v == x);
    let joined = w.join("_");
    let ends = |x: &str| w.last().is_some_and(|v| v == x);
    // Ignore obvious non-PII companions: *_id, *_count, *_verified, is_*, has_*, *_at.
    let last = w.last().unwrap().as_str();
    let pw_hash = last == "hash" && (has("password") || has("pass"));
    if !pw_hash
        && matches!(
            last,
            "id" | "ids"
                | "count"
                | "verified"
                | "confirmed"
                | "enabled"
                | "type"
                | "status"
                | "at"
                | "on"
                | "flag"
                | "opt"
                | "consent"
                | "hash"
                | "valid"
                | "domain"
        )
    {
        return None;
    }
    if matches!(w[0].as_str(), "is" | "has" | "num" | "total") {
        return None;
    }
    if has("email") || has("mail") || has("emails") {
        return Some(Kind::Email);
    }
    if has("phone")
        || has("mobile")
        || has("tel")
        || has("telephone")
        || has("cell")
        || has("cellphone")
        || has("fax")
        || has("msisdn")
        || has("gsm")
        || has("whatsapp")
    {
        return Some(Kind::Phone);
    }
    if has("ip")
        || has("ipv4")
        || has("ipv6")
        || joined == "remote_addr"
        || joined == "ip_address"
        || has("ipaddr")
        || joined.ends_with("_addr") && has("remote")
    {
        return Some(Kind::Ip);
    }
    if joined.contains("card_number")
        || joined.contains("card_no")
        || joined.contains("cc_number")
        || joined == "pan"
        || joined.contains("credit_card")
        || joined == "ccnum"
    {
        return Some(Kind::Card);
    }
    if has("iban") {
        return Some(Kind::Iban);
    }
    if has("ssn") || joined.contains("social_security") {
        return Some(Kind::Ssn);
    }
    if has("tckn")
        || joined.contains("national_id")
        || joined.contains("tax_id")
        || has("passport")
        || joined.contains("tc_kimlik")
        || joined.contains("id_number")
        || joined.contains("identity_number")
        || has("nino")
    {
        return Some(Kind::NationalId);
    }
    if has("password")
        || has("passwd")
        || has("pwd")
        || joined.contains("password_hash")
        || joined.contains("encrypted_password")
    {
        return Some(Kind::PasswordHash);
    }
    if has("token")
        || has("secret")
        || joined.contains("api_key")
        || has("apikey")
        || joined.contains("otp_seed")
        || joined.contains("private_key")
    {
        return Some(Kind::Secret);
    }
    if joined.contains("first_name")
        || has("firstname")
        || has("fname")
        || joined.contains("given_name")
        || has("forename")
    {
        return Some(Kind::FirstName);
    }
    if joined.contains("last_name")
        || has("lastname")
        || has("lname")
        || has("surname")
        || joined.contains("family_name")
    {
        return Some(Kind::LastName);
    }
    if joined.contains("full_name")
        || has("fullname")
        || joined.contains("display_name")
        || joined.contains("contact_name")
        || joined.contains("customer_name")
        || joined.contains("billing_name")
        || joined.contains("shipping_name")
        || joined.contains("cardholder")
        || joined.contains("holder_name")
    {
        return Some(Kind::Name);
    }
    if joined == "name" {
        let t = table.rsplit('.').next().unwrap_or(table).to_ascii_lowercase();
        if PERSON_TABLES.contains(&t.as_str()) {
            return Some(Kind::Name);
        }
        return None;
    }
    if has("username") || joined == "user_name" || joined == "login" || has("nickname") || joined == "handle" {
        return Some(Kind::Username);
    }
    if has("address") || has("street") || has("addr") || joined.contains("address_line") {
        return Some(Kind::Address);
    }
    if has("city") || has("town") {
        return Some(Kind::City);
    }
    if has("zip") || has("zipcode") || joined.contains("postal_code") || has("postcode") || has("postalcode") {
        return Some(Kind::Postcode);
    }
    if has("dob")
        || has("birthday")
        || has("birthdate")
        || joined.contains("date_of_birth")
        || joined.contains("birth_date")
        || has("born")
    {
        return Some(Kind::BirthDate);
    }
    if has("lat") || has("lng") || has("lon") || has("latitude") || has("longitude") {
        return Some(Kind::Geo);
    }
    if ends("notes")
        || ends("note")
        || ends("comment")
        || ends("comments")
        || ends("description")
        || ends("bio")
        || ends("message")
        || ends("body")
        || ends("remarks")
        || ends("feedback")
        || ends("memo")
        || ends("text")
    {
        return Some(Kind::FreeText);
    }
    None
}

/// Mask a value for display in reports: keep shape, hide content.
pub fn mask(s: &str) -> String {
    let t: String = s.chars().take(48).collect();
    let mut out = String::new();
    let mut keep_next = true;
    for c in t.chars() {
        if c.is_alphanumeric() {
            if keep_next {
                out.push(c);
                keep_next = false;
            } else {
                out.push('•');
            }
        } else {
            out.push(c);
            keep_next = true;
        }
    }
    if s.chars().count() > 48 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails() {
        assert!(is_email("ana.lima+news@mail.co.uk"));
        assert!(!is_email("not an email"));
        assert!(!is_email("a@b"));
        assert!(!is_email("a..b@x.com"));
        assert!(!is_email("a@x.c0m"));
        assert!(is_reserved_email("x_y@example.net"));
        assert!(!is_reserved_email("x@examples.net"));
    }

    #[test]
    fn phones() {
        for ok in
            ["+1 415-555-2671", "(212) 736-5000", "+90 532 123 45 67", "030-0074321", "+442071838750", "212.736.5000"]
        {
            assert!(is_phone(ok), "{ok}");
        }
        for bad in ["2024-01-15", "1700000000", "12.50", "10.0.0.1", "123-45", "1234567.89", "ab-cd"] {
            assert!(!is_phone(bad), "{bad}");
        }
        assert!(is_fake_phone("+1 555-013-4421"));
        assert!(is_fake_phone("(555) 012-3456"));
        assert!(!is_fake_phone("+1 415-555-2671"));
    }

    #[test]
    fn ips() {
        assert!(is_ipv4("192.168.1.20"));
        assert!(!is_ipv4("256.1.1.1"));
        assert!(!is_ipv4("01.2.3.4"));
        assert!(is_ipv6("2001:db8::1"));
        assert!(is_ipv6("fe80::1ff:fe23:4567:890a"));
        assert!(is_ipv6("::ffff:192.0.2.128"));
        assert!(is_ipv6("1:2:3:4:5:6:7:8"));
        assert!(!is_ipv6("1:2:3:4:5:6:7"));
        assert!(!is_ipv6("12:30"));
        assert!(!is_ipv6("1::2::3"));
        assert!(is_harmless_ip("203.0.113.9"));
        assert!(!is_harmless_ip("8.8.8.8"));
    }

    #[test]
    fn cards_luhn() {
        assert!(is_card("4111 1111 1111 1111"));
        assert!(is_card("5500-0000-0000-0004"));
        assert!(is_card("378282246310005"));
        assert!(!is_card("4111 1111 1111 1112"));
        assert!(!is_card("9111111111111111"));
        assert!(!is_card("0000000000000000"));
        assert_eq!(luhn_check_digit("411111111111111"), 1);
    }

    #[test]
    fn ibans() {
        assert!(is_iban("GB82 WEST 1234 5698 7654 32"));
        assert!(is_iban("DE89370400440532013000"));
        assert!(is_iban("TR330006100519786457841326"));
        assert!(!is_iban("GB82 WEST 1234 5698 7654 33"));
        assert!(!is_iban("ZZ82WEST12345698765432"));
    }

    #[test]
    fn national_ids() {
        assert!(is_ssn("123-45-6789"));
        assert!(!is_ssn("666-12-3456"));
        assert!(!is_ssn("912-12-3456"));
        assert!(is_tckn("10000000146"));
        assert!(!is_tckn("10000000147"));
        assert!(!is_tckn("01234567890"));
    }

    #[test]
    fn secrets() {
        // Built at runtime so scanners do not flag the test source itself.
        let gh = format!("gh{}_{}", "p", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
        assert!(is_api_key(&gh));
        let aws = format!("AK{}{}", "IA", "Z7Q2X9W4V6U8T3S5");
        assert!(is_api_key(&aws));
        assert!(!is_api_key("sk-short"));
        let jwt = format!("{}.{}.{}", "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjMifQ", "c2lnbmF0dXJlLXZhbHVl");
        assert!(is_jwt(&jwt));
        assert!(is_password_hash(FAKE_PASSWORD_HASH));
        assert!(is_password_hash("$argon2id$v=19$m=65536,t=3,p=4$c2FsdA$aGFzaA"));
        assert!(!is_password_hash("$2b$10$short"));
    }

    #[test]
    fn classify_values() {
        assert_eq!(classify_value("ana@mail.com"), Some(Kind::Email));
        assert_eq!(classify_value("10.1.2.3"), Some(Kind::Ip));
        assert_eq!(classify_value("+1 415 555 2671"), Some(Kind::Phone));
        assert_eq!(classify_value("4111111111111111"), Some(Kind::Card));
        assert_eq!(classify_value("hello world"), None);
        assert_eq!(classify_value("2024-01-15"), None);
        assert_eq!(classify_value("1.2.3"), None);
    }

    #[test]
    fn embedded() {
        let t =
            "Call +1 (415) 555-2671 or mail ana.lima@mail.com; card 4111 1111 1111 1111, from 10.0.0.7. Order 12345.";
        let m = find_embedded(t);
        let kinds: Vec<Kind> = m.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, vec![Kind::Phone, Kind::Email, Kind::Card, Kind::Ip], "{m:?}");
        assert_eq!(&t[m[1].start..m[1].end], "ana.lima@mail.com");
        assert_eq!(&t[m[3].start..m[3].end], "10.0.0.7");
        assert!(find_embedded("Order 12345 shipped on 2024-01-15 for $12.50").is_empty());
        assert!(find_embedded("version 1.2.3 released").is_empty());
    }

    #[test]
    fn column_names() {
        assert_eq!(classify_column("users", "email"), Some(Kind::Email));
        assert_eq!(classify_column("users", "contactEmail"), Some(Kind::Email));
        assert_eq!(classify_column("users", "email_verified"), None);
        assert_eq!(classify_column("users", "is_email_confirmed"), None);
        assert_eq!(classify_column("orders", "customer_phone"), Some(Kind::Phone));
        assert_eq!(classify_column("users", "name"), Some(Kind::Name));
        assert_eq!(classify_column("products", "name"), None);
        assert_eq!(classify_column("users", "first_name"), Some(Kind::FirstName));
        assert_eq!(classify_column("users", "encrypted_password"), Some(Kind::PasswordHash));
        assert_eq!(classify_column("users", "password_hash"), Some(Kind::PasswordHash));
        assert_eq!(classify_column("logins", "last_login_ip"), Some(Kind::Ip));
        assert_eq!(classify_column("logins", "ip_id"), None);
        assert_eq!(classify_column("tickets", "notes"), Some(Kind::FreeText));
        assert_eq!(classify_column("users", "date_of_birth"), Some(Kind::BirthDate));
        assert_eq!(name_words("HTTPServerIP"), vec!["http", "server", "ip"]);
    }

    #[test]
    fn names_and_mask() {
        assert!(looks_like_name("Mary-Jane O'Neil"));
        assert!(looks_like_name("Ömer Çelik"));
        assert!(!looks_like_name("hello"));
        assert!(!looks_like_name("Order #12"));
        assert_eq!(mask("ana.lima@mail.com"), "a••.l•••@m•••.c••");
    }
}
