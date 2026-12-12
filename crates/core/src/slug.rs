//! File-system friendly names.

/// Lowercase ASCII slug: letters/digits joined by `-`. Never empty.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        let c = deunicode_char(ch);
        for c in c.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c.to_ascii_lowercase());
                dash = false;
            } else if !dash && !out.is_empty() {
                out.push('-');
                dash = true;
            }
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "untitled".into() } else { out.chars().take(60).collect() }
}

/// Very small transliteration for common accented Latin letters (incl. Vietnamese).
fn deunicode_char(c: char) -> String {
    const MAP: &[(&str, char)] = &[
        ("àáạảãâầấậẩẫăằắặẳẵ", 'a'),
        ("èéẹẻẽêềếệểễ", 'e'),
        ("ìíịỉĩ", 'i'),
        ("òóọỏõôồốộổỗơờớợởỡ", 'o'),
        ("ùúụủũưừứựửữ", 'u'),
        ("ỳýỵỷỹ", 'y'),
        ("đ", 'd'),
        ("ÀÁẠẢÃÂẦẤẬẨẪĂẰẮẶẲẴ", 'a'),
        ("ÈÉẸẺẼÊỀẾỆỂỄ", 'e'),
        ("ÌÍỊỈĨ", 'i'),
        ("ÒÓỌỎÕÔỒỐỘỔỖƠỜỚỢỞỠ", 'o'),
        ("ÙÚỤỦŨƯỪỨỰỬỮ", 'u'),
        ("ỲÝỴỶỸ", 'y'),
        ("Đ", 'd'),
        ("çÇ", 'c'),
        ("ñÑ", 'n'),
        ("äÄ", 'a'),
        ("öÖ", 'o'),
        ("üÜ", 'u'),
        ("ß", 's'),
    ];
    if c.is_ascii() {
        return c.to_string();
    }
    for (set, rep) in MAP {
        if set.contains(c) {
            return rep.to_string();
        }
    }
    String::from(" ")
}

/// `base`, or `base-2`, `base-3`, ... until `taken` returns false.
pub fn unique(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base}-{i}")).find(|c| !taken(c)).unwrap()
}

/// Whether `name` is `base` or `base-N`.
pub fn matches_base(name: &str, base: &str) -> bool {
    name == base
        || name
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Get User (v2)!"), "get-user-v2");
        assert_eq!(slugify("Đăng nhập người dùng"), "dang-nhap-nguoi-dung");
        assert_eq!(slugify("   "), "untitled");
        assert_eq!(unique("a", |n| n == "a" || n == "a-2"), "a-3");
        assert!(matches_base("a-12", "a"));
        assert!(!matches_base("ab", "a"));
    }
}
