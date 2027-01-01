//! Operator-intent extraction from the raw `@swarm` prompt.
//!
//! A list can justify parallel analysis without implying separate edits.
//! Only explicit tickets count toward a writer requirement.

// Share the edit verbs with automatic team selection.
pub(crate) fn write_verb(word: &str) -> bool {
    matches!(
        word,
        "implement"
            | "build"
            | "create"
            | "add"
            | "fix"
            | "update"
            | "migrate"
            | "refactor"
            | "replace"
            | "rewrite"
            | "extend"
            | "edit"
            | "change"
            | "remove"
            | "patch"
    )
}

/// Only treat an exclusion as scoped when we can identify its target.
/// Unknown or conditional prohibitions still win over a leading edit verb.
fn named_exclusion(tail: &str) -> bool {
    let object = tail.trim_start();
    let object = object.strip_prefix("to ").unwrap_or(object);
    let object = object.strip_prefix("the ").unwrap_or(object);
    let name = object
        .split(['!', '?', ',', ';', ':'])
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    let path = name
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches('`');
    path.contains('/')
        || path.contains('\\')
        || path
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        || matches!(
            name,
            "api"
                | "public api"
                | "tests"
                | "test suite"
                | "docs"
                | "documentation"
                | "schema"
                | "database schema"
                | "dependencies"
                | "lockfile"
        )
}

/// A response can describe a file without creating it. Check delivery
/// instructions per clause so "save it and summarize in chat" still saves.
pub(super) fn reply_requested(text: &str) -> bool {
    let mut reply = false;
    let mut chat = false;
    for clause in text
        .split([';', '!', '?', ',', '\n'])
        .flat_map(|s| s.split(". "))
        .flat_map(|s| s.split(" and "))
        .flat_map(|s| s.split(" then "))
    {
        let mut words = clause
            .split_whitespace()
            .map(|word| word.trim_matches(['.', ':', '`', '"', '\'']));
        let Some(verb) = words.find(|word| {
            !matches!(
                *word,
                "please" | "just" | "can" | "could" | "would" | "you" | "also" | "then"
            )
        }) else {
            continue;
        };
        let writing = matches!(verb, "write" | "create" | "rewrite");
        if matches!(
            verb,
            "save" | "commit" | "apply" | "delete" | "rename" | "modify"
        ) || (write_verb(verb) && !writing)
        {
            return false;
        }
        let mut destination = verb == "in";
        let mut direct = true;
        let mut content = false;
        let mut subject = false;
        for word in words {
            match word {
                "to" | "into" | "as" | "under" | "in" => {
                    destination = true;
                    continue;
                }
                "a" | "an" | "the" | "your" | "this" | "my" | "me" => continue,
                "chat" | "reply" | "response" | "answer" if destination => chat = true,
                "of" | "about" | "from" | "for" | "on" => subject = true,
                "email" | "letter" | "poem" | "haiku" | "story" | "summary" | "report"
                | "outline" | "paragraph" | "message" | "response" | "explanation" | "review"
                | "proposal" | "itinerary" | "briefing" | "translation" => content |= !subject,
                _ => {}
            }
            // "Write" has its own subject/destination rules below. A
            // translation may instead name its source as a direct object.
            if destination && word == "place" {
                return false;
            }
            if verb != "write"
                && (destination || (direct && (writing || verb == "draft")))
                && (word.contains(['/', '\\', '.'])
                    || matches!(word, "file" | "files" | "disk" | "readme" | "makefile"))
            {
                return false;
            }
            direct = false;
            destination = false;
        }
        if chat {
            // Only a leading "In your reply, ..." applies to the next clause.
            reply = true;
            chat = verb == "in";
        } else if matches!(
            verb,
            "draft"
                | "translate"
                | "compose"
                | "paraphrase"
                | "brainstorm"
                | "outline"
                | "classify"
                | "calculate"
        ) || clause.trim().starts_with("reply only")
            || clause.trim().starts_with("chat only")
        {
            reply = true;
        } else if writing {
            if !content || (verb == "write" && super::validator::explicit_edit_request(clause)) {
                return false;
            }
            reply = true;
        }
    }
    reply
}

