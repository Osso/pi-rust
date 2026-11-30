//! libtest `--list` protocol for `harness = false` targets, so cargo-nextest can
//! enumerate and run them. Each target exposes one test named after itself.

/// Prints the single test when the runner asks for a list; returns true when it did.
pub fn answer_list_request(test_name: &str) -> bool {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if !arguments.iter().any(|argument| argument == "--list") {
        return false;
    }
    if !arguments.iter().any(|argument| argument == "--ignored") {
        println!("{test_name}: test");
    }
    true
}
