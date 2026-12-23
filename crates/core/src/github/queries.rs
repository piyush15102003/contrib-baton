//! `graphql_client` turns each `.graphql` document plus the pinned schema into Rust types
//! **at compile time**. If a query asks for a field the schema doesn't have, the build
//! fails, which is the point of typed queries (HLD §4 Technology Choices).
//!
//! The schema is `schema/github.graphql` at the repository root, pinned on purpose:
//! it is only updated deliberately, never silently.

use graphql_client::GraphQLQuery;

// Custom GraphQL scalars need a Rust type in scope. GitHub's `DateTime` is an RFC 3339
// string; we keep it as a `String` here and parse it in one place (`client.rs`), so a
// bad timestamp becomes a clear `BadResponse` error instead of a decode panic.
type DateTime = String;
// Other GitHub scalars our documents use. They are all plain strings on the wire.
#[allow(clippy::upper_case_acronyms)]
type URI = String;
type GitObjectID = String;

#[derive(GraphQLQuery)]
#[graphql(
    schema_path = "../../schema/github.graphql",
    query_path = "graphql/viewer.graphql",
    response_derives = "Debug",
    variables_derives = "Debug"
)]
pub struct Viewer;

#[derive(GraphQLQuery)]
#[graphql(
    schema_path = "../../schema/github.graphql",
    query_path = "graphql/search_open_prs.graphql",
    response_derives = "Debug",
    variables_derives = "Debug"
)]
pub struct SearchOpenPrs;

#[derive(GraphQLQuery)]
#[graphql(
    schema_path = "../../schema/github.graphql",
    query_path = "graphql/suite_starts.graphql",
    response_derives = "Debug",
    variables_derives = "Debug"
)]
pub struct SuiteStarts;

#[derive(GraphQLQuery)]
#[graphql(
    schema_path = "../../schema/github.graphql",
    query_path = "graphql/stack_inputs.graphql",
    response_derives = "Debug",
    variables_derives = "Debug"
)]
pub struct StackInputs;

#[derive(GraphQLQuery)]
#[graphql(
    schema_path = "../../schema/github.graphql",
    query_path = "graphql/search_issues.graphql",
    response_derives = "Debug",
    variables_derives = "Debug"
)]
pub struct SearchIssues;