/// Match only complete prohibitions. "Do not edit files but run tests"
/// and "do not run tests unless ..." must still count as requests.
fn declines_checks(clause: &str) -> bool {
    fn check_target(words: &[&str]) -> bool {
        matches!(
            words,
            ["tests" | "checks" | "ci" | "gates"]
                | [
                    "project" | "local",
                    "checks" | "verification" | "tests" | "gates"
                ]
        )
    }
    let words = clause.split_whitespace().collect::<Vec<_>>();
    let words = words.strip_prefix(&["please"]).unwrap_or(&words);
    let action = match words {
        ["no", "edits", "or", rest @ ..] | ["no", rest @ ..] => return check_target(rest),
        ["do", "not", rest @ ..] | ["don't", rest @ ..] => rest,
        _ => return false,
    };
    let check = match action {
        ["edit" | "change" | "modify", "files", "or", rest @ ..]
        | ["edit" | "change" | "modify", "any", "files", "or", rest @ ..] => rest,
        _ => action,
    };
    let ["run" | "perform" | "execute" | "trigger" | "do" | "include" | "require", target @ ..] =
        check
    else {
        return false;
    };
    check_target(match target {
        ["the" | "any", rest @ ..] => rest,
        _ => target,
    })
}

/// An explicit opt-out can disambiguate a proposal for a chat answer.
/// Keep project references and positive requests in other clauses intact.
pub(super) fn can_skip_project_checks(
    prompt: &str,
    require_opt_out: bool,
    require_chat_only: bool,
) -> bool {
    const CHECKS: &[&str] = &[
        "run", "verify", "build", "test", "tests", "ci", "gates", "lint", "clippy", "pytest",
        "npm", "cargo", "ruff", "mypy", "gofmt",
    ];
    const PROJECT_TERMS: &[&str] = &[
        "code",
        "codebase",
        "repo",
        "repository",
        "workspace",
        "diff",
        "patch",
        "commit",
        "parser",
        "function",
        "implementation",
        "implementations",
    ];
    let lower = prompt.to_ascii_lowercase().replace('’', "'");
    let mut declined = false;
    let mut planning_term = false;
    for clause in lower.split(['.', '!', '?', ';', ',', '\n']) {
        let mut words = clause
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty());
        if matches!(
            clause.split_whitespace().next(),
            Some("please" | "no" | "do" | "don't")
        ) && declines_checks(clause)
        {
            declined = true;
            continue;
        }
        while let Some(word) = words.next() {
            // A feasibility report can include an implementation timeline
            // without referring to the project's implementation. Keep
            // scanning for actual commands, code or paths in the request.
            if word == "implementation"
                && matches!(
                    words.clone().next(),
                    Some("timeline" | "plan" | "schedule" | "roadmap" | "phases")
                )
            {
                planning_term = true;
                continue;
            }
            // Transcript-level reasoning (e.g. a mathematical proof or a
            // project timeline) does not imply a repository command.
            if matches!(
                word,
                "do" | "perform" | "execute" | "include" | "require" | "trigger"
            ) && matches!(
                words.clone().find(|w| !matches!(
                    *w,
                    "the" | "all" | "any" | "these" | "required" | "usual"
                )),
                Some("checks")
            ) {
                return false;
            }
            let next = words.clone().next();
            if matches!(
                (word, next),
                (
                    "project" | "local" | "required",
                    Some("checks" | "verification" | "proof" | "build" | "gate")
                ) | ("check" | "verification", Some("suite" | "commands"))
            ) {
                return false;
            }
            // "Build a timetable" and "verify the calculation" describe the
            // answer. Continue scanning for actual commands in the same clause.
            if matches!(word, "build" | "verify" | "run") {
                let object = words
                    .clone()
                    .find(|w| !matches!(*w, "a" | "an" | "the" | "full"));
                if matches!(
                    object,
                    Some(
                        "table"
                            | "timetable"
                            | "schedule"
                            | "timeline"
                            | "calculation"
                            | "calculations"
                            | "arithmetic"
                            | "numbers"
                            | "answer"
                    )
                ) {
                    continue;
                }
            }
            if CHECKS.contains(&word) || PROJECT_TERMS.contains(&word) {
                return false;
            }
        }
    }
    if planning_term || require_chat_only {
        let normalized = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        // Only disambiguate in a reply with an unqualified edit prohibition.
        if !reply_requested(&lower) || !declines_edits(&normalized, true) {
            return false;
        }
    }
    (!require_opt_out || declined)
        && !lower.split_whitespace().any(|token| {
            let token = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '/');
            (token.len() > 1 && token.ends_with('/')) || super::scope::has_source_basename(token)
        })
}

