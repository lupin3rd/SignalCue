//! Pattern matching.
//!
//! Two dialects, one implementation:
//!
//! - [`osc_match`] follows the OSC 1.0 address pattern rules: `?`, `*`, `[abc]`,
//!   `[a-z]`, `[!abc]` and `{foo,bar}` alternatives. `?`, `*` and character
//!   classes never match `/`, as required by the specification.
//! - [`glob_match`] is the simpler syntax used for source identifiers, where
//!   `*` matches anything (including `/` and `:`).
//!
//! Both are byte-wise: patterns are ASCII by construction, and byte comparison
//! cannot split a multi-byte UTF-8 character in a harmful way since we never
//! build string slices.

/// Match an OSC 1.0 address pattern against a concrete address.
pub fn osc_match(pattern: &str, addr: &str) -> bool {
    match_bytes(pattern.as_bytes(), addr.as_bytes(), true)
}

/// Match a simple glob (`*`, `?`) against an identifier.
pub fn glob_match(pattern: &str, value: &str) -> bool {
    match_bytes(pattern.as_bytes(), value.as_bytes(), false)
}

fn match_bytes(p: &[u8], s: &[u8], osc: bool) -> bool {
    if p.is_empty() {
        return s.is_empty();
    }

    match p[0] {
        b'?' => !s.is_empty() && !(osc && s[0] == b'/') && match_bytes(&p[1..], &s[1..], osc),
        b'*' => {
            // `**` is a SignalCue extension: it also crosses `/`, so that a
            // single rule can cover a whole subtree (`/mixer/**`).
            let cross = p.get(1) == Some(&b'*');
            let next = if cross { &p[2..] } else { &p[1..] };

            let mut i = 0;
            loop {
                if match_bytes(next, &s[i..], osc) {
                    return true;
                }
                if i >= s.len() {
                    return false;
                }
                if osc && !cross && s[i] == b'/' {
                    return false;
                }
                i += 1;
            }
        }
        b'[' if osc => class(p, s, osc),
        b'{' if osc => alternation(p, s, osc),
        c => !s.is_empty() && s[0] == c && match_bytes(&p[1..], &s[1..], osc),
    }
}

fn class(p: &[u8], s: &[u8], osc: bool) -> bool {
    let Some(end) = p.iter().position(|&b| b == b']') else {
        // Unterminated class: treat '[' literally rather than panicking.
        return !s.is_empty() && s[0] == b'[' && match_bytes(&p[1..], &s[1..], osc);
    };
    let body = &p[1..end];
    let rest = &p[end + 1..];

    if s.is_empty() {
        return false;
    }
    let c = s[0];
    if osc && c == b'/' {
        return false;
    }

    let (negated, items) = match body.first() {
        Some(b'!') | Some(b'^') => (true, &body[1..]),
        _ => (false, body),
    };

    let mut hit = false;
    let mut i = 0;
    while i < items.len() {
        if i + 2 < items.len() && items[i + 1] == b'-' {
            if c >= items[i] && c <= items[i + 2] {
                hit = true;
            }
            i += 3;
        } else {
            if c == items[i] {
                hit = true;
            }
            i += 1;
        }
    }

    hit != negated && match_bytes(rest, &s[1..], osc)
}

fn alternation(p: &[u8], s: &[u8], osc: bool) -> bool {
    let Some(end) = p.iter().position(|&b| b == b'}') else {
        return !s.is_empty() && s[0] == b'{' && match_bytes(&p[1..], &s[1..], osc);
    };
    let body = &p[1..end];
    let rest = &p[end + 1..];

    for alternative in body.split(|&b| b == b',') {
        let mut candidate = Vec::with_capacity(alternative.len() + rest.len());
        candidate.extend_from_slice(alternative);
        candidate.extend_from_slice(rest);
        if match_bytes(&candidate, s, osc) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_patterns_match_exactly() {
        assert!(osc_match("/mixer/1/fader", "/mixer/1/fader"));
        assert!(!osc_match("/mixer/1/fader", "/mixer/1/fader2"));
        assert!(!osc_match("/mixer/1", "/mixer/1/fader"));
    }

    #[test]
    fn star_does_not_cross_slashes() {
        assert!(osc_match("/mixer/*/fader", "/mixer/1/fader"));
        assert!(osc_match("/mixer/*/fader", "/mixer/any/fader"));
        assert!(!osc_match("/mixer/*/fader", "/mixer/1/2/fader"));
        assert!(osc_match("/mixer/**", "/mixer/1/2/fader"));
    }

    #[test]
    fn double_star_crosses_slashes_as_an_extension() {
        assert!(osc_match("/mixer/**", "/mixer/1/2/fader"));
        assert!(osc_match("/mixer/**", "/mixer/"));
        assert!(!osc_match("/mixer/**", "/video/1"));
        assert!(osc_match("**", "/anything/at/all"));
    }

    #[test]
    fn star_matches_empty() {
        assert!(osc_match("/mixer/*", "/mixer/"));
        assert!(osc_match("*", ""));
    }

    #[test]
    fn question_mark_matches_one_non_slash_character() {
        assert!(osc_match("/ch?", "/ch1"));
        assert!(!osc_match("/ch?", "/ch12"));
        assert!(!osc_match("/ch?", "/ch/"));
    }

    #[test]
    fn character_classes_and_ranges() {
        assert!(osc_match("/ch[1-8]", "/ch5"));
        assert!(!osc_match("/ch[1-8]", "/ch9"));
        assert!(osc_match("/ch[!1-8]", "/ch9"));
        assert!(osc_match("/ch[abc]", "/chb"));
        assert!(!osc_match("/ch[abc]", "/chd"));
    }

    #[test]
    fn alternation_expands() {
        assert!(osc_match("/{mixer,master}/vol", "/mixer/vol"));
        assert!(osc_match("/{mixer,master}/vol", "/master/vol"));
        assert!(!osc_match("/{mixer,master}/vol", "/other/vol"));
    }

    #[test]
    fn unterminated_constructs_do_not_panic() {
        for p in ["[", "[a", "{", "{a", "*[", "{a,"] {
            let _ = osc_match(p, "/anything");
        }
    }

    #[test]
    fn glob_matches_identifiers() {
        assert!(glob_match("midi-*", "midi-keys"));
        assert!(glob_match("*", "osc-main"));
        assert!(!glob_match("midi-*", "osc-main"));
        assert!(glob_match("midi-?eys", "midi-keys"));
    }

    #[test]
    fn glob_star_crosses_colons_unlike_osc() {
        assert!(glob_match("14:*", "14:0"));
    }
}
