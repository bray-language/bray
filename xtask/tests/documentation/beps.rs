use crate::repository::root;

#[test]
fn bep_index_matches_the_metadata_of_the_proposals() {
    xtask::bep_index::check(root()).unwrap_or_else(|problem| panic!("{problem}"));
}
