//! Minimal `{placeholder}` expansion used by address rewrites and bridges.
//!
//! Deliberately tiny: no expressions, no functions, no formatting. Only named
//! substitutions. An unknown placeholder is left untouched so the user can see
//! the mistake in the log instead of getting a silently empty address.

/// Replace every `{name}` present in `vars`.
pub fn expand(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        match vars.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => out.push_str(value),
            None => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }

    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vec<(&'static str, String)> {
        vec![("ch", "3".to_string()), ("val", "0.5".to_string())]
    }

    #[test]
    fn substitutes_named_placeholders() {
        assert_eq!(expand("/fader/{ch}", &vars()), "/fader/3");
        assert_eq!(expand("/x/{ch}/{val}", &vars()), "/x/3/0.5");
    }

    #[test]
    fn leaves_unknown_placeholders_visible() {
        assert_eq!(expand("/{nope}/x", &vars()), "/{nope}/x");
    }

    #[test]
    fn handles_unterminated_braces() {
        assert_eq!(expand("/x/{ch", &vars()), "/x/{ch");
        assert_eq!(expand("/x/}", &vars()), "/x/}");
    }

    #[test]
    fn empty_template_is_empty() {
        assert_eq!(expand("", &vars()), "");
        assert_eq!(expand("nessun placeholder", &vars()), "nessun placeholder");
    }
}
