use std::fs;
use std::os::unix::fs::PermissionsExt;

use pi_coding_agent::core::tools::edit_diff::{
    Edit, EditDiffOutcome, apply_edits_to_normalized_content, compute_edits_diff, fuzzy_find_text,
    generate_diff_string, generate_unified_patch, normalize_for_fuzzy_match, strip_bom,
};

fn edits(pairs: &[(&str, &str)]) -> Vec<Edit> {
    pairs
        .iter()
        .map(|(old_text, new_text)| Edit {
            old_text: (*old_text).into(),
            new_text: (*new_text).into(),
        })
        .collect()
}

#[test]
fn fuzzy_normalization_applies_nfkc_trim_end_quotes_dashes_and_spaces() {
    assert_eq!(
        normalize_for_fuzzy_match("“quoted”  \n‘single’\t\nem—dash − minus\u{00A0}space\nﬁle Ａ"),
        "\"quoted\"\n'single'\nem-dash - minus space\nfile A"
    );
    assert_eq!(normalize_for_fuzzy_match("e\u{0301}"), "é");
}

#[test]
fn fuzzy_find_prefers_exact_matches_and_reports_utf16_offsets() {
    let exact = fuzzy_find_text("a😀target", "target");
    assert!(exact.found);
    assert!(!exact.used_fuzzy_match);
    assert_eq!(exact.index, 3.0);
    assert_eq!(exact.match_length, 6.0);
    assert_eq!(exact.content_for_replacement, "a😀target");

    let fuzzy = fuzzy_find_text("say “hello”  \nnext", "say \"hello\"\nnext");
    assert!(fuzzy.found);
    assert!(fuzzy.used_fuzzy_match);
    assert_eq!(fuzzy.content_for_replacement, "say \"hello\"\nnext");

    let missing = fuzzy_find_text("abc", "xyz");
    assert!(!missing.found);
    assert_eq!(missing.index, -1.0);
    assert_eq!(missing.match_length, 0.0);
}

#[test]
fn fuzzy_whitespace_only_text_is_not_an_empty_insertion() {
    let missing = apply_edits_to_normalized_content("alpha\n", &edits(&[("\t", "  ")]), "sample.txt")
        .expect_err("missing tab must not insert at the start of the file");
    assert_eq!(
        missing.to_string(),
        "Could not find the exact text in sample.txt. The old text must match exactly including all whitespace and newlines."
    );
    assert_eq!(
        apply_edits_to_normalized_content("\talpha\n", &edits(&[("\t", "  ")]), "sample.txt")
            .expect("exact tab replacement")
            .new_content,
        "  alpha\n"
    );
}

