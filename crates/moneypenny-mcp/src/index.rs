//! The index tools: index_guide, index_todo, index_check and index_write.
//!
//! The work is done by `moneypenny_intake`; this module parses the
//! arguments, applies the unattended profile's limit on index writes and
//! renders text or JSON. See docs/INDEX.md.

use moneypenny_intake::{
    DEFAULT_TODO_LIMIT, INDEX_GUIDE, IntakeError, TodoOptions, check_entry, index_todo, write_entry,
};
use serde::Deserialize;
use serde_json::json;

use crate::context::{Ctx, INDEX_RUN_LIMIT, ToolProfile};
use crate::intake::MAX_DRAFT_CHARS;
use crate::tools::{Format, ToolDef, format_of, schema, to_json};

/// Most files `index_todo` lists.
const MAX_TODO_LIMIT: usize = 200;

/// The index tools' definitions.
pub(crate) fn definitions() -> Vec<ToolDef> {
    let draft = json!({"type": "string", "maxLength": MAX_DRAFT_CHARS, "description": "The drafted entry: markdown with YAML frontmatter (see index_guide)."});
    vec![
        ToolDef {
            name: "index_guide",
            description: "How to index a file of the data folder that is not a fact sheet (a ledger, a note, a draft, a research folder): the procedure, the entry fields and an example. Read it once before the first index entry in a session.",
            input_schema: schema(json!({}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "index_todo",
            description: "What is left to index: how many files of the data folder are indexed, covered by a folder entry, skipped, stale (changed since their entry was written) or unindexed, per root; then the next files to do, stale first, then unindexed, grouped by folder with size and extension; what the walk could not see, and orphan entries whose file is gone. Changes only index stamps: an entry whose file was touched but whose content is unchanged gets its size, modified and indexed refreshed, with a run log line.",
            input_schema: schema(
                json!({
                    "root": {"type": "string", "maxLength": 256, "description": "Only this top-level folder."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_TODO_LIMIT, "description": "Most files listed; default 40."},
                    "verify": {"type": "boolean", "description": "Read and hash every indexed file instead of trusting size and modification time; in a cloud folder this downloads online-only files."},
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDef {
            name: "index_check",
            description: "Check an index entry draft with the same text index_write will get; writes nothing. Gives the verdict index_write will reach: field errors and limits, whether the path is in scope and exists, whether an entry would be replaced, and vocabulary notes on the facts.",
            input_schema: schema(json!({"draft": draft}), &["draft"]),
            read_only: true,
        },
        ToolDef {
            name: "index_write",
            description: "Write a checked index entry. Changes files: writes _moneypenny/index/<path>.md (a folder: <folder>/_folder.md) with sha256, size, modified and indexed added, replacing an older entry of the same path. The described file is only read, never changed. Refused on any error.",
            input_schema: schema(json!({"draft": draft}), &["draft"]),
            read_only: false,
        },
    ]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuideArgs {
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoArgs {
    root: Option<String>,
    limit: Option<usize>,
    verify: Option<bool>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftArgs {
    draft: String,
    format: Option<String>,
}

pub(crate) fn index_guide(_ctx: &Ctx<'_>, a: GuideArgs) -> Result<String, String> {
    match format_of(a.format.as_deref())? {
        Format::Json => to_json(&json!({"guide": INDEX_GUIDE})),
        Format::Text => Ok(INDEX_GUIDE.to_string()),
    }
}

pub(crate) fn index_todo_tool(ctx: &Ctx<'_>, a: TodoArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let limit = a
        .limit
        .unwrap_or(DEFAULT_TODO_LIMIT)
        .clamp(1, MAX_TODO_LIMIT);
    let todo = index_todo(
        &ctx.settings.intake(),
        &TodoOptions {
            root: a.root.as_deref().map(str::trim).filter(|r| !r.is_empty()),
            limit,
            verify: a.verify.unwrap_or(false),
        },
    )
    .map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&todo),
        Format::Text => Ok(todo.render_text()),
    }
}

pub(crate) fn index_check(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let check = check_entry(&ctx.settings.intake(), &a.draft).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&json!({
            "can_write": check.can_write(),
            "exit_code": check.exit_code(),
            "check": check,
        })),
        Format::Text => Ok(check.render_text()),
    }
}

pub(crate) fn index_write(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    // The unattended run limit: reserved before the write, given back when
    // it does not happen, so concurrent calls never pass it.
    let limited = ctx.settings.profile == ToolProfile::Unattended;
    if limited && !ctx.run.reserve_index(INDEX_RUN_LIMIT) {
        return Err(format!(
            "run limit reached: this server run has written {} index entries, the most the unattended profile allows per run; nothing was changed; the rest waits for the next run",
            ctx.run.index_written()
        ));
    }
    match write_entry(&ctx.settings.intake(), &a.draft) {
        Ok(out) => match format {
            Format::Json => to_json(&out),
            Format::Text => Ok(out.render_text()),
        },
        Err(e) => {
            if limited {
                ctx.run.release_index();
            }
            Err(match e {
                IntakeError::Refused(r) => format!(
                    "refused, nothing was written:\n{}",
                    r.iter()
                        .map(|x| format!("  - {}", moneypenny_facts::one_line(x)))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                other => other.to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value};

    use crate::context::testutil::{env, fixtures};
    use crate::context::{INDEX_RUN_LIMIT, ToolProfile};
    use crate::tools::{Offer, call_tool, listed_tool_definitions, offer};

    fn args(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    fn draft(name: &str) -> String {
        std::fs::read_to_string(fixtures().join("intake").join("drafts").join(name)).unwrap()
    }

    #[test]
    fn profiles_offer_the_index_tools() {
        let names = ["index_guide", "index_todo", "index_check", "index_write"];
        for n in names {
            assert_eq!(offer(ToolProfile::Full, n), Some(Offer::Yes), "{n}");
            assert_eq!(offer(ToolProfile::Unattended, n), Some(Offer::Yes), "{n}");
            assert_eq!(offer(ToolProfile::ReadOnly, n), Some(Offer::No), "{n}");
        }
        let ro: Vec<&str> = listed_tool_definitions(ToolProfile::ReadOnly)
            .iter()
            .map(|d| d.name)
            .collect();
        assert!(names.iter().all(|n| !ro.contains(n)), "{ro:?}");
        let mut e = env();
        e.settings.profile = ToolProfile::ReadOnly;
        let out = call_tool(&e.ctx(), "index_guide", None);
        assert!(
            out.is_error && out.text.contains("not available"),
            "{}",
            out.text
        );
        // A read-only server never refreshes stamps: index_todo is refused
        // even when an entry's file was only touched.
        e.settings.profile = ToolProfile::Full;
        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        assert!(!call_tool(&e.ctx(), "index_write", Some(&a)).is_error);
        let entry = e
            .settings
            .data_dir
            .join("_moneypenny/index/auto/CAR-LEDGER.md.md");
        let before = std::fs::read(&entry).unwrap();
        let ledger = e.settings.data_dir.join("auto/CAR-LEDGER.md");
        std::fs::File::options()
            .write(true)
            .open(&ledger)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        e.settings.profile = ToolProfile::ReadOnly;
        let out = call_tool(&e.ctx(), "index_todo", None);
        assert!(out.is_error && out.text.contains("not available"));
        assert_eq!(std::fs::read(&entry).unwrap(), before);
    }

    #[test]
    fn guide_todo_check_and_write_through_the_tools() {
        let e = env();
        let ctx = e.ctx();
        let g = call_tool(&ctx, "index_guide", None);
        assert!(!g.is_error);
        assert!(g.text.chars().count() < 3_000);
        let g = call_tool(
            &ctx,
            "index_guide",
            Some(&args(serde_json::json!({"format": "json"}))),
        );
        let v: Value = serde_json::from_str(&g.text).unwrap();
        assert!(v["guide"].as_str().unwrap().contains("index_write"));

        let t = call_tool(&ctx, "index_todo", None);
        assert!(!t.is_error, "{}", t.text);
        assert!(
            t.text.starts_with("index: 0 of 5 files covered"),
            "{}",
            t.text
        );

        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        let c = call_tool(&ctx, "index_check", Some(&a));
        assert!(
            !c.is_error && c.text.contains("can be written"),
            "{}",
            c.text
        );
        let w = call_tool(&ctx, "index_write", Some(&a));
        assert!(
            !w.is_error && w.text.starts_with("wrote the entry"),
            "{}",
            w.text
        );
        assert!(
            e.settings
                .data_dir
                .join("_moneypenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        let mut json = a.clone();
        json.insert("format".into(), "json".into());
        let w = call_tool(&ctx, "index_write", Some(&json));
        let v: Value = serde_json::from_str(&w.text).unwrap();
        assert_eq!(v["replaced"], true);
        assert_eq!(v["path"], "auto/CAR-LEDGER.md");

        let bad = args(
            serde_json::json!({"draft": draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "eingang/x.jpg")}),
        );
        let c = call_tool(&ctx, "index_check", Some(&bad));
        assert!(!c.is_error && c.text.contains("NOT writable"), "{}", c.text);
        let w = call_tool(&ctx, "index_write", Some(&bad));
        assert!(
            w.is_error && w.text.contains("nothing was written"),
            "{}",
            w.text
        );
        let u = call_tool(
            &ctx,
            "index_todo",
            Some(&args(serde_json::json!({"bogus": 1}))),
        );
        assert!(u.is_error);
    }

    /// Many calls at once never pass the limit together.
    #[test]
    fn reserve_index_holds_under_parallel_threads() {
        let run = crate::context::ServerRun::new();
        let granted = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..100 {
                        if run.reserve_index(INDEX_RUN_LIMIT) {
                            granted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        assert_eq!(granted.into_inner(), INDEX_RUN_LIMIT);
        assert_eq!(run.index_written(), INDEX_RUN_LIMIT);
        run.release_index();
        assert_eq!(run.index_written(), INDEX_RUN_LIMIT - 1);
        assert_eq!(run.written(), 0);
    }

    /// The loaded index is reused until the index folder changes.
    #[test]
    fn the_index_is_cached_until_its_folder_changes() {
        let e = env();
        let ctx = e.ctx();
        let a = ctx.index().unwrap();
        let b = ctx.index().unwrap();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert!(a.get("auto/CAR-LEDGER.md").is_none());
        let w = call_tool(
            &ctx,
            "index_write",
            Some(&args(
                serde_json::json!({"draft": draft("index-car-ledger.md")}),
            )),
        );
        assert!(!w.is_error, "{}", w.text);
        let c = ctx.index().unwrap();
        assert!(!std::sync::Arc::ptr_eq(&a, &c));
        assert!(c.get("auto/CAR-LEDGER.md").is_some());
        assert!(std::sync::Arc::ptr_eq(&c, &ctx.index().unwrap()));
    }

    #[test]
    fn the_unattended_run_stops_after_its_limit() {
        let mut e = env();
        e.settings.profile = ToolProfile::Unattended;
        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        // A refused write does not count.
        let bad = args(serde_json::json!({"draft": "no frontmatter"}));
        assert!(call_tool(&e.ctx(), "index_write", Some(&bad)).is_error);
        assert_eq!(e.run.index_written(), 0);
        // Use up all but one of the limit, then write one, then be refused.
        for _ in 0..INDEX_RUN_LIMIT - 1 {
            assert!(e.run.reserve_index(INDEX_RUN_LIMIT));
        }
        let ok = call_tool(&e.ctx(), "index_write", Some(&a));
        assert!(!ok.is_error, "{}", ok.text);
        assert_eq!(e.run.index_written(), INDEX_RUN_LIMIT);
        let stop = call_tool(&e.ctx(), "index_write", Some(&a));
        assert!(
            stop.is_error && stop.text.contains("run limit reached"),
            "{}",
            stop.text
        );
        // The full profile has no such limit, and sheet writes count apart.
        assert_eq!(e.run.written(), 0);
        e.settings.profile = ToolProfile::Full;
        assert!(!call_tool(&e.ctx(), "index_write", Some(&a)).is_error);
    }
}
