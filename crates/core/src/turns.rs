//! Whose turn is it? (LLD §7.1). Pure and synchronous: no network, no clock, no database.
//!
//! The rules are a **precedence table: the first rule that matches wins**. In code that is
//! a plain top-to-bottom list of early `return`s, so the order you read is the order GitHub
//! state is judged. Do not reorder without changing the LLD; the order is the design:
//!
//! * `Unknown` comes first, so missing data can never be read as "their turn". A wrong
//!   "their turn" is exactly the dropped turn the PRD's goal forbids.
//! * Everything the user can act on (rules 1–6) beats everything they must wait for (7–10).
//!   A PR that is both approval-blocked and conflicted is still the user's move.
//! * Drafts come after real blockers.

use chrono::{DateTime, Utc};

use crate::model::{
    Actor, Conclusion, Mergeable, PrSnapshot, ReviewDecision, ReviewState, TheirReason, Turn,
    YourReason,
};

/// Decide whose move it is on `pr` for the user whose login is `me`.
///
/// Bots are ignored as *people* (they cannot be waited on to review, and their comments are
/// not requests to the author) but their CI suites count: a failing bot-owned check, such
/// as coverage, is still the author's to fix.
pub fn classify(pr: &PrSnapshot, me: &str) -> Turn {
    // Rule 0: data is missing -> say so, never guess.
    if let Some(missing) = &pr.partial {
        return Turn::Unknown {
            missing: missing.clone(),
        };
    }

    let mine = my_last_activity(pr, me);
    // "after my last activity"; with no activity at all, anything counts as after.
    let after_me = |t: DateTime<Utc>| mine.is_none_or(|m| t > m);

    // Rule 1: merge conflict. GitHub gives no event time for it, so `updated_at` stands in.
    if pr.mergeable == Mergeable::Conflicting {
        return Turn::YourTurn {
            reason: YourReason::Conflict,
            since: pr.updated_at,
            since_exact: false,
        };
    }

    // Rule 2: a failing check on the head commit.
    let failing: Vec<_> = pr
        .head
        .iter()
        .flat_map(|h| &h.suites)
        .filter(|s| s.conclusion.is_some_and(Conclusion::is_failure))
        .collect();
    if let Some(latest) = failing.iter().map(|s| s.updated_at).max() {
        return Turn::YourTurn {
            reason: YourReason::CiFailing {
                suites: failing.iter().map(|s| s.name.clone()).collect(),
            },
            since: latest,
            since_exact: true,
        };
    }

    // Rule 3: someone asked for changes after my last activity.
    // Shared by rules 3 and 9. An unsubmitted (pending) review has no time and is skipped
    // here, so neither rule can act on a review nobody has seen yet.
    let asked_for_changes = || {
        pr.opinionated
            .iter()
            .filter(|r| r.state == ReviewState::ChangesRequested && is_other_person(&r.author, me))
            .filter_map(|r| r.submitted_at.map(|t| (&r.author.login, t)))
    };
    if let Some((by, at)) = asked_for_changes()
        .filter(|(_, t)| after_me(*t))
        .max_by_key(|(_, t)| *t)
    {
        return Turn::YourTurn {
            reason: YourReason::ChangesRequested { by: by.clone() },
            since: at,
            since_exact: true,
        };
    }

    // Rule 4: an unresolved review thread where someone else spoke after my last activity.
    //
    // The "after me" test matters (found in the Phase 1 live check): without it, every PR
    // where I pushed a fix stays "my turn" until the reviewer clicks Resolve, and many never
    // do. Rules 3 and 5 compare against my activity too; this makes rule 4 agree with them.
    // Only the first 50 threads were fetched; `truncated` makes the report say "50+".
    let open_threads: Vec<_> = pr
        .threads
        .iter()
        .filter(|t| !t.resolved && is_other_person(&t.last_author, me) && after_me(t.last_at))
        .collect();
    if let Some(latest) = open_threads.iter().map(|t| t.last_at).max() {
        return Turn::YourTurn {
            reason: YourReason::UnresolvedThreads {
                count: open_threads.len() as u32,
                truncated: pr.threads_truncated,
            },
            since: latest,
            since_exact: true,
        };
    }

    // Rule 5: someone else spoke after I last did. This uses timestamps, not text.
    // "A question addressed to you" is approximated as "someone else spoke after you did":
    // reading text would need NLP, which the non-goals exclude (LLD A9).
    let comment_times = pr.comments.iter().map(|c| (&c.author, c.created_at)).chain(
        pr.commented
            .iter()
            .filter_map(|r| r.submitted_at.map(|t| (&r.author, t))),
    );
    if let Some((author, at)) = comment_times
        .filter(|(a, t)| is_other_person(a, me) && after_me(*t))
        .max_by_key(|(_, t)| *t)
    {
        return Turn::YourTurn {
            reason: YourReason::NewComment {
                by: author.login.clone(),
            },
            since: at,
            since_exact: true,
        };
    }

    // Rule 6: a draft with nothing else blocking is still the author's to finish.
    if pr.is_draft {
        return Turn::YourTurn {
            reason: YourReason::Draft,
            since: mine.unwrap_or(pr.created_at),
            since_exact: true,
        };
    }

    // From here on the ball is in the maintainers' court.

    // Rule 7: CI is held until a maintainer approves the workflow run.
    if let Some(since) = ci_limbo_since(pr) {
        return Turn::TheirTurn {
            reason: TheirReason::CiApproval,
            since,
            since_exact: true,
        };
    }

    // Rule 8: approved, waiting to be merged.
    if pr.review_decision == Some(ReviewDecision::Approved) {
        let approved_at = pr
            .opinionated
            .iter()
            .filter(|r| r.state == ReviewState::Approved)
            .filter_map(|r| r.submitted_at)
            .max();
        return Turn::TheirTurn {
            reason: TheirReason::AwaitingMerge,
            since: approved_at.unwrap_or(pr.updated_at),
            since_exact: approved_at.is_some(),
        };
    }

    // Rule 9: changes were requested, but I have acted since (rule 3 did not match).
    if asked_for_changes().next().is_some() {
        return Turn::TheirTurn {
            reason: TheirReason::ReReview,
            since: mine.unwrap_or(pr.created_at),
            since_exact: true,
        };
    }

    // Rule 10: nothing else applies, so we are simply waiting for a review.
    Turn::TheirTurn {
        reason: TheirReason::AwaitingReview,
        since: mine.map_or(pr.created_at, |m| m.max(pr.created_at)),
        since_exact: true,
    }
}

