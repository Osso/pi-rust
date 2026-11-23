#[path = "differential_compaction/mod.rs"]
mod compaction_oracle;

#[tokio::test(flavor = "multi_thread")]
async fn compaction_core_matches_the_pinned_typescript_source() {
    compaction_oracle::run_compaction_core().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn branch_summarization_matches_the_pinned_typescript_source() {
    compaction_oracle::run_branch_summarization().await;
}