fn declines_edits(normalized: &str, explicit_edit: bool) -> bool {
    [
        "no edits",
        "no file edits",
        "no code changes",
        "no file changes",
        "no changes",
        "no writes",
        "without edits",
        "without changes",
        "do not edit",
        "do not write",
        "do not modify",
        "do not change",
        "do not make changes",
        "do not make edits",
        "don't edit",
        "don't write",
        "don't modify",
        "don't change",
        "without changing",
        "without modifying",
        "without editing",
        "without writing",
        "plan only",
        "only plan",
    ]
    .iter()
    .any(|&phrase| {
        normalized.match_indices(phrase).any(|(start, _)| {
            // A named exclusion narrows a requested edit. An unqualified
            // prohibition still takes precedence, even after a write verb.
            let tail = &normalized[start + phrase.len()..];
            if tail.starts_with(char::is_alphanumeric)
                || normalized[..start].ends_with(char::is_alphanumeric)
            {
                return false;
            }
            if !explicit_edit || matches!(phrase, "plan only" | "only plan") {
                return true;
            }
            !named_exclusion(tail)
        })
    }) || normalized.split(['.', '!', '?', ',', ';']).any(|clause| {
        matches!(
            clause.trim(),
            "read-only" | "read only" | "read-only please" | "read only please"
        )
    })
}

/// Conservative routing for the current operator turn. Never infer edit
/// authority from a prior mission, a planner reply or an attached diff.
pub(crate) fn read_only_request(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase().replace('’', "'");
    let normalized = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = normalized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty());
    let first = words
        .clone()
        .find(|s| !matches!(*s, "please" | "just"))
        .unwrap_or_default();
    let explicit_edit = write_verb(first) || matches!(first, "write" | "save");
    if declines_edits(&normalized, explicit_edit) {
        return true;
    }
    if reply_requested(&lower) {
        return true;
    }
    if explicit_edit {
        // “Implement a read-only mode” describes the feature being built.
        return false;
    }
    if normalized.contains("read-only") || normalized.contains("read only") {
        // Require a separate edit instruction before a review-scoped
        // restriction. A global restriction anywhere still wins.
        let text = normalized.replace("read only", "read-only");
        let mut requested_edit = false;
        for clause in text.split(['.', '!', '?', ';']) {
            if clause.contains("read-only") {
                let scoped = clause.split_whitespace().collect::<Vec<_>>();
                if !requested_edit
                    || !scoped.windows(3).any(|w| {
                        matches!(w[0], "in" | "during")
                            && w[1] == "read-only"
                            && matches!(w[2], "reviews" | "review")
                    })
                    || clause.matches("read-only").count() > 1
                {
                    return true;
                }
            } else if clause.split_whitespace().next().is_some_and(write_verb) {
                requested_edit = true;
            }
        }
        return !requested_edit;
    }
    if matches!(
        first,
        "why" | "which" | "where" | "when" | "what" | "how" | "who"
    ) && normalized.ends_with('?')
    {
        return true;
    }
    let asks_for_changes = words.clone().any(|word| {
        write_verb(word)
            || matches!(
                word,
                "write" | "save" | "apply" | "commit" | "delete" | "implementing"
            )
    });
    !asks_for_changes
        && (normalized.ends_with('?')
            || matches!(
                first,
                "inspect"
                    | "compare"
                    | "explain"
                    | "review"
                    | "audit"
                    | "analyze"
                    | "analyse"
                    | "check"
                    | "summarize"
                    | "summarise"
            ))
}

