//! Dev-only sample review, so the review page can be looked at without a forge token
//! (`GITNOOB_REVIEW_FIXTURE=1`, like the Vue app's `?lab=review`). OWNER: core agent.
use crate::review_view::ReviewData;
use gitnoob_core::forge::*;

fn person(login: &str, name: &str) -> Person {
    Person { login: login.into(), name: name.into(), avatar: None }
}

fn comment(id: i64, who: &str, body: &str, at: &str, kind: &str, path: Option<&str>, line: Option<i64>, reply_to: Option<i64>, resolved: bool) -> ReviewComment {
    ReviewComment {
        id,
        author: person(who, ""),
        body: body.into(),
        created_at: at.into(),
        updated_at: at.into(),
        kind: kind.into(),
        path: path.map(Into::into),
        line,
        side: Some("new".into()),
        reply_to,
        thread: if kind == "diff" { format!("T{id}") } else { String::new() },
        resolvable: kind == "diff",
        resolved,
        outdated: false,
    }
}

pub fn data() -> ReviewData {
    let review = Review {
        number: 42,
        title: "Fold review threads and keep drafts for a week".into(),
        author: "sanne".into(),
        state: "open".into(),
        draft: false,
        source_branch: "feature/review-drafts".into(),
        target_branch: "main".into(),
        url: "https://github.com/example/gitnoob/pull/42".into(),
        updated_at: "2026-12-14T10:00:00Z".into(),
        is_current: true,
        head_sha: "abc1234def".into(),
        source: None,
        warning: None,
        checks: Some("pending".into()),
        review_state: None,
    };
    let detail = ReviewDetail {
        number: 42,
        title: review.title.clone(),
        body: "Threads now fold the way the forge nests them, and what you type is kept for a week.\n\n<!-- template: describe your change -->\n## What changed\n- Replies to replies join the root of their chain\n- Drafts are kept in `review-drafts.json`\n\nCloses #40".into(),
        state: "open".into(),
        draft: false,
        author: person("sanne", "Sanne de Vries"),
        assignees: vec![person("sanne", "Sanne de Vries")],
        reviewers: vec![person("arno", "Arno"), person("pieter", "Pieter Bos")],
        labels: vec![Label { name: "enhancement".into(), color: "a2eeef".into() }, Label { name: "review".into(), color: "d876e3".into() }],
        milestone: Some("1.1".into()),
        source_branch: review.source_branch.clone(),
        target_branch: "main".into(),
        url: review.url.clone(),
        created_at: "2026-12-12T09:30:00Z".into(),
        updated_at: "2026-12-14T10:00:00Z".into(),
        comments: 5,
        merge_status: None,
        base_sha: "000".into(),
        head_sha: "abc1234def".into(),
        start_sha: "000".into(),
    };
    let comments = vec![
        comment(1, "pieter", "Nice. Does this also cover GitLab's discussions, or only GitHub's two tables?", "2026-12-12T11:00:00Z", "issue", None, None, None, false),
        comment(2, "sanne", "Both: they arrive flattened from the core.\n\n```rust\nlet folded = fold_threads(&comments);\n```", "2026-12-12T12:10:00Z", "issue", None, None, Some(1), false),
        comment(3, "arno", "Should this guard against a cycle in `reply_to`?", "2026-12-13T08:00:00Z", "diff", Some("src/review.rs"), Some(6), None, false),
        comment(4, "sanne", "It stops after 100 steps, which is plenty.", "2026-12-13T08:30:00Z", "diff", Some("src/review.rs"), Some(6), Some(3), false),
        comment(5, "pieter", "Typo in the doc comment.", "2026-12-13T09:00:00Z", "diff", Some("src/drafts.rs"), Some(2), None, true),
    ];
    let files = vec![
        // PHP from the middle of a file (no `<?php` in the hunk) still gets coloured.
        ReviewFileChange {
            path: "app/code/Shop/Kvk/Plugin/RequireKvkNumber.php".into(),
            old_path: None,
            status: "modified".into(),
            additions: 6,
            deletions: 1,
            binary: false,
            patch: "@@ -20,8 +20,13 @@ use Magento\\Framework\\UrlInterface;\n class RequireKvkNumber\n {\n+    private const REQUIRED_FOR_COUNTRY = 'NL';\n+\n     public function aroundExecute(ActionInterface $subject, callable $proceed)\n     {\n-        if (! $this->request->isPost() || trim((string) $this->request->getParam('kvk')) !== '') {\n+        if (! $this->request->isPost()\n+            || $this->request->getParam('country_id') !== self::REQUIRED_FOR_COUNTRY\n+            || trim((string) $this->request->getParam('kvk')) !== ''\n+        ) {\n             return $proceed();\n         }\n     }\n".into(),
        },
        ReviewFileChange {
            path: "src/review.rs".into(),
            old_path: None,
            status: "modified".into(),
            additions: 6,
            deletions: 2,
            binary: false,
            patch: "@@ -1,9 +1,13 @@\n use std::collections::HashMap;\n \n-pub fn fold(comments: &[Comment]) -> Vec<Thread> {\n-    Vec::new()\n+pub fn fold(comments: &[Comment]) -> Folded {\n+    let mut folded = Folded::default();\n+    for c in comments {\n+        folded.push(c);\n+    }\n+    folded\n }\n \n pub fn when(at: &str) -> String {\n     at.to_string()\n }\n".into(),
        },
        ReviewFileChange {
            path: "src/drafts.rs".into(),
            old_path: None,
            status: "added".into(),
            additions: 4,
            deletions: 0,
            binary: false,
            patch: "@@ -0,0 +1,4 @@\n+//! Drafts kept for a weak.\n+pub fn keep(id: &str) {\n+    let _ = id;\n+}\n".into(),
        },
        ReviewFileChange { path: "docs/old-notes.md".into(), old_path: None, status: "deleted".into(), additions: 0, deletions: 1, binary: false, patch: "@@ -1 +0,0 @@\n-Old notes.\n".into() },
    ];
    let commits = vec![
        ReviewCommit { sha: "abc1234def5678".into(), message: "Fold replies into the root of their chain".into(), author: "Sanne de Vries".into(), created_at: "2026-12-12T09:00:00Z".into() },
        ReviewCommit { sha: "def5678abc1234".into(), message: "Keep review drafts for a week\n\nBody".into(), author: "Sanne de Vries".into(), created_at: "2026-12-13T15:00:00Z".into() },
    ];
    let status = ReviewStatus {
        checks: vec![
            Check { name: "test (ubuntu)".into(), state: "success".into(), description: "Passed in 4m".into(), url: "https://example.invalid/1".into() },
            Check { name: "test (windows)".into(), state: "pending".into(), description: "Running".into(), url: "https://example.invalid/2".into() },
            Check { name: "lint".into(), state: "failure".into(), description: "clippy found 2 warnings".into(), url: "https://example.invalid/3".into() },
        ],
        checks_state: "failure".into(),
        verdicts: vec![Verdict { author: person("pieter", "Pieter Bos"), state: "approved".into(), submitted_at: "2026-12-13T10:00:00Z".into(), body: "Looks good to me.".into() }],
        approvals: 1,
        approvals_required: 2,
        mergeable: Some(true),
        merge_status: None,
        conflicts: false,
    };
    ReviewData { review: Some(review), detail: Some(detail), comments, files, commits, status: Some(status) }
}
