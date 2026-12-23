//! `turns::classify`, table-driven (LLD §12). Cases 1-20 are numbered as in the LLD.
//! Every case starts from `base()`, a quiet PR, and changes only the facts it is about.

use chrono::{DateTime, Duration, TimeZone, Utc};
use contrib_baton_core::model::*;
use contrib_baton_core::turns::{ci_limbo_since, classify};

const ME: &str = "me";

/// Hours after a fixed start. Keeps the timeline of each case readable.
fn t(hours: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap() + Duration::hours(hours)
}

/// A quiet, open PR: created at t(0), my only push at t(1), no reviews, no CI, no comments.
fn base() -> PrSnapshot {
    PrSnapshot {
        key: ItemKey::github("acme/widgets", 7),
        title: "Fix the thing".into(),
        url: "https://github.com/acme/widgets/pull/7".into(),
        is_draft: false,
        created_at: t(0),
        updated_at: t(2),
        mergeable: Mergeable::Mergeable,
        review_decision: None,
        opinionated: vec![],
        commented: vec![],
        threads: vec![],
        threads_truncated: false,
        comments: vec![],
        head: Some(HeadCommit {
            oid: "abc".into(),
            committed_date: t(1),
            suites: vec![],
        }),
        partial: None,
    }
}

fn suite(name: &str, conclusion: Option<Conclusion>, created: i64, updated: i64) -> CheckSuite {
    CheckSuite {
        id: format!("CS_{name}"),
        name: name.into(),
        status: SuiteStatus::Completed,
        conclusion,
        created_at: t(created),
        updated_at: t(updated),
    }
}

fn with_suites(mut pr: PrSnapshot, suites: Vec<CheckSuite>) -> PrSnapshot {
    pr.head.as_mut().unwrap().suites = suites;
    pr
}

fn review(by: &str, state: ReviewState, at: i64) -> Review {
    Review {
        author: Actor::person(by),
        state,
        submitted_at: Some(t(at)),
    }
}

fn thread(resolved: bool, last_by: Actor, at: i64) -> ThreadTail {
    ThreadTail {
        resolved,
        last_author: last_by,
        last_at: t(at),
    }
}

fn comment(by: Actor, at: i64) -> Comment {
    Comment {
        author: by,
        created_at: t(at),
    }
}

fn your(turn: Turn) -> (YourReason, DateTime<Utc>, bool) {
    match turn {
        Turn::YourTurn {
            reason,
            since,
            since_exact,
        } => (reason, since, since_exact),
        other => panic!("expected YourTurn, got {other:?}"),
    }
}

fn their(turn: Turn) -> (TheirReason, DateTime<Utc>) {
    match turn {
        Turn::TheirTurn { reason, since, .. } => (reason, since),
        other => panic!("expected TheirTurn, got {other:?}"),
    }
}

// ---- 1-2: the two rules that come before everything else ------------------------------

#[test]
fn case_01_partial_data_is_unknown_never_a_guess() {
    let mut pr = base();
    pr.partial = Some("reviewThreads".into());
    // Even with an obvious conflict, missing data wins: we cannot trust the rest.
    pr.mergeable = Mergeable::Conflicting;
    assert_eq!(
        classify(&pr, ME),
        Turn::Unknown {
            missing: "reviewThreads".into()
        }
    );
}

#[test]
fn case_02_conflict_is_your_turn_and_the_time_is_approximate() {
    let mut pr = base();
    pr.mergeable = Mergeable::Conflicting;
    let (reason, since, exact) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::Conflict);
    assert_eq!(since, pr.updated_at, "GitHub has no conflict event time");
    assert!(!exact, "the report must show '~'");
}

// ---- 3-4: CI ---------------------------------------------------------------------------

