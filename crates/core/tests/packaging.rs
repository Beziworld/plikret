//! Agreement between the program and its installer.

const INSTALLER: &str = include_str!("../../../packaging/plikret.iss");
const SYSTEM: &str = include_str!("../src/system.rs");

fn quoted_id(text: &str) -> &str {
    let start = text.find("{B7E3").expect("the identifier of the installer");
    &text[start..=start + text[start..].find('}').unwrap()]
}

#[test]
fn the_program_updates_the_entry_created_by_the_installer() {
    assert_eq!(quoted_id(INSTALLER), quoted_id(SYSTEM));
}

#[test]
fn texts_of_the_installer_exist_in_both_languages() {
    let keys = |prefix: &str| {
        let lines = INSTALLER.lines().filter_map(|l| l.strip_prefix(prefix)?.split_once('='));
        lines.map(|(k, v)| (k.to_owned(), v.matches('%').count())).collect::<std::collections::BTreeMap<_, _>>()
    };
    let (pl, en) = (keys("pl."), keys("en."));
    assert!(pl.len() > 20);
    assert_eq!(pl, en);
}
