//! Resolve plain chat against this execution's task IDs. This is a recipient
//! choice only. The normal receipt, permission and live-turn checks still apply.
use super::{intent, SwarmRuntime, SwarmStage, SwarmTask};
use nit_core::{followups::Status, AppState};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

type Route = (String, &'static str);
type Choices = Vec<(String, String)>;

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

fn topic_words(text: &str) -> impl Iterator<Item = &str> {
    // Keep C, C++ and C# distinct when they name parallel assignments.
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '+' | '#'))
        .map(|w| w.trim_start_matches(['+', '#']))
        .filter(|w| !w.is_empty())
}

fn address_filler(word: &str) -> bool {
    matches!(
        word,
        "please"
            | "can"
            | "you"
            | "could"
            | "the"
            | "just"
            | "ask"
            | "tell"
            | "would"
            | "will"
            | "we"
            | "have"
            | "hey"
            | "hi"
            | "hello"
            | "kindly"
    )
}

fn topic(word: &str) -> bool {
    (word.len() >= 4 || matches!(word, "ui" | "api" | "cli"))
        && !intent::write_verb(word)
        && !address_filler(word)
        && !matches!(
            word,
            "this"
                | "that"
                | "with"
                | "from"
                | "only"
                | "also"
                | "your"
                | "make"
                | "should"
                | "instead"
                | "there"
                | "more"
                | "keep"
                | "check"
                | "task"
                | "work"
                | "test"
                | "tests"
                | "review"
                | "code"
                | "file"
                | "files"
                | "changes"
                | "using"
                | "into"
                | "when"
                | "what"
                | "and"
                | "does"
        )
}

// A short name or number needs context in both the title and the request.
// "Pier 2" identifies a task. "Add 2 lines" and "go ahead" do not.
fn title_phrases(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let short = |w: &str| {
        w.len() < 4
            && !address_filler(w)
            && !intent::write_verb(w)
            && !matches!(
                w,
                "us" | "to" | "of" | "in" | "on" | "at" | "by" | "and" | "for" | "a" | "an"
            )
    };
    topic_words(text)
        .zip(topic_words(text).skip(1))
        // "Pier A" is a label, whereas "a notice" is usually just prose.
        .filter(move |&(a, b)| (topic(a) && (short(b) || b == "a")) || (short(a) && topic(b)))
}

fn path_mention(token: &str) -> bool {
    token.contains('/')
        || token.contains('\\')
        || token
            .rsplit_once('.')
            .is_some_and(|(base, ext)| !base.is_empty() && ext.starts_with(char::is_alphabetic))
}

fn role_hint(word: &str) -> Option<&'static str> {
    match word {
        // Use names here. In "check the draft" the draft is the object,
        // not a request to send the message to its author.
        "analyst" => Some("analyze"),
        "drafter" => Some("draft"),
        "checker" => Some("check"),
        "researcher" => Some("research"),
        "proposer" => Some("propose"),
        "reviewer" | "review" | "audit" => Some("review"),
        "tester" | "test" | "tests" | "testing" => Some("test"),
        "writer" | "integrator" | "implementer" => Some("writer"),
        "judge" => Some("judge"),
        _ => None,
    }
}

fn choose(candidates: &[&SwarmTask], reason: &'static str) -> Result<Option<Route>, Choices> {
    match candidates {
        [task] => Ok(Some((task.id.clone(), reason))),
        _ => Err(clarify(candidates)),
    }
}

fn clarify(tasks: &[&SwarmTask]) -> Choices {
    tasks
        .iter()
        .map(|task| (task.id.clone(), task.title.clone()))
        .collect()
}

