use super::*;

fn opts(case: bool, word: bool, regex: bool) -> SearchOptions {
    SearchOptions {
        case_sensitive: case,
        whole_word: word,
        regex,
    }
}