#[test]
fn exact_edits_keep_original_match_space_when_another_edit_is_fuzzy() {
    let content = r#"say "hi";
say “hi”;
foo ‘x’
"#;
    let result = apply_edits_to_normalized_content(
        content,
        &edits(&[(r#"say "hi";"#, r#"say "bye";"#), ("foo 'x'", "FOO")]),
        "sample.ts",
    )
    .expect("exact and fuzzy edits on separate lines");

    assert_eq!(
        result.new_content,
        r#"say "bye";
say “hi”;
FOO
"#
    );
}

#[test]
fn duplicate_context_excludes_the_empty_line_after_a_final_newline() {
    let error = apply_edits_to_normalized_content("x = 1\nx = 1\n", &edits(&[("x = 1", "x = 2")]), "dup.txt")
        .unwrap_err()
        .to_string();

    assert!(error.contains("1) line 1\n> 1: x = 1\n  2: x = 1\n\n2) line 2\n  1: x = 1\n> 2: x = 1"));
    assert!(!error.contains("3: "), "phantom line in {error:?}");
}

#[test]
fn overlapping_duplicate_occurrences_are_counted() {
    let error = apply_edits_to_normalized_content("if (a) {\n}\n}\n}\n", &edits(&[("}\n}", "}")]), "braces.ts")
        .unwrap_err()
        .to_string();

    assert!(
        error.starts_with("Found 2 occurrences of the text in braces.ts."),
        "{error:?}"
    );
    assert!(error.contains("1) line 2"), "{error:?}");
    assert!(error.contains("2) line 3"), "{error:?}");
}

#[test]
fn strip_bom_is_reexported_for_the_coding_agent_module() {
    let stripped = strip_bom("\u{FEFF}hello");
    assert_eq!(stripped.bom, "\u{FEFF}");
    assert_eq!(stripped.text, "hello");
}

#[test]
fn applies_multiple_disjoint_edits_against_the_same_base() {
    let result = apply_edits_to_normalized_content(
        "alpha\nbeta\ngamma\n",
        &edits(&[("alpha", "ALPHA"), ("gamma", "GAMMA")]),
        "sample.txt",
    )
    .expect("disjoint edits apply");

    assert_eq!(result.base_content, "alpha\nbeta\ngamma\n");
    assert_eq!(result.new_content, "ALPHA\nbeta\nGAMMA\n");
}

#[test]
fn reports_missing_empty_overlapping_and_no_change_edits() {
    let missing = apply_edits_to_normalized_content("abc", &edits(&[("zzz", "x")]), "f.txt").unwrap_err();
    assert_eq!(
        missing.to_string(),
        "Could not find the exact text in f.txt. The old text must match exactly including all whitespace and newlines."
    );

    let missing_indexed =
        apply_edits_to_normalized_content("abc", &edits(&[("a", "A"), ("zzz", "x")]), "f.txt").unwrap_err();
    assert_eq!(
        missing_indexed.to_string(),
        "Could not find edits[1] in f.txt. The oldText must match exactly including all whitespace and newlines."
    );

    let empty = apply_edits_to_normalized_content("abc", &edits(&[("", "x")]), "f.txt").unwrap_err();
    assert_eq!(empty.to_string(), "oldText must not be empty in f.txt.");

    let empty_indexed =
        apply_edits_to_normalized_content("abc", &edits(&[("a", "A"), ("", "x")]), "f.txt").unwrap_err();
    assert_eq!(
        empty_indexed.to_string(),
        "edits[1].oldText must not be empty in f.txt."
    );

    let overlap =
        apply_edits_to_normalized_content("abcdef", &edits(&[("abcd", "x"), ("cdef", "y")]), "f.txt").unwrap_err();
    assert_eq!(
        overlap.to_string(),
        "edits[0] and edits[1] overlap in f.txt. Merge them into one edit or target disjoint regions."
    );

    let unchanged = apply_edits_to_normalized_content("abc", &edits(&[("b", "b")]), "f.txt").unwrap_err();
    assert_eq!(
        unchanged.to_string(),
        "No changes made to f.txt. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
    );
    let unchanged_multi =
        apply_edits_to_normalized_content("abc", &edits(&[("a", "a"), ("c", "c")]), "f.txt").unwrap_err();
    assert_eq!(
        unchanged_multi.to_string(),
        "No changes made to f.txt. The replacements produced identical content."
    );
}

#[test]
fn duplicate_matches_report_line_numbers_and_context() {
    let content = [
        "function first() {",
        "\treturn value;",
        "}",
        "",
        "function second() {",
        "\treturn value;",
        "}",
    ]
    .join("\n");
    let error = apply_edits_to_normalized_content(
        &content,
        &edits(&[("\treturn value;", "\treturn changed;")]),
        "sample.ts",
    )
    .unwrap_err()
    .to_string();

    assert!(error.starts_with(
        "Found 2 occurrences of the text in sample.ts. The text must be unique. Please provide more context to make it unique."
    ));
    assert!(error.contains("Duplicate match context:"));
    assert!(error.contains("1) line 2\n  1: function first() {\n> 2: \treturn value;"));
    assert!(error.contains("2) line 6\n  4: \n  5: function second() {\n> 6: \treturn value;"));

    let multi = apply_edits_to_normalized_content(
        "alpha\ntarget\nbeta\ntarget\ngamma\n",
        &edits(&[("alpha", "ALPHA"), ("target", "TARGET")]),
        "sample.txt",
    )
    .unwrap_err()
    .to_string();
    assert!(multi.starts_with("Found 2 occurrences of edits[1] in sample.txt. Each oldText must be unique."));
    assert!(multi.contains("1) line 2"));
    assert!(multi.contains("2) line 4"));
}

#[test]
fn fuzzy_edits_preserve_unchanged_lines_from_the_original() {
    let original = "keep  \r\nsay “hi”  \nkeep2\n";
    let normalized = pi_coding_agent::core::tools::edit_diff::normalize_to_lf(original);
    let result = apply_edits_to_normalized_content(&normalized, &edits(&[("say \"hi\"", "say \"bye\"")]), "f.txt")
        .expect("fuzzy edit applies");

    assert_eq!(result.base_content, "keep  \nsay “hi”  \nkeep2\n");
    assert_eq!(result.new_content, "keep  \nsay \"bye\"\nkeep2\n");
}

#[test]
fn diff_string_numbers_lines_and_marks_the_first_changed_line() {
    let result = generate_diff_string("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", "a\nb\nc\nd\ne\nf\nG\nh\ni\nj\n", 1);

    assert_eq!(result.diff, "    ...\n  6 f\n- 7 g\n+ 7 G\n  8 h\n    ...");
    assert_eq!(result.first_changed_line, Some(7));

    let addition_only = generate_diff_string("a\nb\n", "a\nnew\nb\n", 4);
    assert_eq!(addition_only.diff, " 1 a\n+2 new\n 2 b");
    assert_eq!(addition_only.first_changed_line, Some(2));
}

#[test]
fn diff_string_skips_long_context_runs_with_markers() {
    let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
    let new = "1\n2\n3\n4\nX\n6\n7\n8\n9\n10\n";
    let result = generate_diff_string(old, new, 1);

    assert_eq!(result.diff, "    ...\n  4 4\n- 5 5\n+ 5 X\n  6 6\n    ...");
}

#[test]
fn unified_patch_uses_file_headers_and_no_newline_markers() {
    let patch = generate_unified_patch("file.txt", "a\nb", "a\nc", 4);

    assert_eq!(
        patch,
        "--- file.txt\n+++ file.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n"
    );
}

#[tokio::test]
async fn computes_a_diff_preview_for_a_crlf_file_with_a_bom() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "\u{FEFF}one\r\ntwo\r\n").unwrap();

    let outcome = compute_edits_diff(
        path.to_str().expect("utf-8 test path"),
        &edits(&[("two", "TWO")]),
        dir.path().to_str().expect("utf-8 test path"),
    )
    .await
    .unwrap();

    match outcome {
        EditDiffOutcome::Diff(diff) => {
            assert_eq!(diff.diff, " 1 one\n-2 two\n+2 TWO");
            assert_eq!(diff.first_changed_line, Some(2));
        }
        EditDiffOutcome::Error(error) => panic!("unexpected error: {error:?}"),
    }
}

#[tokio::test]
async fn reports_missing_unreadable_and_directory_targets() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().expect("utf-8 test path");
    let missing = dir.path().join("missing.txt");

    let missing_outcome = compute_edits_diff(missing.to_str().expect("utf-8 test path"), &edits(&[("a", "b")]), cwd)
        .await
        .unwrap();
    assert_eq!(
        missing_outcome,
        EditDiffOutcome::Error(pi_js_compat::js_format!(
            "Could not edit file: {}. Error code: ENOENT.",
            missing.to_str().expect("utf-8 test path")
        ))
    );

    let unreadable = dir.path().join("unreadable.txt");
    fs::write(&unreadable, "hello\n").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o222)).unwrap();
    let unreadable_outcome = compute_edits_diff(
        unreadable.to_str().expect("utf-8 test path"),
        &edits(&[("a", "b")]),
        cwd,
    )
    .await
    .unwrap();
    assert_eq!(
        unreadable_outcome,
        EditDiffOutcome::Error(pi_js_compat::js_format!(
            "Could not edit file: {}. Error code: EACCES.",
            unreadable.to_str().expect("utf-8 test path")
        ))
    );

    let directory_outcome = compute_edits_diff(
        dir.path().to_str().expect("utf-8 test path"),
        &edits(&[("a", "b")]),
        cwd,
    )
    .await
    .unwrap();
    assert_eq!(
        directory_outcome,
        EditDiffOutcome::Error(pi_js_compat::js_format!(
            "EISDIR: illegal operation on a directory, read '{}'",
            dir.path().to_str().expect("utf-8 test path")
        ))
    );
}

