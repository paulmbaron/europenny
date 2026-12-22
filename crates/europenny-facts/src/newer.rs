//! What is said when a file europenny keeps was written by a newer version:
//! an open chat still runs the older program after an update.

/// The plain words of every such refusal. `europenny-bank`, which depends
/// on no other crate, holds the same text.
pub const NEWER_VERSION: &str = "this was written by a newer europenny; restart this chat, and if that does not help say \"update europenny\"";

/// True when `why`, the reason a strict parser gives, is a field it does
/// not know: what a newer version adds. Text quoted from the file does not
/// count. A pure decision.
pub fn is_unknown_field(why: &str) -> bool {
    why.lines()
        .flat_map(|l| l.split(": "))
        .any(|part| part.starts_with("unknown field `"))
}

/// The refusal of `file`: the plain words, then the detail, without the
/// parser's list of the fields it does know.
pub fn newer_version(file: &str, detail: &str) -> String {
    let detail = detail.split(", expected ").next().unwrap_or(detail);
    format!("{file}: {NEWER_VERSION} ({})", crate::one_line(detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_field_the_parser_does_not_know_is_newer() {
        for yes in [
            "unknown field `x`, expected `a` or `b`",
            "line 4: the record d-1 is not complete: unknown field `x`",
            "TOML parse error at line 1\n  |\nunknown field `x`, expected `a`",
        ] {
            assert!(is_unknown_field(yes), "{yes}");
        }
        for no in [
            "missing field `x`",
            "unknown variant `x`, expected `a`",
            "invalid type: string \"unknown field `x`\", expected u32",
        ] {
            assert!(!is_unknown_field(no), "{no}");
        }
        assert_eq!(
            newer_version(
                "f.md",
                "line 2: unknown field `x`, expected one of `a`, `b`"
            ),
            format!("f.md: {NEWER_VERSION} (line 2: unknown field `x`)")
        );
    }
}