/// When the earliest head check suite started waiting for a maintainer to approve it
/// (`ACTION_REQUIRED`). Independent of the turn: a PR with an open review thread **and**
/// CI stuck in limbo still shows the limbo (review finding F1).
pub fn ci_limbo_since(pr: &PrSnapshot) -> Option<DateTime<Utc>> {
    pr.head
        .iter()
        .flat_map(|h| &h.suites)
        .filter(|s| s.conclusion == Some(Conclusion::ActionRequired))
        .map(|s| s.created_at)
        .min()
}

/// A human who is not me. Bots and my own activity are never a reason for it to be my turn.
fn is_other_person(actor: &Actor, me: &str) -> bool {
    !actor.is_bot && !actor.is(me)
}

/// The latest thing I did on this PR: push, comment, review, or reply in a thread.
fn my_last_activity(pr: &PrSnapshot, me: &str) -> Option<DateTime<Utc>> {
    let push = pr.head.as_ref().map(|h| h.committed_date);
    let comments = pr
        .comments
        .iter()
        .filter(|c| c.author.is(me))
        .map(|c| c.created_at);
    // A pending (unsubmitted) review has no `submitted_at`, so it is skipped here.
    let reviews = pr
        .opinionated
        .iter()
        .chain(&pr.commented)
        .filter(|r| r.author.is(me))
        .filter_map(|r| r.submitted_at);
    let threads = pr
        .threads
        .iter()
        .filter(|t| t.last_author.is(me))
        .map(|t| t.last_at);
    push.into_iter()
        .chain(comments)
        .chain(reviews)
        .chain(threads)
        .max()
}