#[test]
fn missing_text_error_shows_the_only_lines_that_differ_in_whitespace_or_commas() {
    let content = "start\n    call(\n        first,\n        second,\n    );\nend\n";
    let error = apply_edits_to_normalized_content(content, &edits(&[("    call(first, second);", "x")]), "f.rs")
        .expect_err("a reformatted text must not be replaced");
    assert_eq!(
        error.to_string(),
        "Could not find the exact text in f.rs. The old text must match exactly including all whitespace and newlines.\n\nLines 2-5 have this text with other whitespace or commas:\n    call(\n        first,\n        second,\n    );"
    );

    let other_spaces = apply_edits_to_normalized_content("key\u{a0}\u{a0}=1\n", &edits(&[("key =1", "x")]), "f.rs")
        .expect_err("no exact match");
    assert!(
        other_spaces.to_string().contains("Lines 1-1 have") || other_spaces.to_string().contains("Line 1 has"),
        "{other_spaces}"
    );

    let ambiguous = apply_edits_to_normalized_content("a( b)\na(  b)\n", &edits(&[("a(b)", "x")]), "f.rs")
        .expect_err("no exact match");
    assert!(!ambiguous.to_string().contains("other whitespace"), "{ambiguous}");
}

#[test]
fn missing_text_error_bounds_long_json_context_at_utf16_boundaries() {
    let actual = "Terminal wakes consume pending terminal notifications.\"";
    let old_text = format!("{actual},");
    // The 160-unit cutoff falls between the two units of each emoji.
    let intact_context_units = 159;
    let before = "l".repeat(intact_context_units);
    let next_key = "],\"padding\":\"";
    let after = format!("{next_key}{}", "r".repeat(intact_context_units - next_key.len()));
    let content = format!(
        "\n{{\"text\":[\"{}😀{before}{actual}{after}🦀{}\"]}}\n",
        "x".repeat(8193),
        "y".repeat(200),
    );
    let error = apply_edits_to_normalized_content(content, &edits(&[(&old_text, "x")]), "f.json")
        .expect_err("a missing comma must not be ignored during editing");
    let message = error
        .message
        .to_utf8()
        .expect("the excerpt must not split surrogate pairs");
    assert_eq!(
        message,
        format!(
            "Could not find the exact text in f.json. The old text must match exactly including all whitespace and newlines.\n\nLines 2-2 have this text with other whitespace or commas:\n…{before}{actual}{after}…"
        )
    );
}

#[test]
fn missing_text_error_keeps_the_full_multiline_match_with_bounded_context() {
    let before = "l".repeat(160);
    let after = "r".repeat(160);
    let payload = "a".repeat(350);
    let actual = format!("call(\"{payload}\",\n    last)");
    let content = format!("start\nextra{before}{actual}{after}extra\nend\n");
    let old_text = format!("call(\"{payload}\", last)");
    let error = apply_edits_to_normalized_content(content, &edits(&[(&old_text, "x")]), "f.rs")
        .expect_err("different whitespace must not be ignored during editing");
    assert_eq!(
        error.to_string(),
        format!(
            "Could not find the exact text in f.rs. The old text must match exactly including all whitespace and newlines.\n\nLines 2-3 have this text with other whitespace or commas:\n…{before}{actual}{after}…"
        )
    );
}