#[test]
fn case_03_failing_ci_is_your_turn() {
    let pr = with_suites(
        base(),
        vec![
            suite("build", Some(Conclusion::Failure), 1, 3),
            suite("lint", Some(Conclusion::Success), 1, 2),
        ],
    );
    let (reason, since, exact) = your(classify(&pr, ME));
    assert_eq!(
        reason,
        YourReason::CiFailing {
            suites: vec!["build".into()]
        }
    );
    assert_eq!(since, t(3));
    assert!(exact);
}

#[test]
fn case_04_a_failing_bot_owned_check_still_counts() {
    // Bots are ignored as *people*, but their CI is still the author's to fix.
    let pr = with_suites(
        base(),
        vec![suite("codecov/project", Some(Conclusion::Failure), 1, 4)],
    );
    let (reason, _, _) = your(classify(&pr, ME));
    assert_eq!(
        reason,
        YourReason::CiFailing {
            suites: vec!["codecov/project".into()]
        }
    );
}

// ---- 5-6: changes requested ------------------------------------------------------------

#[test]
fn case_05_changes_requested_after_my_last_push_is_your_turn() {
    let mut pr = base();
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 5)];
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::ChangesRequested { by: "alice".into() });
    assert_eq!(since, t(5));
}

#[test]
fn case_06_changes_requested_then_i_pushed_is_their_turn_to_re_review() {
    let mut pr = base();
    pr.head.as_mut().unwrap().committed_date = t(8); // pushed after the review at t(5)
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 5)];
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::ReReview);
    assert_eq!(since, t(8), "waiting since my last activity");
}

// ---- 7-9: review threads ---------------------------------------------------------------

#[test]
fn case_07_unresolved_thread_with_a_reviewers_last_word_is_your_turn() {
    let mut pr = base();
    pr.threads = vec![thread(false, Actor::person("alice"), 6)];
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(
        reason,
        YourReason::UnresolvedThreads {
            count: 1,
            truncated: false
        }
    );
    assert_eq!(since, t(6));
}

#[test]
fn case_08_an_unresolved_thread_where_i_spoke_last_is_not_my_turn() {
    let mut pr = base();
    pr.threads = vec![thread(false, Actor::person(ME), 6)];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn case_09_an_unresolved_thread_whose_last_word_is_a_bot_is_not_my_turn() {
    let mut pr = base();
    pr.threads = vec![thread(false, Actor::bot("github-actions[bot]"), 6)];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

// ---- 10-11: comments -------------------------------------------------------------------

#[test]
fn case_10_a_reviewer_commenting_after_my_push_is_your_turn() {
    let mut pr = base();
    pr.comments = vec![comment(Actor::person("alice"), 5)];
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::NewComment { by: "alice".into() });
    assert_eq!(since, t(5));
}

#[test]
fn case_11_a_bot_commenting_after_my_push_is_not_my_turn() {
    let mut pr = base();
    pr.comments = vec![comment(Actor::bot("codecov[bot]"), 5)];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

// ---- 12-13: drafts ---------------------------------------------------------------------

#[test]
fn case_12_a_draft_with_no_blockers_is_your_turn() {
    let mut pr = base();
    pr.is_draft = true;
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::Draft);
    assert_eq!(since, t(1), "since my last push");
}

#[test]
fn case_13_changes_requested_beats_draft() {
    let mut pr = base();
    pr.is_draft = true;
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 5)];
    let (reason, _, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::ChangesRequested { by: "alice".into() });
}

// ---- 14-15: CI held for approval (the "limbo" of review finding F1) -----------------------

#[test]
fn case_14_an_action_required_suite_is_their_turn_to_approve_the_run() {
    let pr = with_suites(
        base(),
        vec![
            suite("ci", Some(Conclusion::ActionRequired), 3, 3),
            suite("other", Some(Conclusion::ActionRequired), 2, 2),
        ],
    );
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::CiApproval);
    assert_eq!(since, t(2), "the earliest waiting suite");
}

