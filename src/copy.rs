//! PostgreSQL COPY text format (the format `pg_dump` writes by default): one row per
//! line, columns separated by tabs, `\N` for NULL and backslash escapes for control
//! characters. See the PostgreSQL docs, "COPY: Text Format".

/// Split a row (without its line ending) into field byte ranges.
pub fn split_fields(row: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &b) in row.iter().enumerate() {
        if b == b'\t' {
            out.push((start, i));
            start = i + 1;
        }
    }
    out.push((start, row.len()));
    out
}

/// Decode one field. `None` means SQL NULL.
pub fn decode(field: &[u8]) -> Option<Vec<u8>> {
    if field == b"\\N" {
        return None;
    }
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        let b = field[i];
        if b != b'\\' || i + 1 >= field.len() {
            out.push(b);
            i += 1;
            continue;
        }
        let n = field[i + 1];
        i += 2;
        match n {
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(11),
            b'0'..=b'7' => {
                let mut v = (n - b'0') as u32;
                let mut k = 0;
                while k < 2 && i < field.len() && (b'0'..=b'7').contains(&field[i]) {
                    v = v * 8 + (field[i] - b'0') as u32;
                    i += 1;
                    k += 1;
                }
                out.push(v as u8);
            }
            b'x' => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 2 && i < field.len() && field[i].is_ascii_hexdigit() {
                    v = v * 16 + (field[i] as char).to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                if k == 0 {
                    out.push(b'x');
                } else {
                    out.push(v as u8);
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Encode a value for a COPY text field.
pub fn encode(val: Option<&[u8]>) -> Vec<u8> {
    let val = match val {
        None => return b"\\N".to_vec(),
        Some(v) => v,
    };
    let mut out = Vec::with_capacity(val.len());
    for &b in val {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            8 => out.extend_from_slice(b"\\b"),
            12 => out.extend_from_slice(b"\\f"),
            11 => out.extend_from_slice(b"\\v"),
            _ => out.push(b),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_nulls() {
        let row = b"1\tann@x.io\t\\N\t";
        let f = split_fields(row);
        assert_eq!(f.len(), 4);
        assert_eq!(decode(&row[f[1].0..f[1].1]).unwrap(), b"ann@x.io");
        assert_eq!(decode(&row[f[2].0..f[2].1]), None);
        assert_eq!(decode(&row[f[3].0..f[3].1]).unwrap(), b"");
    }

    #[test]
    fn escapes_roundtrip() {
        let raw: &[u8] = b"tab\there\nnew \\ back \x08\x0c\x0b\r";
        let enc = encode(Some(raw));
        assert!(!enc.contains(&b'\t') && !enc.contains(&b'\n'));
        assert_eq!(decode(&enc).unwrap(), raw);
        assert_eq!(decode(b"\\101\\x42\\q").unwrap(), b"ABq");
        assert_eq!(encode(None), b"\\N");
    }
}