/// What the operator prompt seems to be asking for, in machine-readable
/// terms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperatorIntent {
    /// Best estimate of distinct deliverables in the prompt. `None`
    /// means the prompt is unstructured prose and the planner should
    /// fall back to its normal heuristic for that template.
    pub ticket_count: Option<usize>,
    /// `true` when the prompt enumerates items in an obviously
    /// structured way (≥ `MIN_LIST_ITEMS_FOR_INTENT` bullets, numbered
    /// items, or `T<n>.` ticket headers). Drives the "MUST emit N
    /// integrators" planner directive.
    pub structured_list: bool,
}

/// Below this count we treat the list signal as ambiguous (incidental
/// bullets in prose). Three is the threshold where the operator
/// almost certainly meant a list.
const MIN_LIST_ITEMS_FOR_INTENT: usize = 3;
/// Ordinary examples, cases or criteria may all feed a single deliverable.
/// Require a ticket heading or repeated ticket/file headers before using
/// the list count to impose a minimum number of writers.
pub(crate) fn writer_intent(prompt: &str) -> OperatorIntent {
    if count_ticket_headers(prompt) >= MIN_LIST_ITEMS_FOR_INTENT
        || count_files_blocks(prompt) >= MIN_LIST_ITEMS_FOR_INTENT
        || prompt.lines().any(|line| {
            line.trim_start_matches(['#', ' ', '\t'])
                .trim_end()
                .eq_ignore_ascii_case("tickets:")
        })
    {
        detect_intent(prompt)
    } else {
        OperatorIntent::default()
    }
}

pub fn detect_intent(prompt: &str) -> OperatorIntent {
    let bullet = count_bullets(prompt);
    let numbered = count_numbered_items(prompt);
    let t_header = count_ticket_headers(prompt);
    let files_block = count_files_blocks(prompt);

    // Pick the strongest signal — the count an operator would point to
    // when asked "how many distinct things did you ask for?". Ticket
    // headers (`T13.`) and `Files:` blocks are more reliable than raw
    // bullets, so they win when present.
    let raw_count = [t_header, files_block, numbered, bullet]
        .into_iter()
        .find(|c| *c >= MIN_LIST_ITEMS_FOR_INTENT)
        .unwrap_or(0);

    if raw_count < MIN_LIST_ITEMS_FOR_INTENT {
        return OperatorIntent::default();
    }
    OperatorIntent {
        ticket_count: Some(raw_count),
        structured_list: true,
    }
}

fn count_bullets(prompt: &str) -> usize {
    prompt
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            // `- foo` (markdown), `* foo` (markdown alt), `• foo`
            // (typed bullet). Require at least one whitespace
            // following so we don't match `--flag` or `*ptr`.
            trimmed
                .strip_prefix(['-', '*', '•'])
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        })
        .count()
}

fn count_numbered_items(prompt: &str) -> usize {
    // A list may run through four-digit numbers. Avoid interpreting an
    // isolated timeline of years as a request to launch a team.
    let mut count = 0;
    let mut only_years = true;
    for line in prompt.lines() {
        let line = line.trim_start();
        let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() == line.len()
            || !rest
                .strip_prefix(['.', ')'])
                .is_some_and(|s| s.starts_with(char::is_whitespace))
        {
            continue;
        }
        let digits = &line[..line.len() - rest.len()];
        only_years &= digits.len() == 4 && ("1900"..="2099").contains(&digits);
        count += 1;
    }
    if only_years {
        0
    } else {
        count
    }
}