impl SwarmRuntime {
    pub(crate) fn infer_followup(
        &self,
        state: &AppState,
        mid: &str,
        text: &str,
    ) -> Result<Option<Route>, Choices> {
        // Leave closed-stage explanations to the normal submit path.
        // Never consult another mission or a cached plan.
        let Some(run) = self
            .runs
            .get(mid)
            .filter(|r| r.stage == SwarmStage::Executing)
        else {
            return Ok(None);
        };
        let live: Vec<_> = run
            .tasks
            .iter()
            .filter(|t| !t.state.is_terminal())
            .collect();
        if live.is_empty() {
            return Ok(None);
        }
        if text.len() > 16 * 1024 {
            return Err(clarify(&live));
        }
        let tokens: Vec<_> = text
            .split_whitespace()
            .map(|s| {
                s.trim_matches(&['`', '"', '\'', ',', ':', ';', '!', '?', '(', ')', '[', ']'][..])
                    .trim_end_matches('.')
                    .trim_end_matches('`')
            })
            .collect();
        if tokens.iter().any(|t| {
            let numbered = t
                .strip_prefix('t')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
            (t.starts_with("task-") || t.starts_with('@') || numbered)
                && !run.tasks.iter().any(|task| task.id == *t)
        }) {
            return Err(clarify(&live));
        }
        let lower = text.to_lowercase();
        let mut terms = words(&lower).filter(|s| !address_filler(s));
        let lead = terms.next().unwrap_or("");
        let prefix = matches!(
            lead,
            "also" | "instead" | "yes" | "no" | "same" | "continue" | "that"
        );
        let continuing = prefix || words(&lower).last() == Some("too");
        let first = if prefix {
            terms.next().unwrap_or("")
        } else {
            lead
        };
        let request = role_hint(first);
        let edit = !intent::read_only_request(text)
            && (intent::write_verb(first)
                || matches!(
                    first,
                    "use" | "write" | "save" | "delete" | "rename" | "include"
                ));
        let mut candidates = live.clone();
        let mut why = None;
        let mut narrow = |matches: &dyn Fn(&SwarmTask) -> bool, reason| -> Result<(), Choices> {
            let before = candidates.len();
            candidates.retain(|task| matches(task));
            if candidates.is_empty() {
                return Err(clarify(&live));
            }
            if candidates.len() < before || why.is_none() {
                why = Some(reason);
            }
            Ok(())
        };

        // A natural role address or an action verb narrows the eligible tasks.
        // A request for edits cannot be guessed onto an inspection-only lane.
        if let Some(role) = request {
            if terms.filter_map(role_hint).any(|other| other != role) {
                return Err(clarify(&live));
            }
            narrow(
                &|t| {
                    if role == "writer" {
                        t.writes
                    } else {
                        t.role.as_deref() == Some(role)
                    }
                },
                "role match",
            )?;
        } else if edit {
            narrow(&|t| t.writes, "writer")?;
        }
        // A review/test request may reference somebody else's source. For
        // work on a file, require actual ownership rather than a basename guess.
        let paths = tokens.iter().copied().filter(|s| path_mention(s));
        if request.is_none() || request == Some("writer") {
            for (i, name) in paths.enumerate() {
                if i >= 4
                    || Path::new(name).is_absolute()
                    || name.contains("..")
                    || name.contains("://")
                {
                    return Err(clarify(&live));
                }
                let owner = self
                    .operator_followup_task_for_path(state, mid, Path::new(name))
                    .map_err(|_| clarify(&live))?;
                narrow(&|t| t.id == owner, "file owner")?;
            }
        }

        let mentioned: HashSet<_> = tokens.iter().copied().collect();
        let named: Vec<_> = run
            .tasks
            .iter()
            .filter(|t| {
                (t.id.contains(['-', '_']) || t.id.chars().any(|c| c.is_ascii_digit()))
                    && mentioned.contains(t.id.as_str())
            })
            .collect();
        if !named.is_empty() {
            if named.len() != 1 {
                return Err(clarify(&live));
            }
            narrow(&|t| t.id == named[0].id, "task name")?;
        }

        // A component like "terminal" or "simulation" can select between
        // parallel writers. Never use task output or a model's private text.
        {
            let query: HashSet<_> = topic_words(&lower)
                .filter(|w| topic(w) && role_hint(w).is_none())
                .collect();
            // Keep exact abbreviations in titles only. In particular "tell us"
            // and generated IDs like "task-2" must not imply a recipient.
            let names: HashSet<_> = topic_words(text)
                .filter(|w| {
                    *w == "C"
                        || (2..=3).contains(&w.len())
                            && w.bytes()
                                .all(|c| c.is_ascii_uppercase() || matches!(c, b'+' | b'#'))
                            && !intent::write_verb(&w.to_ascii_lowercase())
                })
                .collect();
            let phrases: HashSet<_> = title_phrases(&lower).collect();
            // Intersect hits by word. A common term cannot override a more
            // specific match, and two disjoint subjects require a choice.
            let mut topics: HashMap<String, HashSet<&str>> = HashMap::new();
            // Keep completed titles in the index. If the named component's
            // writer finished, the remaining writer is not a substitute.
            for task in &run.tasks {
                // A checker can refer to the author's topic. Only use
                // titles within the requested role to pick between peers.
                if request
                    .is_some_and(|role| role != "writer" && task.role.as_deref() != Some(role))
                {
                    continue;
                }
                let id = task.id.to_lowercase();
                let title = task.title.to_lowercase();
                let id_hits = words(&id).filter(|w| query.contains(w));
                let title_hits = topic_words(&title).filter(|w| query.contains(w));
                let exact = topic_words(&task.title).filter(|w| names.contains(w));
                for pair in title_phrases(&title).filter(|p| phrases.contains(p)) {
                    topics
                        .entry(format!("{} {}", pair.0, pair.1))
                        .or_default()
                        .insert(task.id.as_str());
                }
                for word in id_hits.chain(title_hits).chain(exact) {
                    topics
                        .entry(word.to_owned())
                        .or_default()
                        .insert(task.id.as_str());
                }
            }
            for matches in topics.values() {
                narrow(&|t| matches.contains(t.id.as_str()), "task topic")?;
            }
        }
        if continuing {
            if let Some(previous) = self
                .followups
                .get(mid)
                .and_then(|inbox| inbox.entries.last())
            {
                if !matches!(
                    previous.status,
                    Status::Pending
                        | Status::Steering
                        | Status::Accepted
                        | Status::Submitted
                        | Status::Delivered
                ) {
                    return Err(clarify(&live));
                }
                narrow(
                    &|t| t.id == previous.task_id && t.agent_id == previous.agent_id,
                    "same task",
                )?;
            }
        }
        if let Some(reason) = why {
            return choose(&candidates, reason);
        }
        if live.len() == 1 {
            Ok(None)
        } else {
            Err(clarify(&live))
        }
    }
}

#[cfg(test)]
#[path = "../tests/followup_route.rs"]
mod tests;
