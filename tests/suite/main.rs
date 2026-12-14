//! Every integration test in one binary, so a change rebuilds and links one test crate and
//! the tests all run side by side. A test that changes the whole process stays in its own file
//! beside this directory.

mod accounts;
mod agent_discovery;
mod archive_limits;
mod archives;
mod cards;
mod checked_progress;
mod common;
mod compression;
mod constraints;
mod deck_review;
mod deck_scope;
mod editing;
mod feedback;
mod learner_limits;
mod learner_rows;
mod library;
mod limits;
mod mcp;
mod mcp_apps;
mod mcp_calls;
mod names;
mod nothing_sent;
mod oauth;
mod origins;
mod query_time;
mod refused_calls;
mod review_retries;
mod reviews;
mod revisions;
mod rounds;
mod row_level_security;
mod storage;
mod storage_limits;
mod streaks;
mod sync;
mod sync_edges;
mod tokens;
mod topic_revisions;
mod transfers;
mod tutor;
mod tutor_answers;
mod tutor_levels;
mod tutor_sizes;
mod tutor_tree;
