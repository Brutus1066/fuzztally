//! Lists that are read side by side must stay side by side.
use fuzztally::prepare::{Plan, prepare};

fn plan(left: &str, right: &str) -> Plan {
    let d = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let p = d.path().join(name);
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    };
    let (left, right) = (file("folders.txt", left), file("files.txt", right));
    let argv = ["fuzztally", "-u", "http://h.test/A/B", "--mode", "pitchfork", "-w", &format!("{left}:A"), "-w", &format!("{right}:B")]
        .map(str::to_string);
    prepare(&<fuzztally::cli::Args as clap::Parser>::parse_from(argv)).unwrap()
}

#[test]
fn a_word_used_twice_does_not_move_the_pairs() {
    let plan = plan("docs\nblog\nshop\n", "index\nindex\ncart\n");
    let urls: Vec<String> = (0..plan.total).map(|n| plan.request(n).url).collect();
    assert_eq!(urls, ["http://h.test/docs/index", "http://h.test/blog/index", "http://h.test/shop/cart"]);
}

#[test]
fn a_skipped_line_between_words_is_said() {
    let said = |p: &Plan| p.warnings.iter().any(|w| w.contains("pair with an earlier line"));
    assert!(said(&plan("docs\n\nshop\n", "index\ncart\n")));
    assert!(!said(&plan("docs\nshop\n\n", "index\ncart\n")), "nothing pairs with the blank end of a list");
}
