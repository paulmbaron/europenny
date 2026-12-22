//! What is said when a file europenny keeps was written by a newer version:
//! an open chat still runs the older program after an update.

/// The plain words of every such refusal. `europenny-bank`, which depends
/// on no other crate, holds the same text.
pub const NEWER_VERSION: &str = "this was written by a newer europenny; restart this chat, and if that does not help say \"update europenny\"";

/// True when `why`, the reason a strict parser gives, is a field it does
/// not know, a value it does not know in a field it does, or a block it
/// does not know: what a newer version adds to a file europenny writes itself. Text quoted from the
/// file does not count. A pure decision.
pub fn is_newer_data(why: &str) -> bool {
    why.lines().flat_map(|l| l.split(": ")).any(|part| {
        ["unknown field `", "unknown variant `", "unknown block `"]
            .iter()
            .any(|u| part.starts_with(u))
    })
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
    fn only_what_the_parser_does_not_know_is_newer() {
        for yes in [
            "unknown field `x`, expected `a` or `b`",
            "line 4: the record d-1 is not complete: unknown field `x`",
            "unknown variant `x`, expected `a`",
            "block 2: line 9: unknown block `later x`",
            "TOML parse error at line 1\n  |\nunknown field `x`, expected `a`",
        ] {
            assert!(is_newer_data(yes), "{yes}");
        }
        for no in [
            "missing field `x`",
            "invalid type: integer `5`, expected string",
            "invalid type: string \"unknown field `x`\", expected u32",
        ] {
            assert!(!is_newer_data(no), "{no}");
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