fn count_ticket_headers(prompt: &str) -> usize {
    prompt
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix(['T', 't']) else {
                return false;
            };
            // `T13.` `T1.` `t22.` — digits then period.
            let tail = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            tail.len() < rest.len() && tail.starts_with('.')
        })
        .count()
}

fn count_files_blocks(prompt: &str) -> usize {
    // Each "Files:" header (or "Files :" with stray space) typically
    // scopes one deliverable. Case-insensitive match, line-start
    // anchored (with optional whitespace).
    prompt
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            let lower = trimmed.to_ascii_lowercase();
            lower.starts_with("files:") || lower.starts_with("files :")
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_only_content_needs_no_writer() {
        for request in [
            "Draft a welcome email.",
            "Please translate README.md into French",
            "Can you paraphrase this paragraph?",
            "Write me a poem.",
            "Write an explanation of src/lib.rs",
            "Write a review of the tests in src/lib.rs",
            "Create a haiku in your reply.",
            "Create a sample configuration in the chat",
            "In your reply, write an example patch",
            "Write tests in chat",
            "Write the test results in the chat.",
            "Research the options and write the report in chat",
            "Calculate the total for each item",
        ] {
            assert!(read_only_request(request), "{request}");
        }
    }

    #[test]
    fn separate_edits_and_output_destinations_still_need_a_writer() {
        for request in [
            "Draft a welcome email and save it",
            "Draft the letter in `docs/letter.md`",
            "Translate README.md in place",
            "Translate the paragraph and update the documentation",
            "Write a poem to sonnet.txt",
            "Write the final report in chat.md",
            "Write the report to a file",
            "Write regression tests for the summary function",
            "Create a file for the report",
            "Create src/main.rs and describe it in your reply",
            "Fix the parser. Summarize the results in chat.",
            "Write the tests and summarize in chat",
            "Draft a message in chat then write tests",
        ] {
            assert!(!read_only_request(request), "{request}");
        }
    }

    #[test]
    fn only_explicit_tickets_can_require_multiple_writers() {
        for request in [
            "Inputs:\n- blue\n- red\n- yellow",
            "Create one file:\n1. First line\n2. Second line\n3. Third line",
            "Files: summary.md\n- Table\n- Notes\n- Appendix",
        ] {
            assert_eq!(detect_intent(request).ticket_count, Some(3));
            assert_eq!(writer_intent(request), OperatorIntent::default());
        }
        for request in [
            "Tickets:\n- API\n- UI\n- CLI",
            "## TICKETS:\n1. API\n2. UI\n3. CLI",
            "T1. API\nT2. UI\nT3. CLI",
            "Files: api.rs\nFiles: ui.rs\nFiles: cli.rs",
        ] {
            assert_eq!(writer_intent(request).ticket_count, Some(3));
        }
    }

    #[test]
    fn permissions_follow_the_current_request() {
        for request in [
            "No edits. How many grams for three cups?",
            "And for four cups?",
            "Compare the JavaScript and Go guards.",
            "Which file should I change?",
            "Compare implementations. Do NOT  modify files.",
            "Review only. Don’t write to disk.",
            "Please explain this function",
            "Read-only. Fix suggestions only.",
            "Implement X. Read-only.",
            "Fix the parser. Do not edit any files.",
            "Update the plan. No edits.",
            "Fix the parser. No edits unless approved.",
            "Polish the game. Fix the layout. No edits. Avoid builds in read-only reviews.",
            "Polish the game. Fix the layout. Read-only for now. Avoid builds in read-only reviews.",
            "Polish the plan in read-only reviews.",
        ] {
            assert!(read_only_request(request), "{request}");
        }
        for request in [
            "Add a read-only mode",
            "Implement the fix",
            "Fix the parser without changing the public API",
            "Update docs. Do not edit src/lib.rs.",
            "Fix the parser. Do not edit tests.",
            "Can you implement this?",
            "Polish the game UI. Fix the escort banner. Add regression tests. Avoid running builds in read-only reviews.",
            "Compare two approaches and implement one.",
            "Compare alternatives and save the best to report.md",
        ] {
            assert!(!read_only_request(request), "{request}");
        }
    }

    #[test]
    fn empty_prompt_is_ambiguous() {
        let intent = detect_intent("");
        assert_eq!(intent.ticket_count, None);
        assert!(!intent.structured_list);
    }

    #[test]
    fn unstructured_prose_is_ambiguous() {
        let prompt = "Fix the editor so it does what vim does. The cursor \
                      should also move correctly when scrolling. Make sure \
                      undo works.";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, None);
        assert!(!intent.structured_list);
    }

    #[test]
    fn single_bullet_is_not_a_list() {
        let prompt = "Fix this:\n- the bracket highlight is missing.";
        // One bullet is below the threshold (could be incidental prose
        // formatting). Plan stays ambiguous.
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, None);
    }

    #[test]
    fn three_bullets_count_as_structured() {
        let prompt = "Issues:\n\
                      - bracket highlight missing\n\
                      - % motion missing\n\
                      - jumplist unreliable\n";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(3));
        assert!(intent.structured_list);
    }

    #[test]
    fn nine_bullets_yields_nine() {
        let prompt = "Tickets:\n\
                      - one\n- two\n- three\n- four\n- five\n\
                      - six\n- seven\n- eight\n- nine\n";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(9));
    }

    #[test]
    fn numbered_list_counts() {
        let prompt = "1. first thing\n2. second thing\n3. third thing\n4. fourth\n";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(4));
    }

    #[test]
    fn t_headers_count() {
        let prompt = "T13. bracket highlight\nT14. % motion\nT15. jumplist\n\
                      T16. preferred col\nT17. visual indent\n";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(5));
    }

    #[test]
    fn ticket_headers_beat_bullets() {
        // Both signals present — ticket headers win because they're
        // more reliable. (5 T-headers, 3 bullets in the prose of those
        // tickets — only the headers should count.)
        let prompt = "\
T1. first ticket
  - some detail
T2. second ticket
  - another detail
T3. third ticket
  - more detail
T4. fourth ticket
T5. fifth ticket
";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(5));
    }

    #[test]
    fn files_blocks_count() {
        let prompt = "\
Ticket A
Files:
- foo.rs
- bar.rs

Ticket B
Files:
- baz.rs

Ticket C
Files:
- qux.rs
";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, Some(3));
    }

    #[test]
    fn ticket_count_reports_all_items_even_when_they_need_bundling() {
        let bullets = (0..50)
            .map(|i| format!("- item {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let intent = detect_intent(&bullets);
        assert_eq!(intent.ticket_count, Some(50));
    }

    #[test]
    fn flag_lines_not_counted_as_bullets() {
        // `--flag` looks like a dash but isn't a bullet. Make sure we
        // require whitespace after the dash.
        let prompt = "run with --verbose --foo --bar";
        let intent = detect_intent(prompt);
        assert_eq!(intent.ticket_count, None);
    }

    #[test]
    fn decimal_values_are_not_numbered_tickets() {
        let prompt = "1.21 ms
2.10 ms
3.14 ms";
        assert_eq!(detect_intent(prompt), OperatorIntent::default());
    }

    #[test]
    fn all_tickets_count_across_digit_boundaries() {
        for prefix in ["", "T"] {
            let list = (1..=4096)
                .map(|i| format!("{prefix}{i}. Fix task {i}\n"))
                .collect::<String>();
            assert_eq!(detect_intent(&list).ticket_count, Some(4096));
        }
    }

    #[test]
    fn year_like_numbers_not_counted_as_list() {
        // A list of years alone shouldn't start a swarm.
        let prompt = "2026. some date\n2027. another\n2028. last";
        let intent = detect_intent(prompt);
        // All three rejected → falls below threshold → ambiguous.
        assert_eq!(intent.ticket_count, None);
    }
}