#[test]
fn case_15_a_conflict_beats_ci_limbo_but_the_limbo_is_still_reported() {
    let mut pr = with_suites(
        base(),
        vec![suite("ci", Some(Conclusion::ActionRequired), 3, 3)],
    );
    pr.mergeable = Mergeable::Conflicting;
    let (reason, _, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::Conflict);
    assert_eq!(
        ci_limbo_since(&pr),
        Some(t(3)),
        "the row must still show the CI badge regardless of turn"
    );
}

// ---- 16-18: waiting on maintainers -----------------------------------------------------

#[test]
fn case_16_an_approved_pr_is_waiting_for_merge_since_the_approval() {
    let mut pr = base();
    pr.review_decision = Some(ReviewDecision::Approved);
    pr.opinionated = vec![
        review("alice", ReviewState::Approved, 4),
        review("bob", ReviewState::Approved, 6),
    ];
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingMerge);
    assert_eq!(since, t(6), "the latest approval");
}

#[test]
fn case_17_no_reviews_is_awaiting_review_since_the_later_of_push_and_creation() {
    let pr = base(); // created t(0), pushed t(1)
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
    assert_eq!(since, t(1));

    // A commit older than the PR itself (a reused branch): creation is the later time.
    let mut old_commit = base();
    old_commit.created_at = t(10);
    old_commit.head.as_mut().unwrap().committed_date = t(3);
    let (_, since) = their(classify(&old_commit, ME));
    assert_eq!(since, t(10));
}

#[test]
fn case_18_mergeable_unknown_is_not_a_conflict() {
    // GitHub computes mergeability lazily, so UNKNOWN is normal.
    let mut pr = base();
    pr.mergeable = Mergeable::Unknown;
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

// ---- 19-20: the review-finding F6 cases ------------------------------------------------

#[test]
fn case_19_a_flood_of_later_comments_cannot_hide_changes_requested() {
    let mut pr = base();
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 5)];
    // `latestOpinionatedReviews` keeps one review per reviewer, so 25 later COMMENTED
    // reviews from other people sit in a different list and cannot push alice's out.
    pr.commented = (0..10)
        .map(|i| review(&format!("person{i}"), ReviewState::Commented, 10 + i))
        .collect();
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::ChangesRequested { by: "alice".into() });
    assert_eq!(since, t(5));
}

#[test]
fn case_20_a_comment_window_full_of_bots_is_unknown() {
    // `convert` sets `partial` in this situation (tested there); here we check that the
    // classifier turns it into Unknown instead of "their turn".
    let mut pr = base();
    pr.partial = Some("comment window full of bots".into());
    assert_eq!(
        classify(&pr, ME),
        Turn::Unknown {
            missing: "comment window full of bots".into()
        }
    );
}

// ---- found by the Phase 1 live check ----------------------------------------------------

/// The real apache/datafusion#27837 timeline: the reviewer's threads predate my push and my
/// reply, and CI is waiting for a maintainer. Before the fix this was wrongly "your turn".
#[test]
fn case_21_threads_the_reviewer_left_before_my_push_are_not_my_turn() {
    let mut pr = with_suites(
        base(),
        vec![suite("ci", Some(Conclusion::ActionRequired), 9, 9)],
    );
    pr.threads = vec![thread(false, Actor::person("alice"), 0)]; // before my push at t(1)
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 0)];
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::CiApproval);
    assert_eq!(since, t(9));
}

#[test]
fn case_22_without_a_ci_wait_those_old_threads_mean_waiting_for_re_review() {
    let mut pr = base();
    pr.threads = vec![thread(false, Actor::person("alice"), 0)];
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 0)];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::ReReview);
}

#[test]
fn case_23_a_thread_reply_after_my_push_is_my_turn_again() {
    let mut pr = base();
    pr.threads = vec![
        thread(false, Actor::person("alice"), 0), // old: ignored
        thread(false, Actor::person("bob"), 5),   // after my push: counts
    ];
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(
        reason,
        YourReason::UnresolvedThreads {
            count: 1,
            truncated: false
        }
    );
    assert_eq!(since, t(5));
}

