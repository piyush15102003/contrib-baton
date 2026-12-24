//! `SearchIssues` response -> [`IssueSnapshot`]. Same rule as `convert.rs`: when a value that
//! a filter depends on is missing or unreadable, lean toward excluding the issue rather than
//! guessing it is free (an unparseable comment date is treated as "just now", which keeps a
//! claim inside the 30-day window).

use chrono::{DateTime, Utc};

use super::queries::search_issues as q;
use crate::issues::{IssueComment, IssueSnapshot, Source};

fn time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn is_maintainer(a: &q::CommentAuthorAssociation) -> bool {
    matches!(
        a,
        q::CommentAuthorAssociation::OWNER
            | q::CommentAuthorAssociation::MEMBER
            | q::CommentAuthorAssociation::COLLABORATOR
    )
}

fn is_open(state: &q::PullRequestState) -> bool {
    matches!(state, q::PullRequestState::OPEN)
}

/// Converts one page. Nodes that are not issues, or are in archived repos, are dropped.
pub fn convert(
    nodes: Vec<Option<q::SearchIssuesSearchNodes>>,
    source: &Source,
    now: DateTime<Utc>,
) -> Vec<IssueSnapshot> {
    let mut out = Vec::new();
    for node in nodes.into_iter().flatten() {
        let q::SearchIssuesSearchNodes::Issue(issue) = node else {
            continue;
        };
        if issue.repository.is_archived {
            continue;
        }
        let Some(created_at) = time(&issue.created_at) else {
            continue; // cannot score freshness; skip rather than guess
        };

        let comments = issue
            .comments
            .nodes
            .into_iter()
            .flatten()
            .flatten()
            .map(|c| {
                let (author, is_bot) = match &c.author {
                    Some(a) => (
                        Some(a.login.clone()),
                        matches!(
                            a.on,
                            q::SearchIssuesSearchNodesOnIssueCommentsNodesAuthorOn::Bot
                        ) || a.login.ends_with("[bot]"),
                    ),
                    None => (None, false),
                };
                IssueComment {
                    author,
                    is_bot,
                    by_maintainer: is_maintainer(&c.author_association),
                    at: time(&c.created_at).unwrap_or(now),
                    body: c.body,
                }
            })
            .collect();

        // Linked open PRs: the Development sidebar, connected events and cross-references.
        let mut linked = issue
            .closed_by_pull_requests_references
            .and_then(|c| c.nodes)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|pr| is_open(&pr.state))
            .count() as u32;
        for event in issue.timeline_items.nodes.into_iter().flatten().flatten() {
            use q::SearchIssuesSearchNodesOnIssueTimelineItemsNodes as E;
            let open_pr = match event {
                E::CrossReferencedEvent(e) => matches!(
                    e.source,
                    q::SearchIssuesSearchNodesOnIssueTimelineItemsNodesOnCrossReferencedEventSource::PullRequest(ref pr)
                        if is_open(&pr.state)
                ),
                E::ConnectedEvent(e) => matches!(
                    e.subject,
                    q::SearchIssuesSearchNodesOnIssueTimelineItemsNodesOnConnectedEventSubject::PullRequest(ref pr)
                        if is_open(&pr.state)
                ),
                _ => false,
            };
            if open_pr {
                linked += 1;
            }
        }

        out.push(IssueSnapshot {
            repo: issue.repository.name_with_owner,
            number: issue.number as u32,
            title: issue.title,
            url: issue.url,
            created_at,
            opened_by_bot: issue.author.as_ref().is_some_and(|a| {
                matches!(a.on, q::SearchIssuesSearchNodesOnIssueAuthorOn::Bot)
                    || a.login.ends_with("[bot]")
            }),
            author: issue.author.map(|a| a.login),
            opened_by_maintainer: is_maintainer(&issue.author_association),
            assignees: issue.assignees.total_count as u32,
            labels: issue
                .labels
                .and_then(|l| l.nodes)
                .into_iter()
                .flatten()
                .flatten()
                .map(|l| l.name)
                .collect(),
            locked: issue.locked,
            comments,
            linked_open_prs: linked,
            language: issue.repository.primary_language.map(|l| l.name),
            repo_pushed_at: issue.repository.pushed_at.as_deref().and_then(time),
            repo_stars: u32::try_from(issue.repository.stargazer_count).unwrap_or(0),
            repo_license: issue.repository.license_info.and_then(|l| l.spdx_id),
            source: source.clone(),
        });
    }
    out
}