// ---- beyond the 20: edges that are easy to get wrong -----------------------------------

#[test]
fn my_login_matches_regardless_of_case() {
    let mut pr = base();
    pr.threads = vec![thread(false, Actor::person("Me"), 6)];
    let (reason, _) = their(classify(&pr, "ME"));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn a_resolved_thread_is_ignored() {
    let mut pr = base();
    pr.threads = vec![thread(true, Actor::person("alice"), 6)];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn thread_count_and_truncation_are_carried_into_the_reason() {
    let mut pr = base();
    pr.threads = (0..3)
        .map(|i| thread(false, Actor::person("alice"), 5 + i))
        .collect();
    pr.threads_truncated = true;
    let (reason, since, _) = your(classify(&pr, ME));
    assert_eq!(
        reason,
        YourReason::UnresolvedThreads {
            count: 3,
            truncated: true
        }
    );
    assert_eq!(since, t(7), "the latest such comment");
}

#[test]
fn failing_ci_beats_changes_requested() {
    let mut pr = with_suites(
        base(),
        vec![suite("build", Some(Conclusion::Failure), 1, 3)],
    );
    pr.opinionated = vec![review("alice", ReviewState::ChangesRequested, 5)];
    let (reason, _, _) = your(classify(&pr, ME));
    assert!(matches!(reason, YourReason::CiFailing { .. }), "{reason:?}");
}

#[test]
fn a_cancelled_suite_is_not_a_failure() {
    let pr = with_suites(
        base(),
        vec![suite("build", Some(Conclusion::Cancelled), 1, 3)],
    );
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn a_still_running_suite_has_no_conclusion_and_is_not_a_failure() {
    let pr = with_suites(base(), vec![suite("build", None, 1, 3)]);
    assert!(matches!(classify(&pr, ME), Turn::TheirTurn { .. }));
}

#[test]
fn changes_requested_by_a_bot_is_ignored() {
    let mut pr = base();
    pr.opinionated = vec![Review {
        author: Actor::bot("review-bot[bot]"),
        state: ReviewState::ChangesRequested,
        submitted_at: Some(t(5)),
    }];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn an_unsubmitted_pending_review_is_ignored() {
    let mut pr = base();
    pr.opinionated = vec![Review {
        author: Actor::person("alice"),
        state: ReviewState::ChangesRequested,
        submitted_at: None,
    }];
    let (reason, _) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
}

#[test]
fn my_own_comment_after_a_reviewers_makes_it_their_turn_again() {
    let mut pr = base();
    pr.comments = vec![
        comment(Actor::person("alice"), 5),
        comment(Actor::person(ME), 7),
    ];
    let (reason, since) = their(classify(&pr, ME));
    assert_eq!(reason, TheirReason::AwaitingReview);
    assert_eq!(since, t(7), "waiting since my reply");
}

#[test]
fn a_commented_review_counts_like_a_comment() {
    let mut pr = base();
    pr.commented = vec![review("alice", ReviewState::Commented, 5)];
    let (reason, _, _) = your(classify(&pr, ME));
    assert_eq!(reason, YourReason::NewComment { by: "alice".into() });
}

#[test]
fn ci_limbo_is_none_when_no_suite_is_waiting() {
    assert_eq!(ci_limbo_since(&base()), None);
    let pr = with_suites(base(), vec![suite("ci", Some(Conclusion::Success), 1, 2)]);
    assert_eq!(ci_limbo_since(&pr), None);
}

#[test]
fn classification_does_not_depend_on_the_order_of_the_inputs() {
    let mut a = base();
    a.comments = vec![
        comment(Actor::person("alice"), 5),
        comment(Actor::person("bob"), 6),
    ];
    let mut b = a.clone();
    b.comments.reverse();
    assert_eq!(classify(&a, ME), classify(&b, ME));
}
